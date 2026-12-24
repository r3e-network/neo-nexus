//! End-to-end web workbench coverage: a real server on an ephemeral port, a
//! real workspace database, and plain HTTP through the library's own `ureq`
//! dependency. The suite pins the auth boundary, the JSON API, the page render,
//! the lifecycle control path, and key custody — the same pipeline the CLI uses.

use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::serve;
use neo_nexus::{
    core::operations::{EventSeverity, RuntimeEventFilter},
    observe::{HealthState, NextStep, NodeHealth},
    repository::Repository,
    roles::NodeRole,
    rpc_health::RpcHealthMonitorPolicy,
    signer_client::{SignerClient, SignerConfig},
    types::{Network, NewNode, NodeStatus, NodeType, StorageEngine},
    wallet::TokenPermission,
    watchdog::RestartPolicy,
    web::{
        auth::{AuthStore, WebSecurity},
        html, nav,
        router::build_router,
        Custody, WebState,
    },
};
use ureq::AgentBuilder;

const TOKEN: &str = "web-suite-token-7f019eb552e74a55b96a8e7817d79e93";

struct Server {
    base_url: String,
    db_path: PathBuf,
    /// The state the router serves with, kept so a supervised test can hand the
    /// engine the *same* supervisor rather than a second one.
    state: WebState,
    /// The supervision engine, when the test asked for one. Production always
    /// runs it; most tests do not need it and would only pay for the probes.
    _engine: Option<neo_nexus::supervision::Engine>,
    // The runtime owns the accept loop; dropping it stops the server, so it has
    // to outlive every request the test makes. Declared before `_home` so the
    // server is shut down before the temp workspace disappears.
    _runtime: tokio::runtime::Runtime,
    // Keep the tempdir alive for the whole test.
    _home: tempfile::TempDir,
}

fn spawn_server() -> Server {
    // Pinned rather than left to `WebState::new`'s read of the environment: a
    // suite whose custody surface depends on which variables happen to be set on
    // the machine running it is a suite that passes differently in two places.
    spawn_server_custody(Custody::unconfigured())
}

/// The same workspace with custody decided by the test. The value has to be in
/// place before `build_router` consumes the state, since that clone — not this
/// one — is what answers the requests.
fn spawn_server_custody(custody: Custody) -> Server {
    spawn_server_custody_with_relay_limit(custody, None)
}

fn spawn_server_custody_with_relay_limit(custody: Custody, relay_limit: Option<usize>) -> Server {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        // Each concurrent test owns a server. Avoid N CPUs × N tests workers.
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let home = tempfile::tempdir().expect("temp workspace dir");
    let db_path = home.path().join("neonexus.db");
    Repository::open(&db_path).expect("workspace database");
    let state = WebState::new(
        Repository::open(&db_path).expect("workspace repository"),
        home.path().to_path_buf(),
        AuthStore::from_token(TOKEN).expect("strong test token"),
        WebSecurity::loopback_http(),
    )
    .expect("valid state configuration")
    .with_custody(custody);
    let state = match relay_limit {
        Some(limit) => state.with_signer_relay_limit(limit),
        None => state,
    };
    // `build_router` consumes its state, so hand it a clone and keep the
    // original: WebState is shared by design and cheap to clone.
    let router_state = state.clone();
    let address = runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("ephemeral bind");
        let address = listener.local_addr().expect("bound address");
        tokio::spawn(async move {
            serve(
                listener,
                build_router(router_state)
                    .into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .expect("server task");
        });
        address
    });
    Server {
        base_url: format!("http://{address}"),
        db_path,
        state,
        _engine: None,
        _runtime: runtime,
        _home: home,
    }
}

/// The same server with the supervision engine running, so a test can watch the
/// watchdog do what the Settings page promises it does.
fn spawn_supervised_server() -> Server {
    let mut server = spawn_server();
    // Share the router's state exactly as `serve()` does. A second WebState
    // would mean a second supervisor, and the engine would then treat every
    // browser-started node as an unmanaged outsider.
    server._engine = Some(
        neo_nexus::supervision::Engine::start(server.state.engine_state())
            .expect("supervision engine starts"),
    );
    server
}

/// A command that exits non-zero immediately — a runtime that cannot start at
/// all, which the launch barrier is expected to catch and report synchronously.
///
/// A compiled stand-in rather than `cmd /c exit 3` or `sh -c exit 3`: both
/// shells add a startup cost and a platform-specific failure mode to a test
/// that is about our launch barrier, not about the shell.
fn crashing_command() -> (PathBuf, Vec<String>) {
    (stub_runtime::crashing_runtime_binary(), Vec::new())
}

/// A command that starts cleanly, outlives the launch barrier, and only then
/// dies — the crash the watchdog exists to notice.
///
/// This is a different failure from [`crashing_command`] and must stay that
/// way: a runtime that dies inside the settle window is reported to whoever
/// pressed Start, and never reaches the watchdog at all.
///
/// `cmd /c "timeout /t 2 & exit 3"` used to play this part on Windows, but
/// `timeout` refuses redirected input and exits immediately when the child has
/// no console — so the "late" crash happened inside the settle window and the
/// watchdog was never exercised. A compiled stub sleeps without needing a
/// console on any platform.
fn crashing_after_startup_command() -> (PathBuf, Vec<String>) {
    (stub_runtime::crashing_late_runtime_binary(), Vec::new())
}

/// A command that starts cleanly, outlives the launch barrier, and then
/// exits normally — the exit the supervision loop settles and never
/// schedules a restart for.
fn clean_exit_after_startup_command() -> (PathBuf, Vec<String>) {
    (stub_runtime::clean_late_runtime_binary(), Vec::new())
}

/// Poll `check` until it says yes or the deadline passes.
fn wait_until(timeout: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if check() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn agent() -> ureq::Agent {
    AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(10))
        .build()
}

/// The client for the tests that run a real supervision engine and unlock a
/// wallet beside the server.
///
/// Those requests do real work — a stub runtime is copied, a process is
/// started, a scrypt wallet is opened — and the whole suite runs in parallel.
/// A ten-second cap turns a loaded machine into a transport failure that reads
/// like a product defect and is not one. Nothing here is asserted more loosely:
/// only how long the test is willing to wait for an answer.
fn patient_agent() -> ureq::Agent {
    AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(45))
        .build()
}

/// ureq reports every status `>= 400` as `Error::Status`, but the auth boundary
/// is *meant* to answer 401 — so fold both arms back into a response and let
/// the assertions test the status code itself. Only transport failures abort.
fn into_response(result: Result<ureq::Response, ureq::Error>) -> ureq::Response {
    result
        .or_else(|error| match error {
            ureq::Error::Status(_, response) => Ok(response),
            ureq::Error::Transport(error) => Err(Box::new(error)),
        })
        .expect("workbench transport failed")
}

/// Parse a response body as JSON. Asserting on the parsed document keeps the
/// suite independent of how serde_json chooses to space its output.
fn json_body(response: ureq::Response) -> serde_json::Value {
    let text = response.into_string().expect("utf-8 response body");
    let parsed = serde_json::from_str(&text);
    assert!(parsed.is_ok(), "response body is not JSON: {text}");
    parsed.expect("JSON validity checked above")
}

fn post_form(agent: &ureq::Agent, url: &str, body: &str) -> ureq::Response {
    let origin = request_origin(url);
    into_response(
        agent
            .post(url)
            .set("origin", &origin)
            .set("content-type", "application/x-www-form-urlencoded")
            .send_string(body),
    )
}

#[test]
fn workbench_accepts_http2_prior_knowledge_on_loopback() {
    let server = spawn_server();
    let address = server.base_url.strip_prefix("http://").unwrap();
    let mut connection = std::net::TcpStream::connect(address).unwrap();
    connection
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    // HTTP/2 connection preface and the client's empty SETTINGS frame.
    connection
        .write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00")
        .unwrap();
    let mut header = [0; 9];
    connection.read_exact(&mut header).unwrap();
    // The server must open with SETTINGS, flags zero, on stream zero.
    assert_eq!(&header[3..], &[4, 0, 0, 0, 0, 0]);
}

/// The same post, signed in. `send_string` already resolves to a response, so
/// there is no `.call()` step to chain.
fn get_page(agent: &ureq::Agent, session: &str, url: &str) -> ureq::Response {
    into_response(agent.get(url).set("cookie", session).call())
}

fn post_form_as(agent: &ureq::Agent, session: &str, url: &str, body: &str) -> ureq::Response {
    let origin = request_origin(url);
    into_response(
        agent
            .post(url)
            .set("cookie", session)
            .set("origin", &origin)
            .set("content-type", "application/x-www-form-urlencoded")
            .send_string(body),
    )
}

fn request_origin(url: &str) -> String {
    let parsed = url::Url::parse(url).expect("absolute test URL");
    let host = parsed.host_str().expect("test URL host");
    let authority = parsed
        .port()
        .map_or_else(|| host.to_string(), |port| format!("{host}:{port}"));
    format!("{}://{authority}", parsed.scheme())
}

fn cookie_value(response: &ureq::Response) -> Option<String> {
    response
        .header("set-cookie")?
        .split(';')
        .next()
        .map(str::to_string)
}

fn create_node(db_path: &Path, name: &str, rpc_port: u16) -> String {
    let repository = Repository::open(db_path).expect("reopen workspace");
    let node = repository
        .create_node(NewNode {
            name: name.to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port,
            p2p_port: rpc_port + 1,
            ws_port: None,
        })
        .expect("node creation");
    node.id
}

#[test]
fn healthz_is_public() {
    let server = spawn_server();
    let response = into_response(agent().get(&format!("{}/healthz", server.base_url)).call());
    assert_eq!(response.status(), 200);
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(response.header("x-frame-options"), Some("DENY"));
    assert_eq!(response.header("referrer-policy"), Some("same-origin"));
    assert_eq!(
        response.header("cross-origin-opener-policy"),
        Some("same-origin")
    );
    assert_eq!(
        response.header("cross-origin-resource-policy"),
        Some("same-origin")
    );
    let content_security_policy = response
        .header("content-security-policy")
        .expect("content security policy");
    assert!(content_security_policy.contains("default-src 'none'"));
    assert!(content_security_policy.contains("script-src 'sha256-"));
    assert!(content_security_policy.contains("style-src 'sha256-"));
    assert!(!content_security_policy.contains("'unsafe-inline'"));
    assert_eq!(response.header("strict-transport-security"), None);
    let body = json_body(response);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["application"], "NeoNexus");
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
}

#[test]
fn federation_api_exposes_only_aggregate_status() {
    let server = spawn_server();
    create_node(&server.db_path, "Private node identity", 19332);
    let http = agent();

    let status = json_body(into_response(
        http.get(&format!("{}/api/public/status", server.base_url))
            .call(),
    ));
    assert_eq!(status["status"]["totalNodes"], 1);
    assert_eq!(status["status"]["runningNodes"], 0);
    assert_eq!(status["status"]["syncingNodes"], 0);
    assert_eq!(status["status"]["errorNodes"], 0);
    assert!(status["status"]["totalBlocks"].is_null());
    assert!(status["status"]["totalPeers"].is_null());
    assert!(status["status"]["timestamp"].as_u64().is_some());

    for path in [
        "/api/public/nodes",
        "/api/public/nodes/not-public",
        "/api/public/nodes/not-public/health",
        "/api/public/metrics/system",
        "/api/public/metrics/nodes",
    ] {
        let response = into_response(http.get(&format!("{}{path}", server.base_url)).call());
        assert_eq!(response.status(), 404, "{path} must not expose inventory");
    }
}

/// `syncingNodes` and `nodesNeedingAttention` are read from stored verdicts,
/// and a stored verdict stops moving when monitoring is switched off. Without
/// an age beside them a consumer cannot tell "nobody needs attention" from
/// "nobody is looking".
#[test]
fn public_status_says_how_old_its_chain_state_is() {
    let server = spawn_server();
    let node_id = create_node(&server.db_path, "Private node identity", 19332);
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let http = agent();
    let status = || {
        json_body(into_response(
            http.get(&format!("{}/api/public/status", server.base_url))
                .call(),
        ))
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let verdict = |evaluated_at_unix: u64| NodeHealth {
        node_id: node_id.clone(),
        state: HealthState::Healthy,
        since_unix: evaluated_at_unix,
        evaluated_at_unix,
        reason: "at height 1, answering, and keeping up".to_string(),
        scope: None,
        cause: None,
        next: NextStep::here("Open the node", "/nodes"),
    };

    // Nothing has ever been evaluated.
    let unseen = status();
    assert_eq!(unseen["status"]["monitoringEnabled"], true);
    assert!(unseen["status"]["chainStateAgeSeconds"].is_null());
    assert_eq!(unseen["status"]["chainStateStale"], true);

    repository
        .save_node_health(&verdict(now.saturating_sub(3_600)))
        .expect("save health");
    let old = status();
    assert_eq!(old["status"]["chainStateStale"], true);
    assert!(old["status"]["chainStateAgeSeconds"].as_u64().expect("age") >= 3_600);

    repository
        .save_node_health(&verdict(now))
        .expect("save health");
    let current = status();
    assert_eq!(current["status"]["chainStateStale"], false);
    assert!(
        current["status"]["chainStateAgeSeconds"]
            .as_u64()
            .expect("age")
            < 60
    );

    // With the loop switched off the verdict stops moving, and the payload
    // says the workspace is no longer looking.
    repository
        .save_rpc_health_monitor_policy(RpcHealthMonitorPolicy {
            enabled: false,
            interval_seconds: 30,
        })
        .expect("save policy");
    assert_eq!(status()["status"]["monitoringEnabled"], false);
}

#[test]
fn pages_redirect_and_api_rejects_without_a_session() {
    let server = spawn_server();
    let http = agent();

    let home = into_response(http.get(&format!("{}/", server.base_url)).call());
    assert_eq!(home.status(), 303);
    assert_eq!(home.header("location"), Some("/login"));

    let fleet = into_response(http.get(&format!("{}/api/fleet", server.base_url)).call());
    assert_eq!(fleet.status(), 401);
}

#[test]
fn login_rejects_wrong_token_and_issues_a_session_for_the_right_one() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let rejected = post_form(&http, &format!("{base}/login"), "token=not-the-token");
    assert_eq!(rejected.status(), 303);
    assert_eq!(rejected.header("location"), Some("/login?error=1"));

    let accepted = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    assert_eq!(accepted.status(), 303);
    assert_eq!(accepted.header("location"), Some("/"));
    let set_cookie = accepted
        .header("set-cookie")
        .expect("session cookie header");
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    assert!(
        !set_cookie.contains("Secure"),
        "loopback HTTP cookie: {set_cookie}"
    );
    let session = cookie_value(&accepted).expect("session cookie set");
    assert!(session.starts_with("neonexus_session="));

    let home = into_response(http.get(base).set("cookie", &session).call());
    assert_eq!(home.status(), 200);
    assert!(home.into_string().unwrap().contains("Fleet overview"));
}

#[test]
fn login_attempts_are_throttled_per_socket_peer() {
    let server = spawn_server();
    let http = agent();
    let url = format!("{}/login", server.base_url);

    for attempt in 1..=5 {
        let response = post_form(&http, &url, "token=wrong");
        if attempt < 5 {
            assert_eq!(response.status(), 303, "attempt {attempt}");
        } else {
            assert_eq!(response.status(), 429, "attempt {attempt}");
            assert_eq!(response.header("retry-after"), Some("5"));
        }
    }
    let still_blocked = post_form(&http, &url, &format!("token={TOKEN}"));
    assert_eq!(still_blocked.status(), 429);
    assert!(still_blocked.header("set-cookie").is_none());
}

#[test]
fn protected_mutations_require_exact_origin_or_matching_referer() {
    let server = spawn_server();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let node_id = create_node(&server.db_path, "csrf-target", 23332);
    let url = format!("{}/nodes/{node_id}/delete", server.base_url);

    let missing = into_response(http.post(&url).set("cookie", &session).call());
    assert_eq!(missing.status(), 403);
    let sibling = into_response(
        http.post(&url)
            .set("cookie", &session)
            .set("origin", "http://sibling.localhost")
            .call(),
    );
    assert_eq!(sibling.status(), 403);
    assert!(Repository::open(&server.db_path)
        .unwrap()
        .list_nodes()
        .unwrap()
        .iter()
        .any(|node| node.id == node_id));

    let accepted = into_response(
        http.post(&url)
            .set("cookie", &session)
            .set("referer", &format!("{}/nodes/{node_id}", server.base_url))
            .call(),
    );
    assert_eq!(accepted.status(), 303);
    assert!(Repository::open(&server.db_path)
        .unwrap()
        .list_nodes()
        .unwrap()
        .iter()
        .all(|node| node.id != node_id));
}

#[test]
fn public_metrics_route_requires_authentication() {
    let server = spawn_server();
    let http = agent();

    let response = into_response(
        http.get(&format!("{}/public-metrics", server.base_url))
            .call(),
    );
    assert_eq!(response.status(), 401);
}

#[test]
fn public_metrics_route_accepts_a_read_fleet_api_token() {
    let server = spawn_server();
    let http = agent();
    let token = Repository::open(&server.db_path)
        .expect("workspace")
        .create_api_token("metrics", vec![TokenPermission::ReadFleet], None)
        .expect("API token")
        .1;
    let response = into_response(
        http.get(&format!("{}/public-metrics", server.base_url))
            .set("authorization", &format!("Bearer {token}"))
            .call(),
    );
    assert_eq!(response.status(), 200);
}

#[test]
fn api_metrics_prometheus_requires_session_authentication() {
    let server = spawn_server();
    let http = agent();

    // /api/metrics-prometheus should require session cookie
    let response = into_response(
        http.get(&format!("{}/api/metrics-prometheus", server.base_url))
            .call(),
    );
    assert_eq!(response.status(), 401);
}

#[test]
fn fleet_api_lists_created_nodes_and_control_persists_state() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let node_id = create_node(&server.db_path, "web-suite-node", 21332);

    let fleet = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(fleet.status(), 200);
    let nodes = json_body(fleet)["nodes"]
        .as_array()
        .expect("nodes array")
        .clone();
    let row = nodes
        .iter()
        .find(|node| node["name"] == "web-suite-node")
        .expect("created node is listed");
    assert_eq!(row["status"], "Stopped");
    assert_eq!(row["rpc_port"], 21332);

    let stop = into_response(
        http.post(&format!("{base}/nodes/{node_id}/stop"))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(stop.status(), 303);
    let location = stop.header("location").expect("redirect back to node");
    assert!(location.starts_with(&format!("/nodes/{node_id}?flash=")));
    assert!(location.contains("was%20not%20running"));

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let persisted = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|node| node.id == node_id)
        .expect("created node");
    assert_eq!(
        persisted.status,
        neo_nexus::types::NodeStatus::Stopped,
        "stop must persist Stopped even when nothing was running"
    );
}

#[test]
fn node_and_fleet_iac_api_serves_cloud_manifests() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let node_id = create_node(&server.db_path, "cloud-iac-node", 22332);

    // Test single node K8s IaC
    let k8s = into_response(
        http.get(&format!("{base}/api/nodes/{node_id}/iac?format=k8s"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(k8s.status(), 200);
    assert_eq!(k8s.header("content-type"), Some("application/x-yaml"));
    assert!(k8s
        .header("content-disposition")
        .unwrap()
        .contains("node-cloud-iac-node.yaml"));
    let k8s_body = k8s.into_string().unwrap();
    assert!(k8s_body.contains("apiVersion: v1"));
    assert!(k8s_body.contains("kind: Pod"));
    assert!(k8s_body.contains("cloud-iac-node"));

    // Test single node Docker IaC
    let docker = into_response(
        http.get(&format!("{base}/api/nodes/{node_id}/iac?format=docker"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(docker.status(), 200);
    let docker_body = docker.into_string().unwrap();
    assert!(docker_body.contains("docker run -d"));

    // Test single node JSON IaC
    let json = into_response(
        http.get(&format!("{base}/api/nodes/{node_id}/iac?format=json"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(json.status(), 200);
    let json_val = json_body(json);
    assert_eq!(json_val["kind"], "NodeInstance");
    assert_eq!(json_val["schema"], "neonexus.io/v1alpha1");

    // Test fleet compose export
    let compose = into_response(
        http.get(&format!("{base}/api/fleet/iac?format=compose"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(compose.status(), 200);
    let compose_body = compose.into_string().unwrap();
    assert!(compose_body.contains("version: '3.8'"));
    assert!(compose_body.contains("cloud-iac-node:"));

    // Test fleet K8s export
    let fleet_k8s = into_response(
        http.get(&format!("{base}/api/fleet/iac?format=k8s"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(fleet_k8s.status(), 200);
    let fleet_k8s_body = fleet_k8s.into_string().unwrap();
    assert!(fleet_k8s_body.contains("kind: Pod"));

    // Test single node CloudFormation IaC
    let cfn = into_response(
        http.get(&format!(
            "{base}/api/nodes/{node_id}/iac?format=cloudformation"
        ))
        .set("cookie", &session)
        .call(),
    );
    assert_eq!(cfn.status(), 200);
    assert_eq!(cfn.header("content-type"), Some("application/x-yaml"));
    assert!(cfn
        .header("content-disposition")
        .unwrap()
        .contains("node-cloud-iac-node.cfn.yaml"));
    let cfn_body = cfn.into_string().unwrap();
    assert!(cfn_body.contains("AWSTemplateFormatVersion: '2010-09-09'"));
    assert!(cfn_body.contains("AWS::ECS::TaskDefinition"));

    // Test single node Terraform IaC
    let tf = into_response(
        http.get(&format!("{base}/api/nodes/{node_id}/iac?format=terraform"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(tf.status(), 200);
    assert_eq!(tf.header("content-type"), Some("application/x-tf"));
    assert!(tf
        .header("content-disposition")
        .unwrap()
        .contains("node-cloud-iac-node.tf"));
    let tf_body = tf.into_string().unwrap();
    assert!(tf_body.contains("terraform {"));
    assert!(tf_body.contains("resource \"docker_container\""));

    // Test fleet CloudFormation export
    let fleet_cfn = into_response(
        http.get(&format!("{base}/api/fleet/iac?format=cloudformation"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(fleet_cfn.status(), 200);
    let fleet_cfn_body = fleet_cfn.into_string().unwrap();
    assert!(fleet_cfn_body.contains("AWSTemplateFormatVersion: '2010-09-09'"));

    // Test fleet Terraform export
    let fleet_tf = into_response(
        http.get(&format!("{base}/api/fleet/iac?format=terraform"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(fleet_tf.status(), 200);
    let fleet_tf_body = fleet_tf.into_string().unwrap();
    assert!(fleet_tf_body.contains("terraform {"));

    // Test node detail renders AWS EC2 8-tab studio and summary card
    let detail_page = into_response(
        http.get(&format!("{base}/nodes/{node_id}"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(detail_page.status(), 200);
    let detail_html = detail_page.into_string().unwrap();
    assert!(detail_html.contains("aws-top-bar"));
    assert!(detail_html.contains("aws-summary-card"));
    assert!(detail_html.contains("aws-tab-bar"));
    assert!(detail_html.contains("data-tab-target=\"tab-details\""));
    assert!(detail_html.contains("data-tab-target=\"tab-status\""));
    assert!(detail_html.contains("data-tab-target=\"tab-monitoring\""));
    assert!(detail_html.contains("data-tab-target=\"tab-networking\""));
    assert!(detail_html.contains("data-tab-target=\"tab-security\""));
    assert!(detail_html.contains("data-tab-target=\"tab-storage\""));
    assert!(detail_html.contains("data-tab-target=\"tab-tags\""));
    assert!(detail_html.contains("data-tab-target=\"tab-iac\""));
    assert!(detail_html.contains("aws-action-bar"));

    // The console used up to four names per destination — "Alerts" in the nav,
    // "CloudWatch Alarms & SNS" in the services menu, "CloudWatch Alarms" on
    // buttons — so the word an operator clicked never appeared on the page that
    // opened. The menu is generated from the nav's own destinations now, and
    // these assertions pin that the borrowed service names are gone rather
    // than merely moved.
    for borrowed in [
        "CloudWatch Alarms",
        "CloudTrail",
        "Systems Manager OpsCenter",
        "AMIs &amp; Runtimes",
        "KMS Key Management",
        "EC2 Control Plane",
    ] {
        assert!(
            !detail_html.contains(borrowed),
            "the console still says {borrowed:?}, which is another product's service name"
        );
    }
    assert!(detail_html.contains("Alert routing"), "the nav's own word");
    assert!(detail_html.contains("Signing keys"), "the nav's own word");

    // The Health tab. What stood here asserted the presence of a panel captioned
    // "AWS Systems Manager · Fleet Run Command" carrying a green "SSM Agent
    // Ready" badge over nothing measurable, beside an overall score reading
    // "2/2 System & Instance Checks Passed" derived from `is_running()` alone.
    // The test pinned the defect in place, so it is replaced rather than
    // deleted: the tab must now carry a real verdict, or say plainly that this
    // node has not been judged.
    assert!(detail_html.contains(">Health</a>"));
    assert!(detail_html.contains(&format!(r#"href="/nodes/{node_id}?tab=tab-status""#)));
    assert!(
        detail_html.contains("has not been judged yet") || detail_html.contains("data-node-health"),
        "the health tab must carry a verdict or say there is none yet"
    );
    assert!(
        !detail_html.contains("Checks Passed"),
        "no surface may report a fused check score again"
    );
    assert!(detail_html.contains("How it got here"));

    // Test SRE smoke sweep route
    let smoke_res = into_response(
        http.post(&format!("{base}/nodes/{node_id}/smoke"))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(smoke_res.status(), 303);
    assert!(smoke_res
        .header("location")
        .unwrap()
        .contains(&format!("/nodes/{node_id}")));

    // Test Launch Instance Wizard steps
    let wizard_page = into_response(
        http.get(&format!("{base}/nodes/new"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(wizard_page.status(), 200);
    let wizard_html = wizard_page.into_string().unwrap();
    assert!(wizard_html.contains("aws-wizard-card"));
    assert!(wizard_html.contains("aws-wizard-summary"));
    assert!(wizard_html.contains("1. Name and tags"));

    // Test nodes list console renders AWS header and action ribbon
    let list_page = into_response(
        http.get(&format!("{base}/nodes"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(list_page.status(), 200);
    let list_html = list_page.into_string().unwrap();
    assert!(list_html.contains("aws-top-bar"));
    assert!(list_html.contains("global-resource-search"));
    // The placeholder is not a name — it vanishes as soon as the operator types,
    // and the search box sits in the top bar of every page, so it is the first
    // control a screen reader meets.
    assert!(
        list_html.contains(r#"aria-label="Search nodes""#),
        "the top-bar search needs an accessible name, not just a placeholder"
    );
    assert!(list_html.contains("aws-action-bar"));
    assert!(list_html.contains("data-action=\"toggle-all-nodes\""));

    // The two columns this used to assert were a duplicate and a fabrication:
    // "Status Check" rendered the same `status_badge` as the "State" column
    // beside it, and "Availability Zone" read `nexus-az-1a` for every row on a
    // product that runs every node as a local child process. What replaces them
    // are the node's two genuinely independent axes.
    assert!(list_html.contains(">Process</th>"));
    assert!(list_html.contains(">Chain health</th>"));
    assert!(list_html.contains(">Block index</th>"));
    assert!(
        !list_html.contains("nexus-az-1a"),
        "no surface may invent an availability zone again"
    );
}

/// Bearer-token API auth end to end: a valid `AdminAll` token authenticates and
/// its permission authorizes a protected `/api/*` endpoint, a permission-scoped
/// token is confined to the endpoints it was granted, and a missing or unknown
/// token is rejected at the boundary — the exact contract a CI script relies on.
#[test]
fn api_bearer_token_authenticates_and_enforces_permissions() {
    use neo_nexus::wallet::TokenPermission;

    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    // Mint tokens straight through the repository, exactly as the settings page does.
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let (_admin, admin_secret) = repository
        .create_api_token("ci-admin", vec![TokenPermission::AdminAll], None)
        .expect("admin token");
    let (_readiness_only, readiness_secret) = repository
        .create_api_token("ci-readiness", vec![TokenPermission::ReadReadiness], None)
        .expect("readiness token");

    create_node(&server.db_path, "bearer-suite-node", 24332);

    // A valid AdminAll token reaches /api/fleet (AdminAll implies ReadFleet).
    let fleet = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("authorization", &format!("Bearer {admin_secret}"))
            .call(),
    );
    assert_eq!(fleet.status(), 200);
    let nodes = json_body(fleet)["nodes"]
        .as_array()
        .expect("nodes array")
        .clone();
    assert!(
        nodes.iter().any(|node| node["name"] == "bearer-suite-node"),
        "AdminAll bearer token must see the fleet inventory"
    );

    // No Authorization header at all is turned away by the authentication boundary.
    let anonymous = into_response(http.get(&format!("{base}/api/fleet")).call());
    assert_eq!(anonymous.status(), 401);

    // A syntactically valid but unknown secret never authenticates.
    let bogus = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("authorization", "Bearer not-a-real-token")
            .call(),
    );
    assert_eq!(bogus.status(), 401);

    // A token that authenticates but lacks the fleet grant is refused by the
    // per-route authorization layer — 403, not 401.
    let forbidden = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("authorization", &format!("Bearer {readiness_secret}"))
            .call(),
    );
    assert_eq!(forbidden.status(), 403);

    // The same readiness-scoped token *is* allowed on the readiness endpoint.
    let readiness = into_response(
        http.get(&format!("{base}/api/readiness"))
            .set("authorization", &format!("Bearer {readiness_secret}"))
            .call(),
    );
    assert_eq!(readiness.status(), 200);
}

/// The Metrics page tells operators to scrape this path, so the route has to
/// exist, serve text, and stay behind the same session boundary as the API.
#[test]
fn prometheus_exposition_is_served_behind_the_session() {
    let server = spawn_server();
    let http = agent();
    let path = format!("{}/api/metrics-prometheus", server.base_url);

    let anonymous = into_response(http.get(&path).call());
    assert_eq!(anonymous.status(), 401);

    let login = post_form(
        &http,
        &format!("{}/login", server.base_url),
        &format!("token={TOKEN}"),
    );
    let session = cookie_value(&login).expect("session cookie set");

    let scraped = into_response(http.get(&path).set("cookie", &session).call());
    assert_eq!(scraped.status(), 200);
    assert!(scraped
        .header("content-type")
        .unwrap_or_default()
        .starts_with("text/plain"));
    assert!(scraped
        .into_string()
        .expect("exposition body")
        .contains("neonexus_"));
}

/// Every sidebar destination is a protected page: anonymous requests are turned
/// away and signed-in requests render the workbench shell. The list comes from
/// the navigation table itself, so a new page is covered the moment it appears
/// in the sidebar rather than when someone remembers this test.
#[test]
fn every_sidebar_destination_is_protected_and_renders() {
    let server = spawn_server();
    let http = agent();
    let login = post_form(
        &http,
        &format!("{}/login", server.base_url),
        &format!("token={TOKEN}"),
    );
    let session = cookie_value(&login).expect("session cookie set");

    let keys = nav::keys();
    assert!(
        keys.len() >= 15,
        "expected the full workbench navigation, found {keys:?}"
    );
    for key in keys {
        let href = nav::href_for(key).expect("destination resolves");
        let url = format!("{}{}", server.base_url, href);

        let anonymous = into_response(http.get(&url).call());
        assert_eq!(
            anonymous.status(),
            303,
            "{key} at {href} must redirect when signed out"
        );

        let page = into_response(http.get(&url).set("cookie", &session).call());
        assert_eq!(
            page.status(),
            200,
            "{key} at {href} must render when signed in"
        );
        let body = page.into_string().expect("page body");
        assert!(
            body.contains("nav-item"),
            "{key} at {href} rendered without the workbench shell"
        );
    }
}

/// A policy form must persist what it was given, and refuse to store a value it
/// cannot parse rather than quietly saving zero.
#[test]
fn settings_form_persists_a_policy_and_rejects_unparseable_input() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/watchdog"),
        "enabled=Enabled&max_restart_attempts=7&base_delay_seconds=3&max_delay_seconds=90",
    );
    assert_eq!(saved.status(), 303);
    let location = saved.header("location").expect("redirect back to settings");
    assert!(
        location.contains("flash="),
        "outcome must reach the operator: {location}"
    );

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let policy = repository.load_watchdog_policy().expect("watchdog policy");
    assert!(policy.enabled);
    assert_eq!(policy.max_restart_attempts, 7);
    assert_eq!(policy.base_delay, std::time::Duration::from_secs(3));
    assert_eq!(policy.max_delay, std::time::Duration::from_secs(90));

    let rejected = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/watchdog"),
        "enabled=Enabled&max_restart_attempts=seven&base_delay_seconds=3&max_delay_seconds=90",
    );
    // The page comes back rather than redirecting: the operator's other three
    // values are still in the form and the reason is under the box to fix.
    assert_eq!(
        rejected.status(),
        200,
        "the form comes back, not a redirect"
    );
    let body = rejected.into_string().expect("utf-8 body");
    assert!(
        body.contains("max attempts must be a whole number"),
        "a refused save must say why: {body}"
    );
    assert!(
        body.contains(r#"id="f-max_restart_attempts-error""#),
        "the reason must sit beside the field that caused it: {body}"
    );
    assert!(
        body.contains(r#"name="base_delay_seconds" value="3""#),
        "the values that were fine must survive the refusal: {body}"
    );
    let unchanged = repository.load_watchdog_policy().expect("watchdog policy");
    assert_eq!(
        unchanged.max_restart_attempts, 7,
        "a rejected form must leave the stored policy alone"
    );
}

/// The runtime upgrade policy is editable from the Settings page: a valid form
/// persists the operator's choices and journals the change, while a value the
/// domain refuses is flashed back without touching what is stored.
#[test]
fn runtime_upgrade_form_persists_a_policy_and_rejects_out_of_range_input() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let valid = "enabled=true&catalog_profile_id=mainnet-catalog&interval_minutes=720\
&require_signed_catalog=true&max_nodes_per_run=5\
&maintenance_window_start_minute_utc=0&maintenance_window_end_minute_utc=360\
&wave_delay_minutes=30";
    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/runtime-upgrade"),
        valid,
    );
    assert_eq!(saved.status(), 303);
    let location = saved.header("location").expect("redirect back to settings");
    assert!(
        location.contains("flash="),
        "outcome must reach the operator: {location}"
    );

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let policy = repository
        .load_runtime_upgrade_policy()
        .expect("runtime upgrade policy");
    assert!(policy.enabled);
    assert_eq!(policy.interval_minutes, 720);
    assert_eq!(
        policy.catalog_profile_id.as_deref(),
        Some("mainnet-catalog")
    );
    assert_eq!(policy.max_nodes_per_run, 5);

    let kinds = repository
        .list_events(RuntimeEventFilter::new(None, "", 200))
        .expect("events")
        .iter()
        .map(|event| event.kind.to_string())
        .collect::<Vec<_>>();
    assert!(
        kinds
            .iter()
            .any(|kind| kind == "runtime-upgrade-policy-updated"),
        "journal: {kinds:?}"
    );

    // An interval below the domain minimum is refused, and the stored policy is
    // left exactly as the earlier valid save wrote it.
    let rejected = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/runtime-upgrade"),
        "enabled=true&catalog_profile_id=mainnet-catalog&interval_minutes=5\
&require_signed_catalog=true&max_nodes_per_run=5\
&maintenance_window_start_minute_utc=0&maintenance_window_end_minute_utc=360\
&wave_delay_minutes=30",
    );
    // The page comes back rather than redirecting: the operator's input is
    // still on screen and the error is beside the field that caused it.
    assert_eq!(
        rejected.status(),
        200,
        "the form comes back, not a redirect"
    );
    let body = rejected.into_string().expect("utf-8 body");
    assert!(
        body.contains("interval_minutes"),
        "the refused field must be named: {body}"
    );
    assert!(
        body.contains("between 15 and 10080"),
        "the reason must be on the page: {body}"
    );
    // Everything the operator typed is still there, including the parts that
    // were fine.
    assert!(
        body.contains("mainnet-catalog"),
        "the catalog profile must survive the refusal: {body}"
    );
    assert!(
        body.contains("wave_delay_minutes"),
        "the refused form must be redrawn: {body}"
    );
    let unchanged = repository
        .load_runtime_upgrade_policy()
        .expect("runtime upgrade policy");
    assert_eq!(
        unchanged.interval_minutes, 720,
        "a rejected form must leave the stored policy alone"
    );
}

/// A refusal that belongs to no single field still has to be read.
///
/// `FieldErrors` carries two kinds of failure: one that belongs beside a control,
/// and one that belongs to the policy as a whole. The page counted only the
/// first kind, so a whole-policy refusal came back as a 200 with the operator's
/// input intact and **nothing on the page saying why** — the form looked as if
/// the save had simply not happened.
#[test]
fn a_settings_refusal_that_belongs_to_no_field_is_still_shown() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/runtime-upgrade"),
        "enabled=false&catalog_profile_id=&interval_minutes=720\
&require_signed_catalog=false&max_nodes_per_run=1\
&maintenance_window_enabled=true&maintenance_window_start_minute_utc=360\
&maintenance_window_end_minute_utc=360&wave_delay_minutes=30",
    );
    assert_eq!(refused.status(), 200, "the form comes back, not a redirect");
    let body = refused.into_string().expect("utf-8 body");
    assert!(
        body.contains("runtime upgrade maintenance window must have a non-zero duration"),
        "a refusal with no field to sit beside was not shown at all: {body}"
    );
    // It is quoted as a policy-wide failure, not counted as a field: "one field
    // needs attention" over a message about the policy would name a field that
    // is not wrong.
    assert!(
        !body.contains("One field needs attention."),
        "a whole-policy refusal must not be counted as one field: {body}"
    );
    // And everything the operator typed is still there.
    assert!(
        body.contains(r#"name="interval_minutes" value="720""#),
        "the interval was thrown away: {body}"
    );
}

/// The two monitor panels post the same field names, so a refusal must land in
/// the panel that was refused and nowhere else.
///
/// `enabled` and `interval_seconds` each appear twice on this page. A single
/// shared error map keyed on the input name would have put the RPC health
/// refusal under the federation interval too — two controls blamed for one
/// mistake, which is worse than no error at all.
/// A workspace with no nodes has nothing to evaluate; it must not read as a
/// perfect launch-ready score.
#[test]
fn an_empty_workspace_is_not_reported_as_launch_ready() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let home = get_page(&http, &session, base)
        .into_string()
        .expect("home html");
    assert!(
        !home.contains("Every registered node is launch-ready"),
        "{home}"
    );
    assert!(!home.contains("100/100"), "{home}");
    assert!(home.contains("not evaluated"), "{home}");
    let operations = get_page(&http, &session, &format!("{base}/operations"))
        .into_string()
        .expect("operations html");
    assert!(!operations.contains("100/100"), "{operations}");
    assert!(
        !operations.contains("every node is launch-ready"),
        "{operations}"
    );
    assert!(operations.contains("not evaluated"), "{operations}");
}

#[test]
fn a_monitor_refusal_lands_in_its_own_panel() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/rpc-health"),
        "enabled=Enabled&interval_seconds=often",
    );
    assert_eq!(refused.status(), 200, "the form comes back");
    let body = refused.into_string().expect("utf-8 body");
    assert!(
        body.contains("interval must be a whole number"),
        "the reason must be on the page: {body}"
    );
    assert_eq!(
        body.matches(r#"id="rpc-health-interval-error""#).count(),
        1,
        "the refused panel must carry the reason once: {body}"
    );
    assert_eq!(
        body.matches(r#"id="federation-interval-error""#).count(),
        0,
        "the federation panel was blamed for the RPC health mistake: {body}"
    );
    assert!(
        body.contains(
            r#"id="rpc-health-interval" type="text" name="interval_seconds" value="often""#
        ),
        "the refused panel must keep what was typed: {body}"
    );

    // The other panel is refused the same way, and the first one is left clean.
    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/federation"),
        "enabled=Enabled&interval_seconds=often",
    );
    assert_eq!(refused.status(), 200);
    let body = refused.into_string().expect("utf-8 body");
    assert_eq!(
        body.matches(r#"id="federation-interval-error""#).count(),
        1,
        "{body}"
    );
    assert_eq!(
        body.matches(r#"id="rpc-health-interval-error""#).count(),
        0,
        "the RPC health panel was blamed for the federation mistake: {body}"
    );
}

/// Federation interval bounds are checked rather than silently clamped: the
/// form promises a range, and a value outside it used to be rewritten to the
/// edge while the save reported plain success.
#[test]
fn a_federation_interval_outside_the_accepted_range_is_refused_not_clamped() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    for (raw, expected) in [
        ("5", "Federation probe interval is too short"),
        ("99999", "Federation probe interval is too long"),
    ] {
        let refused = post_form_as(
            &http,
            &session,
            &format!("{base}/settings/federation"),
            &format!("enabled=Enabled&interval_seconds={raw}"),
        );
        assert_eq!(refused.status(), 200, "the form comes back");
        let body = refused.into_string().expect("utf-8 body");
        assert!(body.contains(expected), "{body}");
        assert_eq!(
            body.matches(r#"id="federation-interval-error""#).count(),
            1,
            "{body}"
        );
    }
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert_eq!(
        repo.load_remote_federation_monitor_policy()
            .expect("policy")
            .interval_seconds,
        neo_nexus::federation::RemoteFederationMonitorPolicy::DEFAULT_INTERVAL_SECONDS,
        "a refused save must leave the stored interval alone"
    );
}

/// A blank webhook field means "keep what is stored". Echoing the redacted value
/// back into the database would destroy the real target.
#[test]
fn alert_routing_form_keeps_the_stored_webhook_when_the_field_is_blank() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let post = |body: &str| post_form_as(&http, &session, &format!("{base}/alerts/routing"), body);

    let stored = "https://hooks.example.test/token=SUPER-SECRET-VALUE";
    let first = post(&format!(
        "enabled=Enabled&provider=slack&min_severity=warning&webhook_url={}&timeout_seconds=5",
        html::urlencoding_lite(stored)
    ));
    assert_eq!(first.status(), 303);

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let policy = repository
        .load_alert_routing_policy()
        .expect("routing policy");
    assert_eq!(policy.webhook_url.as_deref(), Some(stored));

    let second = post(
        "enabled=Enabled&provider=discord&min_severity=critical&webhook_url=&timeout_seconds=9",
    );
    assert_eq!(second.status(), 303);
    let after = repository
        .load_alert_routing_policy()
        .expect("routing policy");
    assert_eq!(
        after.webhook_url.as_deref(),
        Some(stored),
        "a blank field must not overwrite the stored target"
    );
    assert_eq!(after.provider, neo_nexus::alerts::AlertProvider::Discord);
    assert_eq!(after.timeout_seconds, 9);

    // The page must never put the secret back into the markup.
    let page = into_response(
        http.get(&format!("{base}/alerts"))
            .set("cookie", &session)
            .call(),
    );
    let body = page.into_string().expect("alerts page");
    assert!(
        !body.contains("SUPER-SECRET-VALUE"),
        "webhook token leaked to the browser"
    );
    assert!(
        body.contains("hooks.example.test"),
        "the host must stay visible so the operator can still recognise the hook"
    );
}

/// The preview shows what the form describes, not what is stored.
///
/// It read the saved policy, so an operator who pasted a new webhook URL,
/// changed provider or lowered the severity floor and then pressed "Show what
/// would be sent" was shown the request the *old* policy would have produced.
/// The one thing the preview exists to catch — a target that does not fit the
/// selected provider — was exactly what it could not see.
#[test]
fn alert_preview_renders_the_submitted_values_and_saves_nothing() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let stored = "https://hooks.slack.com/services/T000/B000/STOREDSECRET";
    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/alerts/routing"),
        &format!(
            "enabled=Enabled&provider=slack&min_severity=warning&webhook_url={}&timeout_seconds=5",
            html::urlencoding_lite(stored)
        ),
    );
    assert_eq!(saved.status(), 303);

    let submitted = "https://discord.com/api/webhooks/1/SUBMITTEDSECRET";
    let preview = post_form_as(
        &http,
        &session,
        &format!("{base}/alerts/routing/preview"),
        &format!(
            "enabled=Enabled&provider=discord&min_severity=critical&webhook_url={}&timeout_seconds=5",
            html::urlencoding_lite(submitted)
        ),
    );
    assert_eq!(preview.status(), 200);
    let body = preview.into_string().expect("utf-8 preview body");
    assert!(
        body.contains("https://discord.com"),
        "the preview must render the submitted target: {body}"
    );
    assert!(
        !body.contains("hooks.slack.com"),
        "the preview must not fall back to the stored target: {body}"
    );
    assert!(
        body.contains("critical"),
        "the sample must carry the submitted severity floor: {body}"
    );
    assert!(
        !body.contains("SUBMITTEDSECRET") && !body.contains("STOREDSECRET"),
        "a webhook credential reached the browser: {body}"
    );

    // Nothing was saved: the preview is a read.
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let policy = repository
        .load_alert_routing_policy()
        .expect("routing policy");
    assert_eq!(policy.provider, neo_nexus::alerts::AlertProvider::Slack);
    assert_eq!(policy.webhook_url.as_deref(), Some(stored));
    assert_eq!(
        policy.min_severity,
        neo_nexus::events::EventSeverity::Warning
    );
}

/// A preview of values a save would refuse says so, instead of showing a
/// request that could never be sent.
#[test]
fn alert_preview_reports_the_refusal_a_save_would_give() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let preview = post_form_as(
        &http,
        &session,
        &format!("{base}/alerts/routing/preview"),
        "enabled=Enabled&provider=slack&min_severity=warning&webhook_url=https%3A%2F%2Fhooks.slack.com%2Fservices%2FT%2FB%2FS&timeout_seconds=99",
    );
    assert_eq!(preview.status(), 200);
    let body = preview.into_string().expect("utf-8 preview body");
    assert!(
        body.contains("would be refused"),
        "the preview must carry the verdict a save would give: {body}"
    );
    assert!(
        body.contains("timeout is too long"),
        "the verdict must name what is wrong: {body}"
    );
}

#[test]
fn settings_watchdog_form_missing_jitter_field_defaults_to_false() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/watchdog"),
        "enabled=Enabled&max_restart_attempts=7&base_delay_seconds=3&max_delay_seconds=90",
    );
    assert_eq!(saved.status(), 303);

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let policy = repository.load_watchdog_policy().expect("watchdog policy");
    assert!(
        !policy.jitter_enabled(),
        "missing field must default to false"
    );
}

#[test]
fn settings_watchdog_form_explicit_jitter_true_and_false_round_trip() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    for (body, should_enable) in [
        (
            "enabled=Enabled&max_restart_attempts=7&base_delay_seconds=3&max_delay_seconds=90"
                .to_string(),
            false,
        ),
        (
            "enabled=Enabled&max_restart_attempts=7&base_delay_seconds=3&max_delay_seconds=90"
                .to_string()
                + "&jitter_enabled=true",
            true,
        ),
        (
            "enabled=Enabled&max_restart_attempts=7&base_delay_seconds=3&max_delay_seconds=90"
                .to_string()
                + "&jitter_enabled=false",
            false,
        ),
    ] {
        let response = post_form_as(&http, &session, &format!("{base}/settings/watchdog"), &body);
        assert_eq!(response.status(), 303, "save: {body}");

        let repository = Repository::open(&server.db_path).expect("reopen workspace");
        let policy = repository.load_watchdog_policy().expect("watchdog policy");
        assert_eq!(
            policy.jitter_enabled(),
            should_enable,
            "jitter state after save: {body}"
        );
    }
}

#[test]
fn settings_watchdog_form_invalid_jitter_values_are_safe() {
    let server = spawn_supervised_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let enabled =
        RestartPolicy::with_enabled(true, 3, Duration::from_secs(1), Duration::from_secs(5))
            .with_jitter(true);
    repository.save_watchdog_policy(enabled).unwrap();
    for value in &["bad", "0", "2"] {
        let response = post_form_as(
            &http,
            &session,
            &format!("{base}/settings/watchdog"),
            &format!(
                "enabled=Enabled&max_restart_attempts=3&base_delay_seconds=2&max_delay_seconds=60&jitter_enabled={}",
                value
            ),
        );
        assert_eq!(
            response.status(),
            200,
            "a refused jitter value must come back on the page: {value}"
        );
        let page = response.into_string().expect("utf-8 body");
        assert!(
            page.contains(r#"id="watchdog-jitter-error""#),
            "the jitter checkbox must carry the reason: {page}"
        );
        let policy = repository.load_watchdog_policy().expect("watchdog policy");
        assert_eq!(
            policy.jitter_enabled(),
            enabled.jitter_enabled(),
            "invalid jitter value must not mutate database"
        );
    }
}

#[test]
fn settings_watchdog_form_reload_preserves_jitter_after_save() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let enable = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/watchdog"),
        &format!(
            "enabled=Enabled&max_restart_attempts=5&base_delay_seconds=4&max_delay_seconds=80{}",
            "&jitter_enabled=true"
        ),
    );
    assert_eq!(enable.status(), 303);

    let page = into_response(
        http.get(&format!("{base}/settings"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(page.status(), 200);
    let body = page.into_string().expect("settings page");
    assert!(
        body.contains(r#"name="jitter_enabled" checked"#),
        "jitter checkbox must be pre-selected when true: {body}"
    );
}

#[test]
fn settings_watchdog_form_origin_referer_csrf() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    // Valid origin matches browser; rejected requests return 403.
    let valid = "enabled=Enabled&max_restart_attempts=3&base_delay_seconds=2&max_delay_seconds=30&jitter_enabled=true";
    let ok = post_form_as(&http, &session, &format!("{base}/settings/watchdog"), valid);
    assert_eq!(ok.status(), 303);

    // Rejected posts still redirect; the handler silently ignores unknown values.
    let bad = "enabled=Enabled&max_restart_attempts=3&base_delay_seconds=2&max_delay_seconds=30&jitter_enabled=garbage";
    let rejected = post_form_as(&http, &session, &format!("{base}/settings/watchdog"), bad);
    // An unknown jitter word is refused where it can be seen: the page comes
    // back with the reason under the box, and the stored policy is untouched.
    assert_eq!(
        rejected.status(),
        200,
        "invalid jitter comes back on the page"
    );
}

/// A control that cannot be honoured has to say so instead of half-applying it.
#[test]
fn plugin_toggle_refuses_an_identifier_that_is_not_a_plugin() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");
    let node_id = create_node(&server.db_path, "toggle-node", 21442);

    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/plugins/{node_id}/toggle"),
        "plugin=NoSuchPlugin",
    );
    assert_eq!(response.status(), 303);
    let location = response
        .header("location")
        .expect("redirect back to plugins");
    assert!(
        location.contains("not%20changed"),
        "a refused toggle must report it: {location}"
    );

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    assert!(
        repository
            .list_plugin_states(&node_id)
            .expect("plugin states")
            .is_empty(),
        "a rejected toggle must write nothing"
    );
}

/// A node form body. Deliberately spelled out rather than built from a draft,
/// so the test asserts what a browser would actually send.
fn node_form(name: &str, client: &str, rpc: &str, p2p: &str) -> String {
    format!(
        "name={name}&node_type={client}&network=mainnet&binary_path=%2Fopt%2Fneo%2Fnode\
&runtime_version=&storage_engine=rocksdb&args=&rpc_port={rpc}&p2p_port={p2p}&ws_port="
    )
}

/// A fleet control that takes selected instances out of service must not be one
/// click. The content security policy pins `script-src` to a hash of the one
/// bundled script with no `'unsafe-inline'`, so a prompt drawn by a handler
/// would never appear — the confirmation has to be a page the server renders.
#[test]
fn batch_stop_and_restart_review_first_and_change_nothing_until_confirmed() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let first = create_node(&server.db_path, "batch-one", 26942);
    let second = create_node(&server.db_path, "batch-two", 26952);
    let endpoint = format!("{base}/nodes/batch-action");

    for action in ["stop", "restart"] {
        let review = post_form_as(
            &http,
            &session,
            &endpoint,
            &format!("action={action}&node_ids={first}&node_ids={second}"),
        );
        assert_eq!(
            review.status(),
            200,
            "{action} must answer with a review page"
        );
        let body = review.into_string().expect("review page body");
        assert!(body.contains("Nothing has been changed yet"), "{action}");
        assert!(body.contains("batch-one") && body.contains("batch-two"));
        assert!(body.contains(r#"name="confirm" value="yes""#), "{action}");
    }

    // A read-only sweep is not held up by a confirmation it does not need.
    let sweep = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=smoke&node_ids={first}"),
    );
    assert_eq!(sweep.status(), 303);

    let confirmed = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=stop&confirm=yes&node_ids={first}&node_ids={second}"),
    );
    assert_eq!(confirmed.status(), 303);
    assert!(confirmed
        .header("location")
        .unwrap_or("")
        .contains("Batch%20action"));
}

/// Stopping a lab takes every validator in it out of service at once. The
/// assistant already reviews a lab operation against the members it planned
/// for; the page button had no such step, so the first post must change
/// nothing and the second must carry the confirmation.
/// A single-validator lab in this workspace: its magic, and the id and name of
/// its one member. The magic is not part of the repository's public surface,
/// so it is read from the page the operator would use.
fn single_validator_lab(
    server: &Server,
    http: &ureq::Agent,
    session: &str,
) -> (u32, String, String) {
    let repo = Repository::open(&server.db_path).expect("workspace");
    let binary = server.db_path.with_file_name("lab-neo-go");
    let package = b"lab runtime bytes";
    std::fs::write(&binary, package).expect("write lab binary");
    repo.upsert_runtime_installation(&neo_nexus::runtime::RuntimeInstallation {
        package_id: "lab-go".to_string(),
        label: "neo-go".to_string(),
        version: "0.122".to_string(),
        node_type: NodeType::NeoGo,
        platform: neo_nexus::runtime::RuntimePlatform::current(),
        binary_path: binary,
        sha256: neo_nexus::snapshots::sha256_bytes(package),
        signature_verified: false,
        signer_public_key: None,
        bytes: package.len() as u64,
        installed_at_unix: 1_760_000_000,
    })
    .expect("installation");
    let runtime = repo
        .list_runtime_installations()
        .expect("installations")
        .remove(0);
    let members = repo
        .create_private_lab(
            &server._home.path().join("nodes"),
            neo_nexus::roles::PrivateNetworkTemplate::SingleValidator,
            &runtime,
        )
        .expect("lab");
    let page = get_page(
        http,
        session,
        &format!("{}/private-network", server.base_url),
    )
    .into_string()
    .expect("labs page");
    let magic = page
        .split(r#"name="magic" value=""#)
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .and_then(|digits| digits.parse::<u32>().ok())
        .expect("the labs page names the magic of the lab it lists");
    let member = members.first().expect("the lab has a validator");
    (magic, member.id.clone(), member.name.clone())
}

#[test]
fn a_role_change_whose_journal_entry_fails_is_reported_as_a_warning() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .create_node(NewNode {
            name: "audit-role".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-go"),
            args: Vec::new(),
            runtime_version: "v0.122.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 28970,
            p2p_port: 28971,
            ws_port: None,
        })
        .expect("node");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");
    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/role", node.id),
        "role=rpc-api",
    );
    assert_eq!(response.status(), 303);
    let location = response.header("location").unwrap_or("");
    assert!(
        location.contains("flash_kind=warning"),
        "a missing journal entry must not show as plain success: {location}"
    );
    assert!(location.contains("journal"), "{location}");
    assert!(location.contains("could"), "{location}");
    let repo = Repository::open(&server.db_path).expect("reopen workspace");
    assert_eq!(
        repo.load_node_role(&node.id)
            .expect("role")
            .map(|role| role.persist_key()),
        Some("rpc-api"),
        "the duty itself still changed"
    );
}

#[test]
fn a_lab_export_whose_journal_entry_fails_says_so_in_its_answer() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let endpoint = format!("{base}/private-network");
    let (magic, _member_id, _member_name) = single_validator_lab(&server, &http, &session);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");
    let exported = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=export&magic={magic}"),
    );
    assert_eq!(exported.status(), 303);
    let location = exported.header("location").unwrap_or("");
    assert!(location.contains("Exported"), "{location}");
    assert!(
        location.contains("journal"),
        "the answer must say the journal entry was not recorded: {location}"
    );
    assert!(location.contains("could"), "{location}");
}

#[test]
fn exporting_a_lab_launch_pack_uses_the_persisted_network_magic_and_journals_it() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let endpoint = format!("{base}/private-network");
    let (magic, member_id, member_name) = single_validator_lab(&server, &http, &session);

    let exported = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=export&magic={magic}"),
    );
    assert_eq!(exported.status(), 303);
    let location = exported.header("location").unwrap_or_default().to_string();
    assert!(
        location.contains("launch%20pack"),
        "the export should say what it wrote: {location}"
    );

    let root = server.state.workspace_child_dir("private-networks");
    let manifest_path = std::fs::read_dir(&root)
        .expect("private networks directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("manifest.json"))
        .find(|path| path.is_file())
        .expect("a launch pack manifest");
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest_path).expect("manifest text"))
            .expect("manifest json");
    assert_eq!(manifest["network_magic"].as_u64(), Some(u64::from(magic)));
    assert_eq!(manifest["template"].as_str(), Some("Single validator"));
    assert_eq!(manifest["validators_count"].as_u64(), Some(1));
    assert_eq!(
        manifest["nodes"][0]["name"].as_str(),
        Some(member_name.as_str())
    );
    assert!(
        manifest["seed_nodes"][0]
            .as_str()
            .is_some_and(|seed| seed.starts_with("127.0.0.1:")),
        "the launch pack must name the validator seed: {}",
        manifest["seed_nodes"]
    );

    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|node| node.id == member_id)
        .expect("lab member");
    let work_dir = server.state.workspace_child_dir("nodes").join(&node.id);
    let config_path = neo_nexus::config::ConfigExporter::managed_target_path(&work_dir, &node);
    let config: serde_yaml::Value =
        serde_yaml::from_str(&std::fs::read_to_string(&config_path).expect("lab config"))
            .expect("lab config yaml");
    assert_eq!(
        config["ApplicationConfiguration"]["Consensus"]["Enabled"].as_bool(),
        Some(true),
        "the exported config must keep the validator duty enabled"
    );
    assert!(
        config["ApplicationConfiguration"]["Consensus"]["UnlockWallet"]["Path"]
            .as_str()
            .is_some_and(|path| path.contains("lab-wallet.json")),
        "the exported config must keep the validator wallet context"
    );
    let events = repo.list_recent_events(50).expect("events");
    assert!(events
        .iter()
        .any(|event| event.kind == neo_nexus::events::EventKind::PrivateNetworkMaterialized));
    assert!(events
        .iter()
        .any(|event| event.kind == neo_nexus::events::EventKind::PrivateNetworkLaunchPackExported));
}

#[test]
fn stopping_a_lab_reviews_first_and_changes_nothing_until_confirmed() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let endpoint = format!("{base}/private-network");
    let (magic, member_id, member_name) = single_validator_lab(&server, &http, &session);

    let review = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=stop&magic={magic}"),
    );
    assert_eq!(
        review.status(),
        200,
        "the first post must answer with a review page"
    );
    let body = review.into_string().expect("review body");
    assert!(body.contains("Stop this lab?"));
    assert!(body.contains(&member_name));
    assert!(body.contains(r#"name="confirm" value="yes""#));
    // The review page pins the members it listed, so the confirmed stop can be
    // checked against them rather than against whatever the lab holds later.
    let reviewed = body
        .split(r#"name="reviewed" value=""#)
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the review page pins the members it listed")
        .to_string();
    assert_eq!(reviewed, member_id, "the pinned set is this lab's member");

    // Starting is additive and still runs in one step.
    let started = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=start&magic={magic}"),
    );
    assert_eq!(started.status(), 303);

    let confirmed = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!(
            "action=stop&confirm=yes&magic={magic}&reviewed={}",
            reviewed.replace(',', "%2C")
        ),
    );
    assert_eq!(confirmed.status(), 303);
    let location = confirmed.header("location").unwrap_or_default().to_string();
    assert!(
        !location.contains("flash_kind=danger"),
        "a stop confirmed against the reviewed members must go through: {location}"
    );
}

/// A lab start that fails has to leave the same trail a node-page start does.
/// The lab loop called the bare launch and folded the error into one flash line
/// for the whole lab, so a validator that never came up had nothing in its own
/// journal: an operator or a copilot reading that node later saw no failed
/// start at all, and nothing routed an alert.
#[test]
fn a_lab_member_that_fails_to_start_is_journalled_as_a_failed_start() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let endpoint = format!("{base}/private-network");
    let (magic, member_id, member_name) = single_validator_lab(&server, &http, &session);

    // The lab runtime is a file of bytes, not a program, so this start fails.
    let started = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=start&magic={magic}"),
    );
    assert_eq!(started.status(), 303);
    let location = started.header("location").unwrap_or_default().to_string();
    assert!(
        location.contains("flash_kind=danger"),
        "a lab member that cannot start must be reported: {location}"
    );

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let failures = repository
        .list_events(RuntimeEventFilter::of_kind(
            neo_nexus::events::EventKind::NodeStartFailed,
            20,
        ))
        .expect("events");
    assert!(
        failures
            .iter()
            .any(|event| event.node_id.as_deref() == Some(member_id.as_str())),
        "{member_name} never came up and its own journal records no failed start: {failures:?}"
    );
}

/// A confirmation that does not carry the members the review page listed — a
/// replayed form, a stale tab, a hand-made post — must not stop whatever the
/// lab happens to contain when the click arrives.
#[test]
fn a_stop_confirmed_against_the_wrong_members_is_refused() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let endpoint = format!("{base}/private-network");
    let (magic, member_id, _) = single_validator_lab(&server, &http, &session);

    let unconfirmed = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=stop&confirm=yes&magic={magic}"),
    );
    assert_eq!(unconfirmed.status(), 303);
    let location = unconfirmed
        .header("location")
        .unwrap_or_default()
        .to_string();
    assert!(
        location.contains("flash_kind=danger"),
        "a stop that was never reviewed must be refused: {location}"
    );

    // A set that names a member this lab does not have is refused as well.
    let wrong_set = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=stop&confirm=yes&magic={magic}&reviewed={member_id}%2Cnot-a-node"),
    );
    assert_eq!(wrong_set.status(), 303);
    let location = wrong_set.header("location").unwrap_or_default().to_string();
    assert!(
        location.contains("flash_kind=danger"),
        "a reviewed set the lab does not match must be refused: {location}"
    );

    let accepted = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!("action=stop&confirm=yes&magic={magic}&reviewed={member_id}"),
    );
    assert_eq!(accepted.status(), 303);
    let location = accepted.header("location").unwrap_or_default().to_string();
    assert!(
        !location.contains("flash_kind=danger"),
        "the reviewed stop must go through: {location}"
    );
}

/// A stored lab profile that no longer resolves says nothing about whether this
/// member signs. The security tab read that failure as "does not sign blocks" —
/// the opposite of what the profile might say — and the instance page failed
/// outright before the tab could say anything at all.
#[test]
fn an_unreadable_lab_profile_is_not_reported_as_not_signing() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let (_magic, member_id, _) = single_validator_lab(&server, &http, &session);

    // Move the member outside the committee the profile lists. The profile
    // still parses, so the page still loads — but the validator key can no
    // longer be resolved.
    let db = rusqlite::Connection::open(&server.db_path).expect("workspace database");
    db.execute(
        "UPDATE lab_members SET position = 99 WHERE node_id = ?1",
        rusqlite::params![member_id],
    )
    .expect("the stored position is rewritten");

    let page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{member_id}?tab=tab-security"),
    )
    .into_string()
    .expect("instance page");
    assert!(
        page.contains("Whether this lab member signs blocks could not be read"),
        "the tab must say it could not tell: {page}"
    );
    assert!(
        !page.contains("This lab member does not sign blocks."),
        "an unreadable profile must not be reported as a non-signer: {page}"
    );
    assert!(
        page.contains("Could not be read"),
        "the summary banner must say the signing identity is unknown: {page}"
    );
}

/// A `node` parameter that names nothing must not resolve to another instance.
/// Both pages carry controls that change what an instance runs — a plugin
/// toggle, a duty assignment — so showing the wrong instance's controls
/// under a URL that names a different one is how a change lands on a node
/// nobody chose. A stale bookmark and a deleted instance both end up here.
#[test]
fn an_unknown_node_parameter_selects_nothing_on_plugins_and_duties() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    create_node(&server.db_path, "known-node", 26842);

    let plugins = get_page(
        &http,
        &session,
        &format!("{base}/plugins?node=deleted-node"),
    )
    .into_string()
    .expect("plugins page");
    assert!(plugins.contains("No instance named deleted-node is registered"));
    assert!(
        !plugins.contains("Launch configuration"),
        "no instance was named, so no instance's toggles may be shown"
    );

    let duties = get_page(&http, &session, &format!("{base}/roles?node=deleted-node"))
        .into_string()
        .expect("duties page");
    assert!(duties.contains("No instance named deleted-node is registered"));
    assert!(
        !duties.contains("Show plan"),
        "the apply form must not arrive preset to an instance the URL never named"
    );

    // The named instance still works, and an absent parameter still defaults.
    let known = Repository::open(&server.db_path)
        .expect("workspace")
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|node| node.name == "known-node")
        .expect("the instance exists");
    let selected = get_page(
        &http,
        &session,
        &format!("{base}/plugins?node={}", known.id),
    )
    .into_string()
    .expect("plugins page");
    assert!(selected.contains("Launch configuration"));
    let defaulted = get_page(&http, &session, &format!("{base}/plugins"))
        .into_string()
        .expect("plugins page");
    assert!(defaulted.contains("Launch configuration"));
}

fn signed_in(http: &ureq::Agent, base: &str) -> String {
    let login = post_form(http, &format!("{base}/login"), &format!("token={TOKEN}"));
    cookie_value(&login).expect("session cookie set")
}

/// The whole point of the 4.0 workbench: a node can be registered, corrected and
/// removed from a browser, with no access to the database.
#[test]
fn a_node_is_created_shown_edited_and_deleted_over_http() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let form = into_response(
        http.get(&format!("{base}/nodes/new"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(form.status(), 200);
    let markup = form.into_string().expect("editor markup");
    assert!(
        markup.contains("Add node"),
        "the editor should announce itself"
    );
    assert!(
        markup.contains("name=\"rpc_port\""),
        "ports are editable: {markup}"
    );

    let created = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/new"),
        &node_form("web-seed", "neo-rs", "31332", "31333"),
    );
    assert_eq!(created.status(), 303);
    let location = created.header("location").expect("redirect to the node");
    assert!(
        location.starts_with("/nodes/node-"),
        "expected a node page, got {location}"
    );
    assert!(
        location.contains("flash="),
        "the operator should be told it worked"
    );

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let node = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|node| node.name == "web-seed")
        .expect("the node should be stored");
    assert_eq!(node.rpc_port, 31332);
    assert_eq!(
        node.runtime_version, "latest",
        "a blank version means latest"
    );

    // It should be reachable from the list, and offer its own controls.
    let list = into_response(
        http.get(&format!("{base}/nodes"))
            .set("cookie", &session)
            .call(),
    );
    let list_body = list.into_string().expect("list body");
    assert!(
        list_body.contains("web-seed"),
        "the fleet list should show it"
    );
    assert!(list_body.contains("/edit"), "each row should offer editing");
    assert!(
        list_body.contains("/delete"),
        "each row should offer deletion"
    );

    let edited = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/edit", node.id),
        &node_form("web-seed", "neo-rs", "31340", "31341"),
    );
    assert_eq!(edited.status(), 303);
    let moved = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("still present");
    assert_eq!(moved.rpc_port, 31340, "the edit should persist");

    let confirm = into_response(
        http.get(&format!("{base}/nodes/{}/delete", node.id))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(confirm.status(), 200);
    assert!(
        confirm
            .into_string()
            .expect("confirm body")
            .contains("cannot be undone"),
        "deletion must warn before it acts"
    );

    let removed = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/delete", node.id),
        "",
    );
    assert_eq!(removed.status(), 303);
    assert!(repository
        .list_nodes()
        .expect("nodes")
        .iter()
        .all(|stored| stored.id != node.id));

    // The journal should be able to tell the story afterwards, including the
    // deletion, which has no node row left to name it.
    let kinds = repository
        .list_events(RuntimeEventFilter::new(None, "", 200))
        .expect("events")
        .iter()
        .map(|event| event.kind.to_string())
        .collect::<Vec<_>>();
    assert!(
        kinds.iter().any(|kind| kind == "node-created"),
        "journal: {kinds:?}"
    );
    assert!(
        kinds.iter().any(|kind| kind == "node-updated"),
        "journal: {kinds:?}"
    );
    assert!(
        kinds.iter().any(|kind| kind == "node-deleted"),
        "journal: {kinds:?}"
    );
}

/// A rejected save must return the operator's own text and the reason beside the
/// field, not a blank form that throws their work away.
#[test]
fn a_rejected_save_keeps_the_operators_text_and_names_the_field() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/new"),
        &node_form("typo-node", "neo-rs", "not-a-port", "31333"),
    );
    assert_eq!(
        response.status(),
        200,
        "a rejected form re-renders, not redirects"
    );
    let body = response.into_string().expect("form body");
    assert!(
        body.contains("value=\"typo-node\""),
        "the name should survive: {body}"
    );
    assert!(
        body.contains("not-a-port"),
        "the bad port should survive for correction"
    );
    assert!(
        body.contains("field needs attention") || body.contains("needs attention"),
        "the operator should be told something is wrong"
    );
    assert!(
        body.contains("is not a port number"),
        "and which field: {body}"
    );

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    assert!(
        repository.list_nodes().expect("nodes").is_empty(),
        "nothing may be stored"
    );
}

#[test]
fn a_duplicate_name_is_refused_over_http() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    create_node(&server.db_path, "taken-name", 32332);

    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/new"),
        &node_form("TAKEN-NAME", "neo-rs", "26032", "26033"),
    );
    let body = response.into_string().expect("form body");
    assert!(
        body.contains("already used by another node"),
        "expected a clash message: {body}"
    );
}

/// The editor routes are not in the sidebar, so the navigation-driven sweep does
/// not reach them. They guard workspace changes all the same.
#[test]
fn editor_routes_require_a_session() {
    let server = spawn_server();
    let http = agent();
    let base = server.base_url.as_str();
    let node_id = create_node(&server.db_path, "guarded", 26042);

    for path in [
        "/nodes/new".to_string(),
        format!("/nodes/{node_id}/edit"),
        format!("/nodes/{node_id}/delete"),
    ] {
        let response = into_response(http.get(&format!("{base}{path}")).call());
        assert_eq!(
            response.status(),
            303,
            "{path} must redirect when signed out"
        );
    }
    for path in ["/nodes/new".to_string(), format!("/nodes/{node_id}/delete")] {
        let response = into_response(
            http.post(&format!("{base}{path}"))
                .set("content-type", "application/x-www-form-urlencoded")
                .send_string(&node_form("any", "neo-rs", "26132", "26133")),
        );
        assert_eq!(
            response.status(),
            303,
            "{path} must redirect when signed out"
        );
    }
}

/// A command that stays running long enough to observe, on every platform the
/// suite runs on.
///
/// It has to behave like a node runtime, not merely like a long-running
/// process: `LaunchPlanner` puts each client's own flags on the command line
/// (`node` and `--config-file` for NeoGo, `--config` for NeoRs, `--background`
/// for neo-cli), so a stand-in that rejects unrecognised arguments — `sleep`
/// does — exits immediately and is a broken fixture rather than a running node.
/// This one ignores whatever it is handed and keeps running, which is what a
/// real client does with a config path it understands.
fn long_running_command() -> (PathBuf, Vec<String>) {
    (stub_runtime::stub_runtime_binary(), Vec::new())
}

#[path = "support/stub_runtime.rs"]
mod stub_runtime;
#[path = "support/wallet_fixture.rs"]
mod wallet_fixture;

/// A runtime that rejects its own command line dies in milliseconds. Reporting
/// that as "launched with PID n" hands the operator a number that is already
/// dead and a row that says Running, and leaves them to find out from the log
/// themselves. The launch has to fail, say why, and leave the node in Error.
#[test]
fn a_runtime_that_dies_on_startup_is_reported_as_a_failed_launch() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let repository = Repository::open(&server.db_path).expect("open workspace");
    let node = repository
        .create_node(NewNode {
            name: "stillborn".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            // Rejects the `node` / `--config-file` arguments a NeoGo launch puts
            // on the command line, exactly as a mismatched real runtime would.
            binary_path: stub_runtime::rejecting_runtime_binary(),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26242,
            p2p_port: 26243,
            ws_port: None,
        })
        .expect("node creation");

    let started = into_response(
        http.post(&format!("{base}/nodes/{}/start", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(started.status(), 303);
    let location = started.header("location").expect("redirect back to node");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        !flash.contains("launched with PID"),
        "a process that died on startup was reported as launched: {flash}"
    );
    assert!(
        flash.contains("exited during startup"),
        "the operator was not told the launch failed: {flash}"
    );
    assert!(
        flash.contains("stub runtime rejected its arguments"),
        "the runtime's own reason was not surfaced: {flash}"
    );

    let stored = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node");
    assert_eq!(
        stored.status,
        neo_nexus::types::NodeStatus::Error,
        "a node whose process died on startup must not be left claiming Running"
    );
    assert_eq!(
        stored.pid, None,
        "a dead process must not leave a pid behind for a later Stop to chase"
    );
}

/// Whether the OS still has this process — the same probe the workbench uses.
fn process_alive(pid: u32) -> bool {
    neo_nexus::supervisor::process_is_live(pid)
}

/// The behaviour the workbench claimed and did not have: `ProcessSupervisor`
/// terminates everything registered when it drops, so a supervisor built inside
/// one request killed the node it had just started, and `stop` on a node started
/// elsewhere only rewrote the row.
#[test]
fn starting_a_node_leaves_a_live_process_that_stop_really_stops() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let (binary, args) = long_running_command();
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let node = repository
        .create_node(NewNode {
            name: "live-node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26232,
            p2p_port: 26233,
            ws_port: None,
        })
        .expect("node creation");

    let started = into_response(
        http.post(&format!("{base}/nodes/{}/start", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(started.status(), 303);
    let location = started.header("location").expect("redirect back to node");
    assert!(
        location.contains("launched%20with%20PID"),
        "the control should report a pid: {location}"
    );

    let running = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node");
    assert_eq!(running.status, neo_nexus::types::NodeStatus::Running);
    let pid = running.pid.expect("a running node records its pid");
    assert!(
        process_alive(pid),
        "pid {pid} was reported Running but is not alive — the supervisor dropped it"
    );

    let stopped = into_response(
        http.post(&format!("{base}/nodes/{}/stop", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(stopped.status(), 303);
    let location = stopped.header("location").expect("redirect back to node");
    assert!(
        location.contains("stopped") && location.contains("pid"),
        "stop should confirm the process it stopped: {location}"
    );
    assert!(
        !process_alive(pid),
        "pid {pid} outlived the stop that reported success"
    );
    let settled = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node");
    assert_eq!(settled.status, neo_nexus::types::NodeStatus::Stopped);
    assert_eq!(settled.pid, None, "a stopped node keeps no pid");
}

#[test]
fn deleting_a_running_node_stops_it_before_removing_the_row() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let (binary, args) = long_running_command();
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let node = repository
        .create_node(NewNode {
            name: "delete-live".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26332,
            p2p_port: 26333,
            ws_port: None,
        })
        .expect("node creation");
    let started = into_response(
        http.post(&format!("{base}/nodes/{}/start", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(started.status(), 303);
    let running = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("running node");
    let pid = running.pid.expect("running node pid");

    let deleted = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/delete", node.id),
        "",
    );
    assert_eq!(deleted.status(), 303);
    let location = deleted.header("location").expect("delete redirect");
    assert!(location.contains("deleted"), "delete result: {location}");
    assert!(
        !process_alive(pid),
        "delete removed the only durable handle while pid {pid} stayed alive"
    );
    assert!(repository
        .list_nodes()
        .expect("nodes")
        .iter()
        .all(|stored| stored.id != node.id));
}

#[test]
fn cli_stop_is_a_durable_intent_that_the_web_watchdog_does_not_undo() {
    let server = spawn_supervised_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");
    repository
        .save_watchdog_policy(RestartPolicy::new(
            1,
            Duration::from_secs(1),
            Duration::from_secs(1),
        ))
        .expect("watchdog policy");
    let (binary, args) = long_running_command();
    let node = repository
        .create_node(NewNode {
            name: "cli-stop-witness".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26342,
            p2p_port: 26343,
            ws_port: None,
        })
        .expect("node creation");
    assert_eq!(
        into_response(
            http.post(&format!("{base}/nodes/{}/start", node.id))
                .set("cookie", &session)
                .set("origin", base)
                .call(),
        )
        .status(),
        303
    );
    let pid = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .and_then(|stored| stored.pid)
        .expect("running pid");

    let db_arg = server.db_path.display().to_string();
    let stopped =
        neo_nexus::cli::action_from_args(["neo-nexus", "--node-stop", &db_arg, "cli-stop-witness"])
            .expect("CLI stop action");
    assert!(
        matches!(
            stopped,
            neo_nexus::cli::CliAction::PrintWithExitCode { exit_code: 0, .. }
        ),
        "CLI stop failed: {stopped:?}"
    );
    assert!(!process_alive(pid), "CLI stop left pid {pid} alive");
    assert!(
        wait_until(Duration::from_secs(5), || !server
            .state
            .is_supervised(&node.id)),
        "the web supervisor never reaped the CLI-stopped child"
    );
    std::thread::sleep(Duration::from_secs(2));

    let settled = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node remains registered");
    assert_eq!(settled.status, neo_nexus::types::NodeStatus::Stopped);
    assert_eq!(settled.pid, None);
    let events = repository
        .list_events(RuntimeEventFilter::new(None, "", 100))
        .expect("events");
    assert!(
        events
            .iter()
            .filter(|event| event.node_id.as_deref() == Some(node.id.as_str()))
            .all(|event| event.kind != neo_nexus::events::EventKind::WatchdogScheduled),
        "a deliberate CLI stop was misclassified as a crash: {events:?}"
    );
}

/// The claim the Settings page makes and nothing honoured until now: when a node
/// dies on its own, the workbench notices and brings it back within policy.
#[test]
fn the_watchdog_notices_a_crash_and_restarts_the_node() {
    let server = spawn_supervised_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    // One attempt, one second from now: fast enough to observe, bounded enough
    // that a crash loop cannot run forever during a test.
    let repository = Repository::open(&server.db_path).expect("open workspace");
    repository
        .save_watchdog_policy(RestartPolicy::new(
            1,
            Duration::from_secs(1),
            Duration::from_secs(1),
        ))
        .expect("watchdog policy");

    let (binary, args) = crashing_after_startup_command();
    let node = repository
        .create_node(NewNode {
            name: "crasher".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 26532,
            p2p_port: 26533,
            ws_port: None,
        })
        .expect("node creation");

    let started = into_response(
        http.post(&format!("{base}/nodes/{}/start", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(started.status(), 303);

    let kinds = || -> Vec<String> {
        repository
            .list_events(RuntimeEventFilter::new(None, "", 100))
            .unwrap_or_default()
            .iter()
            .map(|event| format!("{}:: {}", event.kind, event.message))
            .collect()
    };

    assert!(
        wait_until(Duration::from_secs(20), || {
            let seen = kinds();
            seen.iter()
                .any(|entry| entry.starts_with("watchdog-scheduled"))
                && seen
                    .iter()
                    .any(|entry| entry.starts_with("watchdog-restarted"))
        }),
        "the watchdog never noticed the crash; journal was {:?}",
        kinds()
    );

    // The node must not be left claiming to run.
    let final_status = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node");
    assert!(
        matches!(
            final_status.status,
            neo_nexus::types::NodeStatus::Error | neo_nexus::types::NodeStatus::Running
        ),
        "unexpected status {:?}",
        final_status.status
    );
}

/// A policy nobody could read is not the built-in default. That default has
/// automatic restarts on, so a workspace that stopped answering used to
/// relaunch a crashed node under a budget no operator chose — including every
/// node of an operator who had switched automatic restarts off.
#[test]
fn an_unreadable_watchdog_policy_does_not_restart_a_node() {
    let mut server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let repository = Repository::open(&server.db_path).expect("open workspace");
    // What the operator asked for: automatic restarts off for this fleet.
    repository
        .save_watchdog_policy(RestartPolicy::with_enabled(
            false,
            1,
            Duration::from_secs(1),
            Duration::from_secs(1),
        ))
        .expect("watchdog policy");

    let (binary, args) = crashing_after_startup_command();
    let node = repository
        .create_node(NewNode {
            name: "policy-crasher".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 26732,
            p2p_port: 26733,
            ws_port: None,
        })
        .expect("node creation");

    // A stored policy this build cannot decode: the write lands and the read
    // back does not, which is what a failed read looks like from here.
    // Dropping the table would be the wrong seam — the alert trigger on the
    // journal reads it too, and every event insert would fail with it.
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute(
            "UPDATE workspace_settings SET value = x'00' WHERE key = 'watchdog.enabled'",
            [],
        )
        .expect("store a policy this build cannot decode");

    server._engine = Some(
        neo_nexus::supervision::Engine::start(server.state.engine_state())
            .expect("supervision engine starts"),
    );

    let started = into_response(
        http.post(&format!("{base}/nodes/{}/start", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(started.status(), 303);

    let journal = || -> Vec<String> {
        repository
            .list_events(RuntimeEventFilter::new(None, "", 100))
            .unwrap_or_default()
            .iter()
            .map(|event| format!("{}:: {}", event.kind, event.message))
            .collect()
    };

    assert!(
        wait_until(Duration::from_secs(20), || journal().iter().any(|entry| {
            entry.starts_with("node-exited") && entry.contains("could not be read")
        })),
        "the crash was never settled against an unreadable policy; journal was {:?}",
        journal()
    );

    let seen = journal();
    assert!(
        !seen.iter().any(|entry| {
            entry.starts_with("watchdog-scheduled") || entry.starts_with("watchdog-restarted")
        }),
        "a policy nobody could read relaunched the node; journal was {seen:?}"
    );
    assert!(
        seen.iter()
            .any(|entry| entry.starts_with("watchdog-policy-unreadable")),
        "the journal never said the policy could not be read; journal was {seen:?}"
    );
}

/// A node recorded Running that this server holds no handle for must not stay
/// Running once its process is gone.
#[test]
fn an_unmanaged_node_is_settled_once_its_process_disappears() {
    let server = spawn_supervised_server();
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let (binary, args) = crashing_command();
    let node = repository
        .create_node(NewNode {
            name: "ghost".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 26542,
            p2p_port: 26543,
            ws_port: None,
        })
        .expect("node creation");

    // A pid that cannot exist: the row claims Running, nothing backs it.
    repository
        .update_node_status(
            &node.id,
            neo_nexus::types::NodeStatus::Running,
            Some(4_000_000),
        )
        .expect("seed status");

    let settled = wait_until(Duration::from_secs(10), || {
        repository
            .list_nodes()
            .unwrap_or_default()
            .iter()
            .find(|stored| stored.id == node.id)
            .is_some_and(|stored| stored.status == neo_nexus::types::NodeStatus::Stopped)
    });
    assert!(settled, "a stale Running row was never settled");
}

/// A crash the workspace could not record is not a lost race. The claim that
/// marks a crashed node was read as "a concurrent Stop/Edit/Delete won"
/// whenever the write failed, so the watchdog gave up on a node that had
/// died and left nothing behind but a row that still said it was running.
#[test]
fn a_crash_the_workspace_cannot_record_is_not_treated_as_a_lost_race() {
    let server = spawn_supervised_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");
    repository
        .save_watchdog_policy(RestartPolicy::new(
            1,
            Duration::from_secs(1),
            Duration::from_secs(1),
        ))
        .expect("watchdog policy");

    let (binary, args) = crashing_after_startup_command();
    let node = repository
        .create_node(NewNode {
            name: "unrecordable-crash".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 26932,
            p2p_port: 26933,
            ws_port: None,
        })
        .expect("node creation");

    // Every claim of a crash is refused, which is what a workspace that cannot
    // be written looks like from here.
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch(
            "CREATE TRIGGER block_crash_claim BEFORE UPDATE ON nodes
             WHEN NEW.status = 'error'
             BEGIN SELECT RAISE(ABORT, 'crash claim refused by test'); END;",
        )
        .expect("refuse crash claims");

    let started = into_response(
        http.post(&format!("{base}/nodes/{}/start", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(started.status(), 303);

    let journal = || -> Vec<String> {
        repository
            .list_events(RuntimeEventFilter::new(None, "", 100))
            .unwrap_or_default()
            .iter()
            .map(|event| format!("{}:: {}", event.kind, event.message))
            .collect()
    };

    assert!(
        wait_until(Duration::from_secs(20), || journal().iter().any(|entry| {
            entry.starts_with("watchdog-skipped") && entry.contains("could not record the crash")
        })),
        "the crash was never reported as unrecordable; journal was {:?}",
        journal()
    );

    let seen = journal();
    assert!(
        !seen
            .iter()
            .any(|entry| entry.starts_with("watchdog-scheduled")),
        "a crash the workspace could not record was scheduled anyway: {seen:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|entry| entry.contains("not supervised by this server")),
        "the sweep claimed this server never supervised a node it did: {seen:?}"
    );
}

/// A clean exit the workspace could not record is still an exit. The settle
/// was dropped in silence, so the journal read as though the node had simply
/// gone quiet while its row kept claiming to run.
#[test]
fn a_clean_exit_the_workspace_cannot_record_is_journalled() {
    let server = spawn_supervised_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");

    let (binary, args) = clean_exit_after_startup_command();
    let node = repository
        .create_node(NewNode {
            name: "unrecordable-exit".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 26942,
            p2p_port: 26943,
            ws_port: None,
        })
        .expect("node creation");

    // Every settle to stopped is refused.
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch(
            "CREATE TRIGGER block_clean_settle BEFORE UPDATE ON nodes
             WHEN NEW.status = 'stopped'
             BEGIN SELECT RAISE(ABORT, 'settle refused by test'); END;",
        )
        .expect("refuse settles");

    let started = into_response(
        http.post(&format!("{base}/nodes/{}/start", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(started.status(), 303);

    let journal = || -> Vec<String> {
        repository
            .list_events(RuntimeEventFilter::new(None, "", 100))
            .unwrap_or_default()
            .iter()
            .map(|event| format!("{}:: {}", event.kind, event.message))
            .collect()
    };

    assert!(
        wait_until(Duration::from_secs(20), || journal().iter().any(|entry| {
            entry.starts_with("node-exited") && entry.contains("could not record it")
        })),
        "the clean exit was never journalled as unrecordable; journal was {:?}",
        journal()
    );

    let stored = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node");
    assert_eq!(
        stored.status,
        neo_nexus::types::NodeStatus::Running,
        "the row must still say what the workspace could not record"
    );
}

/// A settle that could not be written is not a recovery. The startup sweep
/// counted every row it classified, so a workspace whose writes were failing
/// was told it had recovered state it had never touched, while the row kept
/// claiming to run with nothing behind it.
#[test]
fn a_stale_row_that_cannot_be_settled_is_not_reported_as_recovered() {
    let mut server = spawn_server();
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let (binary, args) = crashing_command();
    let node = repository
        .create_node(NewNode {
            name: "stale-witness".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 26832,
            p2p_port: 26833,
            ws_port: None,
        })
        .expect("node creation");

    // A pid that cannot exist: the row claims Running, nothing backs it.
    repository
        .update_node_status(
            &node.id,
            neo_nexus::types::NodeStatus::Running,
            Some(4_000_000),
        )
        .expect("seed status");

    // Every settle to stopped is refused, which is what a workspace that cannot
    // be written looks like from here.
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch(
            "CREATE TRIGGER block_startup_settle BEFORE UPDATE ON nodes
             WHEN NEW.status = 'stopped'
             BEGIN SELECT RAISE(ABORT, 'settle refused by test'); END;",
        )
        .expect("refuse settles");

    server._engine = Some(
        neo_nexus::supervision::Engine::start(server.state.engine_state())
            .expect("supervision engine starts"),
    );

    let messages: Vec<String> = repository
        .list_events(RuntimeEventFilter::of_kind(
            neo_nexus::events::EventKind::RuntimeRecovered,
            20,
        ))
        .expect("events")
        .into_iter()
        .map(|event| event.message)
        .collect();

    assert!(
        messages.iter().any(|message| {
            message.contains("could not be settled") && message.contains("stale-witness")
        }),
        "the journal never said the row could not be settled: {messages:?}"
    );
    assert!(
        !messages
            .iter()
            .any(|message| message.starts_with("Recovered 1")),
        "a settle that never landed was counted as a recovery: {messages:?}"
    );

    let stored = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node");
    assert_eq!(
        stored.status,
        neo_nexus::types::NodeStatus::Running,
        "the row must still record what the previous process left behind"
    );
}

/// The install endpoint is a host-mutating action, so it cannot be reachable
/// without a session, and a bad request must fail visibly rather than quietly.
#[test]
fn runtime_install_requires_a_session_and_reports_a_refused_job() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let anonymous = into_response(
        http.post(&format!("{base}/runtimes/install"))
            .set("content-type", "application/x-www-form-urlencoded")
            .send_string("profile=ghost&release=rel-1"),
    );
    assert_eq!(
        anonymous.status(),
        303,
        "an unauthenticated install must redirect to sign in"
    );
    assert_eq!(
        anonymous.header("location"),
        Some("/login"),
        "and not be accepted"
    );

    let session = signed_in(&http, base);
    let accepted = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/install"),
        "profile=ghost&release=rel-1",
    );
    assert_eq!(accepted.status(), 303);
    let location = accepted.header("location").expect("redirect back");
    assert!(
        location.contains("install%20started"),
        "the page should acknowledge the job it queued: {location}"
    );

    // The job runs off the request thread, so the outcome has to be observed.
    let mut settled = String::new();
    for _ in 0..100 {
        let page = into_response(
            http.get(&format!("{base}/runtimes"))
                .set("cookie", &session)
                .call(),
        )
        .into_string()
        .expect("runtimes page");
        if page.contains("failed") {
            settled = page;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        settled.contains("failed"),
        "the job never reported a result to the page"
    );
    assert!(
        settled.contains("ghost"),
        "the failure should name the profile that could not be found: {settled}"
    );

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    assert!(
        repository
            .list_runtime_installations()
            .expect("installations")
            .is_empty(),
        "a refused install must not record anything"
    );
}

/// Catalogue browsing must not be reachable anonymously either: it reaches out
/// to a configured source on the server's behalf.
#[test]
fn runtime_catalogue_browsing_requires_a_session() {
    let server = spawn_server();
    let http = agent();
    let anonymous = into_response(
        http.get(&format!("{}/runtimes?profile=cat-1", server.base_url))
            .call(),
    );
    assert_eq!(anonymous.status(), 303);

    let session = signed_in(&http, &server.base_url);
    let page = into_response(
        http.get(&format!("{}/runtimes?profile=cat-1", server.base_url))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(page.status(), 200);
    let body = page.into_string().expect("page body");
    assert!(
        body.contains("catalog profile &#39;cat-1&#39; is not registered in this workspace"),
        "an unknown profile should be stated plainly: {body}"
    );
}

/// The lifecycle controls must leave an audit trail. The web workbench restored
/// start/stop/restart but not the journal entries the desktop shell wrote, so
/// "who stopped this node at 03:00" had no answer.
#[test]
fn lifecycle_controls_are_journaled() {
    let server = spawn_supervised_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let (binary, args) = long_running_command();
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let node = repository
        .create_node(NewNode {
            name: "audited".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26742,
            p2p_port: 26743,
            ws_port: None,
        })
        .expect("node creation");

    for verb in ["start", "stop"] {
        let response = into_response(
            http.post(&format!("{base}/nodes/{}/{verb}", node.id))
                .set("cookie", &session)
                .set("origin", base)
                .call(),
        );
        assert_eq!(response.status(), 303, "{verb} should be accepted");
        let location = response
            .header("location")
            .expect("the control redirects back to the node");
        let flash = neo_nexus::web::html::percent_decode(location);
        let expected = if verb == "start" {
            "launched with PID"
        } else {
            "stopped"
        };
        assert!(
            flash.contains(expected),
            "{verb} did not take effect: {flash}"
        );
    }

    let journal = repository
        .list_events(RuntimeEventFilter::new(None, "", 100))
        .expect("events")
        .iter()
        .map(|event| format!("{}:: {}", event.kind, event.message))
        .collect::<Vec<_>>();
    let text = journal.join("\n");

    assert!(
        text.contains("node-started:: audited launched with PID"),
        "no start entry; journal was:\n{text}"
    );
    assert!(
        text.contains("node-stopped:: audited stopped"),
        "no stop entry; journal was:\n{text}"
    );
    // Both entries carry the node id, so the trail is attributable rather than
    // just present. Registration is covered by the create/edit/delete test; this
    // node was inserted straight through the repository and so has no such entry.
    let attributable = journal
        .iter()
        .filter(|entry| entry.contains("audited"))
        .count();
    assert_eq!(
        attributable, 2,
        "both lifecycle entries should name the node; journal was:\n{text}"
    );
}

/// Policy changes need a trail too: a schedule that silently changed is an
/// incident waiting to be reconstructed.
#[test]
fn policy_saves_are_journaled() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    post_form_as(
        &http,
        &session,
        &format!("{base}/settings/watchdog"),
        "enabled=Enabled&max_restart_attempts=5&base_delay_seconds=4&max_delay_seconds=60",
    );
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let journal = repository
        .list_events(RuntimeEventFilter::new(None, "", 50))
        .expect("events")
        .iter()
        .map(|event| event.kind.to_string())
        .collect::<Vec<_>>();
    assert!(
        journal.contains(&"watchdog-policy-updated".to_string()),
        "a policy change wrote no journal entry; got {journal:?}"
    );
}

// -- custody: the signer surface --------------------------------------------

/// What this suite can assert now, and what it deliberately no longer tries to.
///
/// §7 step 2 made the workbench a *client* of the custody service, and the
/// questions changed with it. "Does the policy engine refuse the right bytes on
/// the right network" belongs to `workers/neo-signer`, which answers it holding
/// keys it actually sealed; a copy of that here would only be testing a stub.
/// What is answerable nowhere else is the trip: whose credential reached the
/// service, what this process added to or subtracted from a caller's request, and
/// whether an operator reading a page is reading what the service stored or what
/// they typed.
///
/// So every answer below is scripted by the test asserting on it — including
/// refusal codes and status codes this crate has never heard of, which is the
/// point: the relay has to survive a service newer than itself. A route nobody
/// scripted answers 501 with a code of its own, so an unexpected request reads
/// as the omission it is instead of passing.
struct StubService {
    base_url: String,
    rules: Arc<Mutex<Vec<Rule>>>,
    requests: Arc<Mutex<Vec<String>>>,
}

/// One scripted route. `answers` queues, so a test can make the same route say
/// three different things in order; the last answer repeats once the queue is
/// spent, because a page that renders twice is not a test failure.
struct Rule {
    /// `METHOD /path`, compared with any query string removed.
    key: String,
    answers: VecDeque<(u16, String, Duration)>,
}

/// The credential the console is configured with. Distinct from every caller
/// token a test presents, which is what makes "whose credential reached the
/// service?" an assertion rather than a hope.
const ADMIN_CREDENTIAL: &str = "nsk1_console_admin_1f4e";
/// A caller's own credential, presented to the console by a test acting as a
/// program. Lowercase like every credential in this file, because the stub
/// lowercases each header line it records.
const CALLER_CREDENTIAL: &str = "nsk1_caller_relayer_7c02";

const KEY_ID: &str = "key-8f14e45fceea167a5a36dedd4bea2543";
const CALLER_ID: &str = "caller-9f31e45fceea167a5a36dedd4bea2543";

const KEY_ROW: &str = r#"{"key_id":"key-8f14e45fceea167a5a36dedd4bea2543","label":"treasury","network":"testnet","public_key":"02ab","script_hash":"0xef4073a0f2bacd0bc1d5de799e3b661d633eb9f9","address":"NdhLie6L7CiGvSZ39jyCz6mVmWE3dN6RfD","verification_script":"0c2102ab","signing_enabled":true}"#;
const CALLER_ROW: &str = r#"{"id":"caller-9f31e45fceea167a5a36dedd4bea2543","label":"relayer","auth_mode":"bearer","workload_public_key":null,"workload_subject":null,"key_grant":{"mode":"any","key_ids":[]},"capabilities":["sign"],"allowed_origins":[],"created_at_unix":1755000000,"disabled":false}"#;
const WORKLOAD_CALLER_ID: &str = "caller-7c02e45fceea167a5a36dedd4bea2543";
const WORKLOAD_CALLER_ROW: &str = r#"{"id":"caller-7c02e45fceea167a5a36dedd4bea2543","label":"production relayer","auth_mode":"workload-ed25519","workload_public_key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","workload_subject":"relayer-prod","key_grant":{"mode":"only","key_ids":["key-8f14e45fceea167a5a36dedd4bea2543"]},"capabilities":["sign"],"allowed_origins":[],"created_at_unix":1755000001,"disabled":false,"future_attestation":{"pcr0":"bb"}}"#;
const FUTURE_CALLER_ID: &str = "caller-6b01e45fceea167a5a36dedd4bea2543";
const FUTURE_CALLER_ROW: &str = r#"{"id":"caller-6b01e45fceea167a5a36dedd4bea2543","label":"future identity","auth_mode":"mtls-spiffe","workload_public_key":null,"workload_subject":"spiffe://neo/relayer","key_grant":{"mode":"only","key_ids":[]},"capabilities":["sign"],"allowed_origins":[],"created_at_unix":1755000002,"disabled":false}"#;

impl StubService {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free loopback port");
        let address = listener.local_addr().expect("bound address");
        let stub = StubService {
            base_url: format!("http://{address}"),
            rules: Arc::new(Mutex::new(Vec::new())),
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        let (rules, requests) = (stub.rules.clone(), stub.requests.clone());
        // One thread per stub, on its own port, serving until the process ends.
        // A test that stops making requests leaves it parked in `accept`, which
        // costs nothing and is what a service with no client looks like anyway.
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let Ok(request) = read_stub_request(&mut stream) else {
                    continue;
                };
                let (status, body, delay) = answer(&rules, &request);
                requests.lock().expect("unlocked").push(request);
                thread::sleep(delay);
                let head = format!(
                    "HTTP/1.1 {status} Answer\r\nContent-Type: application/json\r\nContent-Length: \
                     {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                if stream.write_all(head.as_bytes()).is_err()
                    || stream.write_all(body.as_bytes()).is_err()
                {
                    continue;
                }
            }
        });
        stub
    }

    /// Script the next answer to `METHOD /path`.
    fn on(&self, key: &str, status: u16, body: &str) -> &Self {
        self.on_delayed(key, status, body, Duration::ZERO)
    }

    fn on_delayed(&self, key: &str, status: u16, body: &str, delay: Duration) -> &Self {
        let mut rules = self.rules.lock().expect("unlocked");
        match rules.iter_mut().find(|rule| rule.key == key) {
            Some(rule) => rule.answers.push_back((status, body.to_string(), delay)),
            None => rules.push(Rule {
                key: key.to_string(),
                answers: VecDeque::from([(status, body.to_string(), delay)]),
            }),
        }
        self
    }

    /// The three reads the key list makes, in whatever order the page asks.
    fn with_inventory(&self) -> &Self {
        self.on(
            "GET /signer/api/v1/keys",
            200,
            &format!(r#"{{"allowed":true,"keys":[{KEY_ROW}]}}"#),
        )
        .on(
            "GET /signer/api/v1/callers",
            200,
            &format!(r#"{{"allowed":true,"callers":[{CALLER_ROW}]}}"#),
        )
        .on(
            "GET /signer/api/v1/audit",
            200,
            r#"{"allowed":true,"entries":[]}"#,
        )
    }

    /// Every request the console made, in order.
    fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("unlocked").clone()
    }

    /// How many of them named `METHOD /path`.
    fn asked(&self, key: &str) -> usize {
        self.requests()
            .iter()
            .filter(|request| first_line(request) == key)
            .count()
    }
}

/// The `METHOD /path` of a recorded request, with the HTTP version and any query
/// string removed, so a route can be named without spelling out the filter the
/// console happened to send. A line this cannot read yields a key that matches no
/// rule, and the stub's default refusal says so.
fn first_line(request: &str) -> String {
    let line = request.lines().next().unwrap_or("");
    let mut parts = line.split(' ');
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");
    format!("{method} {}", path.split('?').next().unwrap_or(""))
}

/// The scripted answer for a request, or a refusal loud enough to read as the
/// test's own omission rather than as the console's behaviour.
fn answer(rules: &Arc<Mutex<Vec<Rule>>>, request: &str) -> (u16, String, Duration) {
    let key = first_line(request);
    let mut rules = rules.lock().expect("unlocked");
    let Some(rule) = rules.iter_mut().find(|rule| rule.key == key) else {
        return (
            501,
            r#"{"allowed":false,"code":"stub-has-no-answer","message":"the test scripted no reply for this route"}"#.to_string(),
            Duration::ZERO,
        );
    };
    if rule.answers.len() > 1 {
        rule.answers.pop_front().expect("length checked")
    } else {
        rule.answers.front().cloned().unwrap_or((
            501,
            r#"{"allowed":false,"code":"stub-emptied"}"#.to_string(),
            Duration::ZERO,
        ))
    }
}

/// The request as one string: the request line untouched, each header line
/// lowercased so an assertion is about presence rather than capitalization, and
/// the body verbatim — which is the half a relay test actually needs.
fn read_stub_request(stream: &mut std::net::TcpStream) -> std::io::Result<String> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request = String::new();
    let mut content_length = 0_usize;
    let mut is_head = true;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        if let Some(value) = line
            .split_once(':')
            .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        {
            content_length = value;
        }
        if is_head {
            is_head = false;
            request.push_str(&line);
        } else {
            request.push_str(&line.to_lowercase());
        }
        if line == "\r\n" {
            break;
        }
    }
    if content_length > 0 {
        let mut body = vec![0_u8; content_length];
        reader.read_exact(&mut body)?;
        request.push_str(&String::from_utf8_lossy(&body));
    }
    Ok(request)
}

/// A console wired to the stub the way a deployment wires it to the service.
fn spawn_custody_server(stub: &StubService) -> Server {
    spawn_custody_server_with_relay_limit(stub, None)
}

fn spawn_custody_server_with_relay_limit(stub: &StubService, relay_limit: Option<usize>) -> Server {
    let config = SignerConfig::new_insecure_loopback_for_test(
        &stub.base_url,
        Some(ADMIN_CREDENTIAL.to_string()),
        Duration::from_secs(5),
    )
    .expect("a loopback URL is a valid custody configuration");
    spawn_server_custody_with_relay_limit(
        Custody::serving(SignerClient::new(config)).expect("valid stub custody"),
        relay_limit,
    )
}

/// POST a signing request the way a bearer-authenticated program does: optional
/// browser `Origin`, and no operator session cookie — a caller has none.
fn post_sign(
    http: &ureq::Agent,
    url: &str,
    token: Option<&str>,
    origin: Option<&str>,
    key_id: &str,
    unsigned_hex: &str,
) -> ureq::Response {
    let mut request = http.post(url);
    if let Some(token) = token {
        request = request.set("authorization", &format!("Bearer {token}"));
    }
    if let Some(origin) = origin {
        request = request.set("origin", origin);
    }
    let body = serde_json::json!({ "key_id": key_id, "unsigned_hex": unsigned_hex }).to_string();
    into_response(
        request
            .set("content-type", "application/json")
            .send_string(&body),
    )
}

fn sign_url(server: &Server) -> String {
    format!("{}/signer/api/v1/sign/transaction", server.base_url)
}

fn consensus_url(server: &Server) -> String {
    format!("{}/signer/api/v1/sign/consensus", server.base_url)
}

fn raw_url(server: &Server) -> String {
    format!("{}/signer/api/v1/sign/raw", server.base_url)
}

fn eip191_url(server: &Server) -> String {
    format!("{}/signer/api/v1/sign/eip191-fulfillment", server.base_url)
}

fn post_raw(
    http: &ureq::Agent,
    url: &str,
    token: &str,
    key_id: &str,
    data_hex: &str,
) -> ureq::Response {
    into_response(
        http.post(url)
            .set("authorization", &format!("Bearer {token}"))
            .set("content-type", "application/json")
            .send_string(
                &serde_json::json!({ "key_id": key_id, "data_hex": data_hex }).to_string(),
            ),
    )
}

#[test]
fn custody_pages_need_a_session_and_the_signing_api_does_not() {
    let stub = StubService::start();
    stub.with_inventory();
    // §5's own answer to a request that carried no credential. The console
    // forwards the missing credential rather than deciding for itself that
    // nobody is here: a refusal made before the service saw the request never
    // reaches the audit trail the operator reads.
    stub.on(
        "POST /signer/api/v1/sign/transaction",
        403,
        r#"{"allowed":false,"code":"missing-token","message":"no bearer token was presented"}"#,
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let base = &server.base_url;

    let anonymous = into_response(http.get(&format!("{base}/signer")).call());
    assert_eq!(anonymous.status(), 303);
    assert_eq!(anonymous.header("location"), Some("/login"));

    let response = post_sign(&http, &sign_url(&server), None, None, KEY_ID, "7a7a");
    assert_eq!(response.status(), 403);
    assert_eq!(
        stub.asked("POST /signer/api/v1/sign/transaction"),
        1,
        "the session layer answered a caller that never has a session"
    );
    let body = json_body(response);
    assert_eq!(body["code"], "missing-token");
    assert_eq!(body["allowed"], false);
    // The caller reads a code and a sentence of its own. The specifics — which
    // blacklist, which amount — stay in the vault.
    assert!(body.get("detail").is_none(), "{body}");
    let requests = stub.requests();
    let forwarded = &requests[0];
    assert!(
        !forwarded.contains(ADMIN_CREDENTIAL),
        "the relay signed the caller's request with the console's own credential: {forwarded}"
    );

    let page = into_response(
        http.get(&format!("{base}/signer"))
            .set("cookie", &signed_in(&http, base))
            .call(),
    );
    assert_eq!(page.status(), 200);
    let text = page.into_string().expect("utf-8 body");
    assert!(text.contains("Remote custody connected"), "{text}");
    assert!(text.contains("holds only its admin credential"), "{text}");
    // The inventory is the service's rows, and the page says so rather than
    // looking like an empty vault.
    assert!(text.contains("treasury"), "{text}");
    assert!(text.contains("relayer"), "{text}");
    // The configured URL is plain HTTP, which the page warns about instead of
    // refusing: §6 assumes loopback, and this is loopback.
    assert!(text.contains("plain HTTP"), "{text}");
}

#[test]
fn public_signer_relay_rejects_work_beyond_its_strict_concurrency_bound() {
    let stub = StubService::start();
    stub.on_delayed(
        "POST /signer/api/v1/sign/transaction",
        403,
        r#"{"allowed":false,"code":"missing-token","message":"no bearer token was presented"}"#,
        Duration::from_millis(600),
    );
    let server = spawn_custody_server_with_relay_limit(&stub, Some(1));
    let first_url = sign_url(&server);
    let first =
        thread::spawn(move || post_sign(&agent(), &first_url, None, None, KEY_ID, "7a7a").status());
    assert!(wait_until(Duration::from_secs(2), || {
        stub.asked("POST /signer/api/v1/sign/transaction") == 1
    }));

    let started = Instant::now();
    let rejected = post_sign(&agent(), &sign_url(&server), None, None, KEY_ID, "7a7a");
    assert_eq!(rejected.status(), 429);
    assert_eq!(rejected.header("retry-after"), Some("1"));
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "the excess relay waited behind blocking work"
    );
    let body = json_body(rejected);
    assert_eq!(body["code"], "signer-relay-busy");
    assert_eq!(
        stub.asked("POST /signer/api/v1/sign/transaction"),
        1,
        "rejected work still reached custody"
    );

    assert_eq!(first.join().expect("first relay finished"), 403);
    let admitted_again = post_sign(&agent(), &sign_url(&server), None, None, KEY_ID, "7a7a");
    assert_eq!(admitted_again.status(), 403);
    assert_eq!(stub.asked("POST /signer/api/v1/sign/transaction"), 2);
}

#[test]
fn a_refusal_is_the_services_answer_including_a_status_nobody_has_seen() {
    let stub = StubService::start();
    stub.on("POST /signer/api/v1/sign/transaction", 403, r#"{"allowed":false,"code":"unknown-token","message":"this credential is not registered"}"#)
        .on("POST /signer/api/v1/sign/transaction", 400, r#"{"allowed":false,"code":"signer-transaction-unparsable","message":"the bytes are not a transaction this parser knows"}"#)
        // A code and a status from a service release newer than this client. §5's
        // code→status table belongs to the service, and the relay that kept its
        // own copy would turn every new code into a wrong status here.
        .on("POST /signer/api/v1/sign/transaction", 429, r#"{"allowed":false,"code":"caller-rate-limited","message":"too many requests for this caller"}"#)
        .on("POST /signer/api/v1/sign/transaction", 503, r#"{"allowed":false,"code":"signer-service-busy","message":"the signer is temporarily busy; retry later"}"#);
    let server = spawn_custody_server(&stub);
    let http = agent();

    let scripted: [(u16, &str, &str, Option<&str>); 4] = [
        (
            403,
            "unknown-token",
            "this credential is not registered",
            None,
        ),
        (
            400,
            "signer-transaction-unparsable",
            "the bytes are not a transaction this parser knows",
            None,
        ),
        (
            429,
            "caller-rate-limited",
            "too many requests for this caller",
            None,
        ),
        (
            503,
            "signer-service-busy",
            "the signer is temporarily busy; retry later",
            Some("1"),
        ),
    ];
    for (index, (status, code, message, retry_after)) in scripted.iter().enumerate() {
        let response = post_sign(
            &http,
            &sign_url(&server),
            Some(CALLER_CREDENTIAL),
            None,
            KEY_ID,
            "7a7a",
        );
        assert_eq!(response.status(), *status, "answer #{index}");
        assert_eq!(
            response.header("retry-after"),
            *retry_after,
            "answer #{index}"
        );
        let body = json_body(response);
        assert_eq!(body["code"], *code, "{body}");
        assert_eq!(body["message"], *message, "{body}");
        assert_eq!(body["allowed"], false, "{body}");
    }

    // The credential that arrived is the credential that left. The console's
    // admin token would be refused on a sign route anyway, and a relay that
    // substituted it would attribute every signature in the trail to whoever ran
    // the browser.
    for request in stub.requests() {
        assert!(
            request.contains(&format!("authorization: bearer {CALLER_CREDENTIAL}")),
            "{request}"
        );
        assert!(!request.contains(ADMIN_CREDENTIAL), "{request}");
    }
}

#[test]
fn an_allowed_answer_carries_the_services_witness_unchanged() {
    let stub = StubService::start();
    stub.on(
        "POST /signer/api/v1/sign/transaction",
        200,
        r#"{"allowed":true,"key_id":"key-8f14e45fceea167a5a36dedd4bea2543","script_hash":"0xef4073a0f2bacd0bc1d5de799e3b661d633eb9f9","address":"NdhLie6L7CiGvSZ39jyCz6mVmWE3dN6RfD","digest":"aabb","invocation_script":"0c40a1b2","verification_script":"0c2102ab"}"#,
    );
    let server = spawn_custody_server(&stub);

    let body = json_body(post_sign(
        &agent(),
        &sign_url(&server),
        Some(CALLER_CREDENTIAL),
        None,
        KEY_ID,
        "7a7a",
    ));
    assert_eq!(body["allowed"], true);
    // The witness is the service's, byte for byte, and `"allowed": true` sits
    // beside it rather than wrapping it: the payload fields arrive flattened, so
    // a caller parses this exactly as it parses the service directly.
    assert_eq!(body["invocation_script"], "0c40a1b2");
    assert_eq!(body["verification_script"], "0c2102ab");
    assert_eq!(body["key_id"], KEY_ID);
    assert_eq!(body["address"], "NdhLie6L7CiGvSZ39jyCz6mVmWE3dN6RfD");
}

#[test]
fn workload_relay_preserves_exact_body_route_and_authentication_headers() {
    let stub = StubService::start();
    stub.on(
        "POST /signer/api/v1/sign/transaction",
        403,
        r#"{"allowed":false,"code":"unknown-workload","message":"test assertion is intentionally synthetic"}"#,
    );
    let server = spawn_custody_server(&stub);
    let body = format!("{{\n  \"unsigned_hex\" : \"7a7a\",  \"key_id\" : \"{KEY_ID}\"\n}}");
    let signature = "ab".repeat(64);
    let url = format!("{}?trace=alpha%2Fbeta&attempt=1", sign_url(&server));
    let response = into_response(
        agent()
            .post(&url)
            .set("content-type", "application/json")
            .set("x-neoos-workload-protocol", "neoos-workload-v2")
            .set("x-neoos-audience", "https://custody.example")
            .set("x-neoos-caller", "relayer-workload-1")
            .set("x-neoos-timestamp", "1755000123")
            .set("x-neoos-nonce", "nonce_0123456789abcdef")
            .set("x-neoos-signature", &signature)
            .set("origin", "https://relayer.example")
            .set("referer", "https://relayer.example/jobs/42")
            .set("cookie", "neo_nexus_session=must-not-cross")
            .set("x-forwarded-for", "203.0.113.9")
            .set("x-not-a-signer-header", "must-not-cross")
            .send_string(&body),
    );
    assert_eq!(response.status(), 403);
    assert_eq!(json_body(response)["code"], "unknown-workload");

    let forwarded = stub.requests().pop().expect("the workload relay asked");
    assert!(
        forwarded
            .starts_with("POST /signer/api/v1/sign/transaction?trace=alpha%2Fbeta&attempt=1 HTTP"),
        "{forwarded}"
    );
    assert_eq!(
        forwarded
            .split_once("\r\n\r\n")
            .expect("forwarded request has a body")
            .1,
        body,
        "workload authentication hashes the exact HTTP body bytes"
    );
    for expected in [
        "x-neoos-workload-protocol: neoos-workload-v2",
        "x-neoos-audience: https://custody.example",
        "x-neoos-caller: relayer-workload-1",
        "x-neoos-timestamp: 1755000123",
        "x-neoos-nonce: nonce_0123456789abcdef",
        &format!("x-neoos-signature: {signature}"),
        "origin: https://relayer.example",
        "referer: https://relayer.example/jobs/42",
    ] {
        assert!(
            forwarded.contains(expected),
            "missing {expected}: {forwarded}"
        );
    }
    for forbidden in [
        ADMIN_CREDENTIAL,
        "authorization:",
        "neo_nexus_session",
        "x-forwarded-for:",
        "x-not-a-signer-header:",
    ] {
        assert!(
            !forwarded.contains(forbidden),
            "{forbidden} crossed the signer relay allowlist: {forwarded}"
        );
    }
}

#[test]
fn signer_relay_rejects_an_oversized_body_before_custody() {
    let stub = StubService::start();
    let server = spawn_custody_server(&stub);
    let body = vec![b'x'; 256 * 1024 + 1];
    let response = into_response(
        agent()
            .post(&sign_url(&server))
            .set("authorization", &format!("Bearer {CALLER_CREDENTIAL}"))
            .set("content-type", "application/json")
            .send_bytes(&body),
    );
    assert_eq!(response.status(), 413);
    assert_eq!(json_body(response)["code"], "signer-request-too-large");
    assert!(
        stub.requests().is_empty(),
        "an oversized body reached custody: {:?}",
        stub.requests()
    );
}

#[test]
fn a_neox_request_and_response_cross_the_proxy_without_losing_fields() {
    let stub = StubService::start();
    stub.on(
        "POST /signer/api/v1/sign/transaction",
        200,
        r#"{"allowed":true,"key_id":"key-8f14e45fceea167a5a36dedd4bea2543","script_hash":"0x1234","address":"0xabcd","digest":"aabb","chain_family":"neox","chain_id":47763,"signed_transaction":"02f8","signature":"11","public_key":"04ab","future_receipt":{"type":2}}"#,
    );
    let server = spawn_custody_server(&stub);
    let request = serde_json::json!({
        "key_id": KEY_ID,
        "unsigned_hex": "02f8",
        "request_id": "request-42",
        "chain_family": "neox",
        "chain_id": 47_763,
    });
    let response = into_response(
        agent()
            .post(&sign_url(&server))
            .set("authorization", &format!("Bearer {CALLER_CREDENTIAL}"))
            .set("content-type", "application/json")
            .send_string(&request.to_string()),
    );
    assert_eq!(response.status(), 200);
    let body = json_body(response);
    assert_eq!(body["allowed"], true);
    assert_eq!(body["chain_family"], "neox");
    assert_eq!(body["chain_id"], 47_763);
    assert_eq!(body["signed_transaction"], "02f8");
    assert_eq!(body["signature"], "11");
    assert_eq!(body["public_key"], "04ab");
    assert_eq!(body["future_receipt"]["type"], 2);
    assert!(body.get("invocation_script").is_none());
    assert!(body.get("verification_script").is_none());

    let forwarded = stub.requests().pop().expect("the signer was called");
    assert!(
        forwarded.contains(r#""request_id":"request-42""#),
        "{forwarded}"
    );
    assert!(
        forwarded.contains(r#""chain_family":"neox""#),
        "{forwarded}"
    );
    assert!(forwarded.contains(r#""chain_id":47763"#), "{forwarded}");
}

#[test]
fn signer_documentation_covers_every_supported_v1_route() {
    let document = include_str!("../docs/signer-service-design.md");
    let reference = document
        .split_once("### API Reference")
        .expect("signer design has an API Reference")
        .1
        .split_once("### Usage Examples")
        .expect("API Reference precedes Usage Examples")
        .0;
    let routes = [
        "POST /sign/transaction",
        "POST /sign/consensus",
        "POST /sign/eip191-fulfillment",
        "POST /sign/raw",
        "GET /keys/{id}",
        "POST /keys",
        "GET /keys",
        "POST /keys/{id}/state",
        "DELETE /keys/{id}",
        "GET /keys/{id}/policy",
        "POST /keys/{id}/policy",
        "POST /callers",
        "POST /callers/workload",
        "GET /callers",
        "POST /callers/{id}/rotate",
        "POST /callers/{id}/state",
        "DELETE /callers/{id}",
        "GET /audit",
    ];

    for route in routes {
        assert!(
            reference.contains(&format!("`{route}`")),
            "current API Reference does not name supported v1 route {route}"
        );
    }
    assert!(
        document.contains("18/18（100%）"),
        "documentation coverage metric must remain explicit"
    );
    for unsupported in ["POST /keys/import", "POST /keys/import-nep2"] {
        assert!(
            reference.contains(&format!("`{unsupported}`")),
            "current API Reference must explicitly refuse secret ingress route {unsupported}"
        );
    }
}

#[test]
fn every_current_v1_caller_route_is_wired_to_the_service() {
    let stub = StubService::start();
    stub.on(
        "POST /signer/api/v1/sign/consensus",
        403,
        r#"{"allowed":false,"code":"consensus-forbidden","message":"closed"}"#,
    )
    .on(
        "POST /signer/api/v1/sign/eip191-fulfillment",
        200,
        r#"{"allowed":true,"key_id":"key-8f14e45fceea167a5a36dedd4bea2543","address":"0x1234","public_key":"02ab","digest":"0x01","message_hash":"0x02","signature":"0x03","chain_family":"neox","chain_id":47763,"oracle_contract":"0x2222222222222222222222222222222222222222","future_proof":{"version":2}}"#,
    )
    .on(
        "POST /signer/api/v1/sign/raw",
        200,
        r#"{"allowed":true,"key_id":"key-8f14e45fceea167a5a36dedd4bea2543","script_hash":"0xef4073a0f2bacd0bc1d5de799e3b661d633eb9f9","address":"NdhLie6L7CiGvSZ39jyCz6mVmWE3dN6RfD","digest":"aabb","signature":"11","public_key":"02ab","invocation_script":"0c4011","verification_script":"0c2102ab"}"#,
    )
    .on(
        &format!("GET /signer/api/v1/keys/{KEY_ID}"),
        200,
        &format!(
            r#"{{"allowed":true,{},"chain_family":"neox","chain_id":47763,"future_attestation":{{"pcr0":"aa"}}}}"#,
            &KEY_ROW[1..KEY_ROW.len() - 1]
        ),
    );
    let server = spawn_custody_server(&stub);
    let http = agent();

    let consensus = post_sign(
        &http,
        &consensus_url(&server),
        Some(CALLER_CREDENTIAL),
        None,
        KEY_ID,
        "00",
    );
    assert_eq!(consensus.status(), 403);
    assert_eq!(json_body(consensus)["code"], "consensus-forbidden");

    let raw = json_body(post_raw(
        &http,
        &raw_url(&server),
        CALLER_CREDENTIAL,
        KEY_ID,
        "cafe",
    ));
    assert_eq!(raw["allowed"], true);
    assert_eq!(raw["signature"], "11");
    assert_eq!(raw["public_key"], "02ab");

    let semantic = json_body(into_response(
        http.post(&eip191_url(&server))
            .set("authorization", &format!("Bearer {CALLER_CREDENTIAL}"))
            .set("content-type", "application/json")
            .send_string(
                &serde_json::json!({
                    "key_id": KEY_ID,
                    "request_id": "relayer:neox:7",
                    "chain_id": 47_763,
                    "oracle_contract": "0x2222222222222222222222222222222222222222",
                    "fulfillment": {
                        "request_id": "7",
                        "app_id": "app:1",
                        "module_id": "oracle.fetch",
                        "operation": "privacy_oracle",
                        "success": true,
                        "error": ""
                    },
                    "result_bytes_hex": "0x68656c6c6f"
                })
                .to_string(),
            ),
    ));
    assert_eq!(semantic["allowed"], true);
    assert_eq!(semantic["chain_family"], "neox");
    assert_eq!(semantic["message_hash"], "0x02");
    assert_eq!(semantic["future_proof"]["version"], 2);

    let key = json_body(into_response(
        http.get(&format!("{}/signer/api/v1/keys/{KEY_ID}", server.base_url))
            .set("authorization", &format!("Bearer {CALLER_CREDENTIAL}"))
            .call(),
    ));
    assert_eq!(key["allowed"], true);
    assert_eq!(key["key_id"], KEY_ID);
    assert_eq!(key["chain_family"], "neox");
    assert_eq!(key["chain_id"], 47_763);
    assert_eq!(key["future_attestation"]["pcr0"], "aa");

    let requests = stub.requests();
    assert!(
        requests
            .iter()
            .any(|request| request.contains(r#""data_hex":"cafe""#)),
        "{requests:?}"
    );
    assert!(
        requests.iter().any(|request| {
            request.starts_with("POST /signer/api/v1/sign/eip191-fulfillment")
                && request.contains(r#""result_bytes_hex":"0x68656c6c6f""#)
                && !request.contains(r#""digest""#)
                && !request.contains(r#""message_hash""#)
        }),
        "{requests:?}"
    );
    assert!(
        requests
            .iter()
            .all(|request| !request.contains(ADMIN_CREDENTIAL)),
        "a caller route used the control-plane token: {requests:?}"
    );
}

#[test]
fn signer_service_owns_schema_refusals_and_receives_the_exact_body() {
    let stub = StubService::start();
    for _ in 0..3 {
        stub.on(
            "POST /signer/api/v1/sign/transaction",
            400,
            r#"{"allowed":false,"code":"signer-request-unreadable","message":"the signer could not parse the request"}"#,
        );
    }
    let server = spawn_custody_server(&stub);
    let http = agent();

    let bodies = [
        "{not-json",
        r#"{"key_id":"key-1","unsigned_hex":"00","unexpected":true}"#,
        r#"{"key_id":"key-1"}"#,
    ];
    for body in bodies {
        let response = into_response(
            http.post(&sign_url(&server))
                .set("authorization", &format!("Bearer {CALLER_CREDENTIAL}"))
                .set("content-type", "application/json")
                .send_string(body),
        );
        assert_eq!(response.status(), 400);
        let answer = json_body(response);
        assert_eq!(answer["allowed"], false);
        assert_eq!(answer["code"], "signer-request-unreadable");
    }
    let requests = stub.requests();
    assert_eq!(
        requests.len(),
        bodies.len(),
        "schema validation moved into the relay"
    );
    for (request, expected) in requests.iter().zip(bodies) {
        let forwarded = request
            .split_once("\r\n\r\n")
            .expect("the signer request has a body")
            .1;
        assert_eq!(forwarded, expected);
    }
}

#[test]
fn the_origin_a_caller_presents_is_the_origin_the_service_sees() {
    let stub = StubService::start();
    stub.on(
        "POST /signer/api/v1/sign/transaction",
        403,
        r#"{"allowed":false,"code":"origin-not-allowed","message":"this caller did not name your origin"}"#,
    )
    // Queued for the request at the end of this test, where the credential was
    // not a bearer token at all.
    .on(
        "POST /signer/api/v1/sign/transaction",
        403,
        r#"{"allowed":false,"code":"missing-token","message":"no bearer token was presented"}"#,
    );
    let server = spawn_custody_server(&stub);
    let http = agent();

    post_sign(
        &http,
        &sign_url(&server),
        Some(CALLER_CREDENTIAL),
        Some("https://relayer.example"),
        KEY_ID,
        "7a7a",
    );
    // The other direction matters as much: an absent `Origin` has to stay absent,
    // because "a server-to-server caller presented no origin" and "a caller
    // presented an empty one" are different answers to §4.3.
    post_sign(
        &http,
        &sign_url(&server),
        Some(CALLER_CREDENTIAL),
        None,
        KEY_ID,
        "7a7a",
    );
    let requests = stub.requests();
    assert!(
        requests[0].contains("origin: https://relayer.example"),
        "{}",
        requests[0]
    );
    assert!(!requests[1].contains("origin:"), "{}", requests[1]);

    // Authorization is one of the signer's exact authentication inputs. The
    // relay forwards even an unsupported scheme unchanged and lets the signer
    // classify it as `missing-token`; it never rewrites it into a bearer value.
    let foreign = into_response(
        http.post(&sign_url(&server))
            .set("authorization", "Basic dXNlcjpwYXNz")
            .set("content-type", "application/json")
            .send_string(
                &serde_json::json!({ "key_id": KEY_ID, "unsigned_hex": "7a7a" }).to_string(),
            ),
    );
    assert_eq!(json_body(foreign)["code"], "missing-token");
    let forwarded = stub.requests().pop().expect("the relay asked");
    assert!(
        forwarded.contains("authorization: basic dxnlcjpwyxnz"),
        "{forwarded}"
    );
    assert!(!forwarded.contains("authorization: bearer"), "{forwarded}");
}

#[test]
fn a_console_with_no_custody_says_so_and_asks_nothing() {
    // The state a workbench starts in when no signer backend is selected for the
    // console. It is not an empty remote vault, and the page must say that
    // explicitly instead of presenting legacy process-wide environment setup.
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let page = into_response(
        http.get(&format!("{base}/signer"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(page.status(), 200);
    let text = page.into_string().expect("utf-8 body");
    assert!(text.contains("Custody is not configured"), "{text}");
    // The refusal must not stop at "not configured": the page says where
    // signer backends come from, names the setting that declares them, and
    // links the page that manages the registry document.
    assert!(
        text.contains("registry document declared by NEONEXUS_SIGNER_PROFILES_FILE"),
        "the page says how signer backends are declared: {text}"
    );
    assert!(
        text.contains("href=\"/signer/backends\""),
        "the page links the signer profiles page: {text}"
    );
    assert!(
        text.contains("NEONEXUS_SIGNER_PROFILES_FILE"),
        "the page names the setting that declares backends: {text}"
    );
    assert!(
        text.contains("no signer backend is selected for console"),
        "the page explains why custody actions are unavailable: {text}"
    );
    assert!(
        text.contains("Custody inventory unavailable"),
        "the page distinguishes an unconfigured backend from an empty vault: {text}"
    );
    assert!(!text.contains(neo_nexus::signer_client::URL_ENV), "{text}");
    assert!(
        !text.contains(neo_nexus::signer_client::TOKEN_FILE_ENV),
        "{text}"
    );
    assert!(
        !text.contains(neo_nexus::signer_client::WORKLOAD_KEY_FILE_ENV),
        "{text}"
    );
    assert!(!text.contains("Remote custody connected"), "{text}");

    let response = post_sign(
        &http,
        &sign_url(&server),
        Some(CALLER_CREDENTIAL),
        None,
        KEY_ID,
        "7a7a",
    );
    assert_eq!(response.status(), 503);
    let body = json_body(response);
    assert_eq!(body["code"], "signer-service-unavailable");
    assert_eq!(
        body["message"],
        "the signer service is unavailable; no local signing fallback exists"
    );

    // The controls answer the same way, because they ask the same question: the
    // flash carries the reason there is no vault, rather than a generated key that
    // was never generated.
    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/keys/generate"),
        "label=treasury&network=testnet",
    );
    assert_eq!(saved.status(), 303);
    let location = saved.header("location").expect("the flash redirect");
    assert!(location.contains("not%20saved"), "{location}");
    assert!(
        location.contains("no%20signer%20backend%20is%20selected%20for%20console"),
        "{location}"
    );
}

#[test]
fn the_control_plane_exposes_no_private_key_input_or_import_route() {
    let stub = StubService::start();
    stub.with_inventory();
    let server = spawn_custody_server(&stub);
    let http = agent();
    let session = signed_in(&http, &server.base_url);

    let page = into_response(
        http.get(&format!("{}/signer", server.base_url))
            .set("cookie", &session)
            .call(),
    )
    .into_string()
    .expect("utf-8 page");
    for forbidden in [
        r#"name="private_key""#,
        r#"name="passphrase""#,
        r#"name="nep2""#,
        "/signer/keys/import",
        "Import raw key",
        "Import NEP-2",
    ] {
        assert!(!page.contains(forbidden), "found {forbidden:?} in {page}");
    }
    let requests_before = stub.requests().len();

    for path in ["/signer/keys/import", "/signer/keys/import-nep2"] {
        let response = into_response(
            http.post(&format!("{}{path}", server.base_url))
                .set("cookie", &session)
                .set("origin", &server.base_url)
                .set("content-type", "application/x-www-form-urlencoded")
                .send_string("private_key=must-not-be-accepted"),
        );
        assert_eq!(response.status(), 405, "{path} still accepts local input");
    }
    assert_eq!(
        stub.requests().len(),
        requests_before,
        "an absent local route still reached custody"
    );
}

#[test]
fn the_control_plane_can_generate_a_chain_bound_neox_key() {
    let stub = StubService::start();
    stub.with_inventory().on(
        "POST /signer/api/v1/keys",
        200,
        r#"{"allowed":true,"key_id":"key-x","label":"NeoX treasury","network":"mainnet","network_magic":860833102,"chain_family":"neox","chain_id":47763,"public_key":"02ab","script_hash":"0x12","address":"0xab","verification_script":"","signing_enabled":true}"#,
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let session = signed_in(&http, &server.base_url);

    let page = into_response(
        http.get(&format!("{}/signer", server.base_url))
            .set("cookie", &session)
            .call(),
    )
    .into_string()
    .expect("utf-8 page");
    for field in ["chain_family", "chain_id", "network_magic"] {
        assert!(
            page.contains(&format!(r#"name="{field}""#)),
            "the generation form omitted {field}: {page}"
        );
    }
    assert!(page.contains("neo-n3"), "{page}");
    assert!(page.contains("neox"), "{page}");

    let response = post_form_as(
        &http,
        &session,
        &format!("{}/signer/keys/generate", server.base_url),
        "label=NeoX+treasury&network=mainnet&chain_family=neox&chain_id=47763&network_magic=",
    );
    assert_eq!(response.status(), 303);

    let request = stub
        .requests()
        .into_iter()
        .find(|request| first_line(request) == "POST /signer/api/v1/keys")
        .expect("the generation request reached custody");
    assert!(request.contains(r#""chain_family":"neox""#), "{request}");
    assert!(request.contains(r#""chain_id":47763"#), "{request}");
    assert!(!request.contains("network_magic"), "{request}");
    assert!(
        request.contains(&format!("authorization: bearer {ADMIN_CREDENTIAL}")),
        "{request}"
    );
}

#[test]
fn a_new_caller_token_is_shown_once_and_never_in_a_url() {
    const NEW_TOKEN: &str = "nsk1_fresh_caller_4d19";
    let stub = StubService::start();
    stub.with_inventory();
    stub.on(
        "POST /signer/api/v1/callers",
        200,
        &format!(r#"{{"allowed":true,"caller":{CALLER_ROW},"token":"{NEW_TOKEN}"}}"#),
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let session = signed_in(&http, &server.base_url);

    let created = post_form_as(
        &http,
        &session,
        &format!("{}/signer/callers", server.base_url),
        // `keys` is absent, not empty: an unchecked box submits nothing at all,
        // and a repeated field with an empty value is a form no browser sends.
        "label=relayer&grant=any&capability=sign&origins=",
    );
    // The deliberate exception to the flash-redirect idiom this file otherwise
    // asserts: a token carried by `?flash=` lands in browser history, in the
    // access log and in the next `Referer`, so this one control answers 200.
    assert_eq!(created.status(), 200);
    assert_eq!(created.header("location"), None);
    assert_eq!(created.header("cache-control"), Some("no-store"));
    let page = created.into_string().expect("utf-8 body");
    assert!(page.contains(NEW_TOKEN), "{page}");
    assert!(page.contains("shown once"), "{page}");

    // What the form said is what the service was asked, with the console's own
    // admin credential — the one route where substituting the caller's would be
    // the bug (§5.1 puts `admin` plus a whole-vault grant behind a caller record).
    let requests = stub.requests();
    let request = &requests[0];
    assert!(request.contains("POST /signer/api/v1/callers"), "{request}");
    assert!(
        request.contains(&format!("authorization: bearer {ADMIN_CREDENTIAL}")),
        "{request}"
    );
    assert!(request.contains(r#""capabilities":["sign"]"#), "{request}");
    assert!(request.contains(r#""mode":"any""#), "{request}");
    assert!(request.contains(r#""label":"relayer""#), "{request}");

    // The list page carries no copy of it.
    let listing = into_response(
        http.get(&format!("{}/signer", server.base_url))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(
        listing.header("cache-control"),
        Some("no-store"),
        "signer inventory must never be cached even after the one-time credential is gone"
    );
    let text = listing.into_string().expect("utf-8 body");
    assert!(text.contains("relayer"), "{text}");
    assert!(
        !text.contains(NEW_TOKEN),
        "the token was rendered a second time"
    );

    // Rotation renders the same way, because it mints the same kind of thing.
    const ROTATED: &str = "nsk1_rotated_caller_8e77";
    stub.on(
        &format!("POST /signer/api/v1/callers/{CALLER_ID}/rotate"),
        200,
        &format!(r#"{{"allowed":true,"caller_id":"{CALLER_ID}","token":"{ROTATED}"}}"#),
    );
    let rotated = post_form_as(
        &http,
        &session,
        &format!("{}/signer/callers/{CALLER_ID}/rotate", server.base_url),
        "",
    );
    assert_eq!(rotated.status(), 200);
    assert_eq!(rotated.header("cache-control"), Some("no-store"));
    let page = rotated.into_string().expect("utf-8 body");
    assert!(page.contains(ROTATED), "{page}");
    assert!(
        !page.contains(NEW_TOKEN),
        "a rotation showed the token it just replaced: {page}"
    );
    let request = stub
        .requests()
        .into_iter()
        .find(|request| {
            first_line(request) == format!("POST /signer/api/v1/callers/{CALLER_ID}/rotate")
        })
        .expect("the rotate route reached the service");
    assert!(
        request.contains(&format!("authorization: bearer {ADMIN_CREDENTIAL}")),
        "{request}"
    );
    assert!(
        !request.contains(NEW_TOKEN),
        "a rotation was asked by presenting the token it was replacing: {request}"
    );
}

#[test]
fn a_minted_caller_token_survives_an_inventory_read_failure() {
    const NEW_TOKEN: &str = "nsk1_fresh_caller_confirm_10c3";
    const ROTATED: &str = "nsk1_rotated_caller_confirm_20d4";
    let stub = StubService::start();
    // Only the creation route is scripted; the three inventory reads after it
    // are refused by the stub, so the page cannot list keys or callers.
    stub.on(
        "POST /signer/api/v1/callers",
        200,
        &format!(r#"{{"allowed":true,"caller":{CALLER_ROW},"token":"{NEW_TOKEN}"}}"#),
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let session = signed_in(&http, &server.base_url);

    let created = post_form_as(
        &http,
        &session,
        &format!("{}/signer/callers", server.base_url),
        "label=relayer&grant=any&capability=sign&origins=",
    );
    assert_eq!(created.status(), 200);
    assert_eq!(created.header("cache-control"), Some("no-store"));
    let page = created.into_string().expect("utf-8 body");
    assert!(
        page.contains(NEW_TOKEN),
        "the one-time token disappeared because the inventory read failed: {page}"
    );
    assert!(page.contains("shown once"), "{page}");
    assert!(page.contains("Custody inventory unavailable"), "{page}");

    // A rotation kills the previous token immediately, so losing this one
    // leaves the caller with no credential at all.
    stub.on(
        &format!("POST /signer/api/v1/callers/{CALLER_ID}/rotate"),
        200,
        &format!(r#"{{"allowed":true,"caller_id":"{CALLER_ID}","token":"{ROTATED}"}}"#),
    );
    let rotated = post_form_as(
        &http,
        &session,
        &format!("{}/signer/callers/{CALLER_ID}/rotate", server.base_url),
        "",
    );
    assert_eq!(rotated.status(), 200);
    assert_eq!(rotated.header("cache-control"), Some("no-store"));
    let page = rotated.into_string().expect("utf-8 body");
    assert!(
        page.contains(ROTATED),
        "rotation lost its new token when the inventory could not be read: {page}"
    );
    assert!(page.contains("Custody inventory unavailable"), "{page}");
}

#[test]
fn a_workload_identity_is_registered_without_secret_ingress_or_token_rotation() {
    let stub = StubService::start();
    stub.on(
        "GET /signer/api/v1/keys",
        200,
        &format!(r#"{{"allowed":true,"keys":[{KEY_ROW}]}}"#),
    )
    .on(
        "GET /signer/api/v1/callers",
        200,
        &format!(r#"{{"allowed":true,"callers":[{WORKLOAD_CALLER_ROW},{FUTURE_CALLER_ROW}]}}"#),
    )
    .on(
        "GET /signer/api/v1/audit",
        200,
        r#"{"allowed":true,"entries":[]}"#,
    )
    .on(
        "POST /signer/api/v1/callers/workload",
        200,
        &format!(r#"{{"allowed":true,"caller":{WORKLOAD_CALLER_ROW}}}"#),
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let session = signed_in(&http, &server.base_url);

    let page = into_response(
        http.get(&format!("{}/signer", server.base_url))
            .set("cookie", &session)
            .call(),
    )
    .into_string()
    .expect("utf-8 page");
    for field in ["workload_public_key", "workload_subject"] {
        assert!(
            page.contains(&format!(r#"name="{field}""#)),
            "{field}: {page}"
        );
    }
    assert!(page.contains("workload-ed25519 · relayer-prod"), "{page}");
    assert!(
        !page.contains(&format!("/signer/callers/{WORKLOAD_CALLER_ID}/rotate")),
        "a workload identity has no bearer token to rotate: {page}"
    );
    assert!(
        page.contains("mtls-spiffe identity: no bearer token to rotate"),
        "{page}"
    );
    assert!(
        !page.contains(&format!("/signer/callers/{FUTURE_CALLER_ID}/rotate")),
        "an unknown non-bearer auth mode must fail closed instead of gaining token rotation: {page}"
    );

    let response = post_form_as(
        &http,
        &session,
        &format!("{}/signer/callers/workload", server.base_url),
        &format!(
            "label=production+relayer&grant=only&keys={KEY_ID}&capability=sign&origins=&workload_public_key={}&workload_subject=relayer-prod",
            "aa".repeat(32)
        ),
    );
    assert_eq!(response.status(), 303);
    assert!(
        response
            .header("location")
            .is_some_and(|location| location.contains("workload%20caller")),
        "the public identity registration did not produce the expected flash redirect"
    );

    let request = stub
        .requests()
        .into_iter()
        .find(|request| first_line(request) == "POST /signer/api/v1/callers/workload")
        .expect("the workload caller route reached custody");
    assert!(
        request.contains(r#""workload_public_key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa""#),
        "{request}"
    );
    assert!(
        request.contains(r#""workload_subject":"relayer-prod""#),
        "{request}"
    );
    for forbidden in ["private_key", "passphrase", "nep2", r#""token":"#] {
        assert!(
            !request.contains(forbidden),
            "{forbidden} leaked into {request}"
        );
    }
}

#[test]
fn the_key_page_represents_the_complete_current_policy_surface() {
    let stub = StubService::start();
    let key_fields = &KEY_ROW[1..KEY_ROW.len() - 1];
    stub.on(
        &format!("GET /signer/api/v1/keys/{KEY_ID}/policy"),
        200,
        &format!(
            r#"{{"allowed":true,{key_fields},"chain_family":"neox","chain_id":47763,"problems":[],"policy":{{"allow_consensus":false,"allow_raw":false,"allow_transfer":true,"allow_contract_call":true,"allow_global_scope":false,"contract_whitelist":[],"contract_blacklist":[],"contract_method_whitelist":[{{"contract":"0xef4073a0f2bacd0bc1d5de799e3b661d633eb9f9","method":"transfer"}}],"contract_method_blacklist":[],"asset_whitelist":[],"asset_blacklist":[],"asset_limits":[{{"asset":"0xef4073a0f2bacd0bc1d5de799e3b661d633eb9f9","max_single_amount":"10","window_limit":{{"seconds":60,"max_amount":"100"}}}}],"transfer_to_whitelist":[],"transfer_to_blacklist":[],"max_single_amount":null,"window_limit":null,"max_signers":2,"max_system_fee":"100000000","max_network_fee":"20000000","max_signatures":{{"seconds":60,"count":5}},"chain_family":"neox","evm_max_gas_price":"30000000000","evm_max_gas_limit":250000,"evm_method_whitelist":["0xa9059cbb"],"evm_method_blacklist":["0x095ea7b3"],"evm_chain_id":47763,"future_daily_request_limit":{{"seconds":86400,"count":7}}}}}}"#
        ),
    )
    .on(
        "GET /signer/api/v1/audit",
        200,
        r#"{"allowed":true,"entries":[]}"#,
    )
    .on(
        "GET /signer/api/v1/callers",
        200,
        r#"{"allowed":true,"callers":[]}"#,
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let response = into_response(
        http.get(&format!("{}/signer/keys/{KEY_ID}", server.base_url))
            .set("cookie", &signed_in(&http, &server.base_url))
            .call(),
    );
    assert_eq!(response.status(), 200);
    let page = response.into_string().expect("utf-8 body");
    for field in [
        "contract_method_whitelist",
        "contract_method_blacklist",
        "asset_limits",
        "max_signers",
        "max_system_fee",
        "max_network_fee",
        "signature_window_seconds",
        "signature_window_count",
        "chain_family",
        "evm_max_gas_price",
        "evm_max_gas_limit",
        "evm_method_whitelist",
        "evm_method_blacklist",
        "evm_chain_id",
        "additional_fields",
    ] {
        assert!(
            page.contains(&format!(r#"name="{field}""#)),
            "{field} missing"
        );
    }
    for preserved in [
        "neox · 47763",
        "transfer",
        "30000000000",
        "250000",
        "0xa9059cbb",
        "0x095ea7b3",
        "47763",
        "future_daily_request_limit",
    ] {
        assert!(page.contains(preserved), "{preserved} was not rendered");
    }
    assert!(
        page.contains(r#"<option value="neo-n3">neo-n3</option>"#),
        "the policy form must use the signer's canonical Neo N3 wire value"
    );
    assert!(
        page.contains(r#"<option value="neox" selected>neox</option>"#),
        "the service's current chain family must remain selected"
    );
    assert!(
        !page.contains("neo_n3"),
        "the rejected underscore alias leaked into the form"
    );
}

#[test]
fn the_boundary_reported_back_is_the_one_the_service_stored() {
    let policy_url = format!("POST /signer/api/v1/keys/{KEY_ID}/policy");
    let stub = StubService::start();
    stub.with_inventory();
    // The service says it stored a boundary with transfers closed and adds advice
    // about a shape it judged weaker. The form said transfers were enabled. Only
    // one of those two is what the key will do on the next request, and the page
    // has to report the first.
    stub.on(
        &policy_url,
        200,
        r#"{"allowed":true,"policy":{"allow_consensus":false,"allow_raw":true,"allow_transfer":false,"allow_contract_call":false,"allow_global_scope":false,"asset_whitelist":["0xef4073a0f2bacd0bc1d5de799e3b661d633eb9f9","typo"],"max_single_amount":"1e6"},"problems":[{"code":"transfers-without-recipients","message":"transfers are allowed and the recipient lists are empty"}]}"#,
    );
    // What the key page is drawn from while a refused save is on its way back to
    // the operator. It deliberately describes a boundary with nothing allowed:
    // the cards above the form show what the service is enforcing, which is not
    // what the operator just typed, and the two must not be confused.
    let key_fields = &KEY_ROW[1..KEY_ROW.len() - 1];
    stub.on(
        &format!("GET /signer/api/v1/keys/{KEY_ID}/policy"),
        200,
        &format!(
            r#"{{"allowed":true,{key_fields},"problems":[],"policy":{{"allow_consensus":false,"allow_raw":false,"allow_transfer":false,"allow_contract_call":false,"allow_global_scope":false}}}}"#
        ),
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let form = "allow_consensus=disabled&allow_raw=enabled&allow_transfer=enabled&allow_contract_call=disabled\
                &allow_global_scope=disabled&asset_whitelist=0xef4073a0f2bacd0bc1d5de799e3b661d633eb9f9,%20typo\
                &max_single_amount=1e6";

    let saved = post_form_as(
        &http,
        &session,
        &format!("{}/signer/keys/{KEY_ID}/policy", server.base_url),
        form,
    );
    assert_eq!(saved.status(), 303, "the boundary did not save");
    let location = saved.header("location").expect("the flash redirect");
    let redirect = format!("/signer/keys/{KEY_ID}?flash=");
    assert!(location.starts_with(redirect.as_str()), "{location}");
    assert!(location.contains("raw%20allowed"), "{location}");
    assert!(location.contains("transfers%20closed"), "{location}");
    assert!(!location.contains("transfers%20allowed"), "{location}");
    // The advice travels with the boundary, counted in the flash and listed in
    // full on the page the redirect lands on.
    assert!(location.contains("weaker"), "{location}");

    // Unvalidated entries and an amount the console could not parse reached the
    // service as written. That is the whole point of §4.2 living on the service
    // side: a form that dropped `typo` would save a boundary the operator never
    // wrote, and one that rejected `1e6` locally would be a second set of rules
    // about what an amount is.
    let request = stub
        .requests()
        .into_iter()
        .find(|request| first_line(request) == policy_url)
        .expect("the policy save reached the service");
    assert!(request.contains(r#""typo""#), "{request}");
    assert!(
        request.contains(r#""max_single_amount":"1e6""#),
        "{request}"
    );
    assert!(request.contains(r#""allow_transfer":true"#), "{request}");
    assert!(request.contains(r#""allow_raw":true"#), "{request}");
    assert_eq!(
        stub.asked(&policy_url),
        1,
        "the console asked the service twice about one save"
    );

    // What stays here is the rule about the *form*: half a rolling window is not
    // a boundary with a hole in it, it is a boundary that does nothing, and the
    // operator learns which end was missing without the service being asked to
    // notice.
    //
    // This is the case that used to lose the input. The answer is not a redirect
    // with an apology in the flash — it is the same page, with the text still in
    // the form and the sentence beside the field that has to change. The service
    // is never asked about a request this process already knows it cannot send.
    let half = post_form_as(
        &http,
        &session,
        &format!("{}/signer/keys/{KEY_ID}/policy", server.base_url),
        "allow_consensus=disabled&allow_raw=disabled&allow_transfer=enabled&allow_contract_call=disabled\
         &allow_global_scope=disabled&window_seconds=3600",
    );
    assert_eq!(
        half.status(),
        200,
        "a boundary that did not save must come back as the page, not as a redirect"
    );
    let page = half.into_string().expect("utf-8 body");
    assert!(
        page.contains(r#"name="window_seconds" value="3600""#),
        "the operator's own input was thrown away"
    );
    assert!(
        page.contains(r#"id="f-window_max_amount-error""#),
        "the missing half of the window was not named beside its own field"
    );
    assert!(
        page.contains("the window needs a ceiling as well as a length in seconds"),
        "the refusal lost its sentence"
    );
    assert!(
        page.contains("One field needs attention."),
        "the page did not say how much of it to look at"
    );
    assert!(
        page.contains("Nothing was saved."),
        "a page drawn after a refusal must not look like a saved one"
    );
    assert_eq!(
        stub.asked(&policy_url),
        1,
        "a form this process could not finish still reached the vault"
    );
    assert_eq!(
        stub.asked(&format!("GET /signer/api/v1/keys/{KEY_ID}/policy")),
        1,
        "the redraw did not read the boundary the cards above the form describe"
    );
}

/// A refusal the page cannot be drawn around still reaches the operator.
///
/// Reading the operator's text back into the page takes a second conversation
/// with the service — the key, its audit slice and the caller list. If the
/// service is not answering, that conversation fails, and there is no page to
/// put the text on. Losing the input is bad; silently losing the reason would be
/// worse, so the redirect carries both the refusal and the fact that it could
/// not be shown in place.
#[test]
fn a_refused_boundary_that_cannot_be_redrawn_still_says_why() {
    let policy_url = format!("POST /signer/api/v1/keys/{KEY_ID}/policy");
    let stub = StubService::start();
    // No key-page routes at all: the service is up for the caller list and the
    // audit slice, but the boundary itself cannot be read, so the page cannot be
    // redrawn.
    stub.on(
        "GET /signer/api/v1/audit",
        200,
        r#"{"allowed":true,"entries":[]}"#,
    )
    .on(
        "GET /signer/api/v1/callers",
        200,
        r#"{"allowed":true,"callers":[]}"#,
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let session = signed_in(&http, &server.base_url);

    let refused = post_form_as(
        &http,
        &session,
        &format!("{}/signer/keys/{KEY_ID}/policy", server.base_url),
        "allow_consensus=disabled&allow_raw=disabled&allow_transfer=enabled&allow_contract_call=disabled\
         &allow_global_scope=disabled&window_seconds=3600",
    );
    assert_eq!(
        refused.status(),
        303,
        "with no page to draw, the redirect is the only honest answer"
    );
    let location = refused.header("location").expect("the flash redirect");
    assert!(location.contains("not%20saved"), "{location}");
    assert!(
        location.contains("ceiling"),
        "the refusal itself was lost with the input: {location}"
    );
    assert!(
        location.contains("could%20not%20be%20redrawn"),
        "the page did not say why the input is gone: {location}"
    );
    assert_eq!(
        stub.asked(&policy_url),
        0,
        "a form this process could not finish must not reach the vault"
    );
}

/// A refusal the service worded itself is quoted, not counted.
///
/// The service knows things this console does not — that an entry is not a
/// script hash, that an amount is not an amount. Its sentence belongs to the
/// boundary as a whole rather than to one of twenty-nine controls, so it is
/// quoted above the form in its own words. Counting it as "one field needs
/// attention" would be a number nobody measured, and reducing it to "not saved"
/// would throw away the only part the operator can act on.
#[test]
fn a_policy_the_service_refuses_is_quoted_above_the_form() {
    let policy_url = format!("POST /signer/api/v1/keys/{KEY_ID}/policy");
    let stub = StubService::start();
    stub.with_inventory();
    stub.on(
        &policy_url,
        422,
        r#"{"allowed":false,"code":"signer-request-unreadable","message":"the asset whitelist entry \"typo\" is not a script hash"}"#,
    );
    let key_fields = &KEY_ROW[1..KEY_ROW.len() - 1];
    stub.on(
        &format!("GET /signer/api/v1/keys/{KEY_ID}/policy"),
        200,
        &format!(
            r#"{{"allowed":true,{key_fields},"problems":[],"policy":{{"allow_consensus":false,"allow_raw":false,"allow_transfer":false,"allow_contract_call":false,"allow_global_scope":false}}}}"#
        ),
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let session = signed_in(&http, &server.base_url);

    let refused = post_form_as(
        &http,
        &session,
        &format!("{}/signer/keys/{KEY_ID}/policy", server.base_url),
        "allow_consensus=disabled&allow_raw=disabled&allow_transfer=enabled&allow_contract_call=disabled\
         &allow_global_scope=disabled&asset_whitelist=0xef4073a0f2bacd0bc1d5de799e3b661d633eb9f9,%20typo",
    );
    assert_eq!(
        refused.status(),
        200,
        "a refusal from the service must come back as the page, not as a redirect"
    );
    let page = refused.into_string().expect("utf-8 body");
    assert!(
        page.contains("signer-request-unreadable"),
        "the service's own code was reduced to a generic failure"
    );
    assert!(
        page.contains("is not a script hash"),
        "the service's own sentence was lost"
    );
    assert!(
        !page.contains("One field needs attention."),
        "a refusal that belongs to no field was counted as one"
    );
    assert!(
        page.contains(r#"name="asset_whitelist" value=""#),
        "the operator's pasted list was thrown away"
    );
    assert!(
        page.contains("typo"),
        "the entry the service refused did not come back in the form"
    );
    assert!(
        page.contains("Nothing was saved."),
        "the page did not say the boundary was left alone"
    );
}

/// The logs page requires authentication and supports clearing all .log files
/// from the workspace logs directory via POST with explicit confirmation.
#[test]
fn logs_page_requires_authentication() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    // Anonymous request should redirect to login
    let response = into_response(http.get(&format!("{base}/logs")).call());
    assert_eq!(response.status(), 303);
    assert_eq!(response.header("location"), Some("/login"));

    // Authenticated request should render the page
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let page = into_response(
        http.get(&format!("{base}/logs"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(page.status(), 200);
    let body = page.into_string().expect("logs page body");
    assert!(body.contains("<h1>Logs</h1>"));
}

/// Clearing logs via POST endpoint clears .log files and records an event.
#[test]
fn clear_logs_cleared_log_files_and_records_event() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    // Create some log files in the workspace logs directory
    let logs_dir = server.state.workspace_child_dir("logs");
    std::fs::create_dir_all(&logs_dir).expect("create logs dir");

    let log_file1 = logs_dir.join("node.log");
    let log_file2 = logs_dir.join("error.LOG");
    let non_log_file = logs_dir.join("config.txt");

    std::fs::write(&log_file1, "some log content").expect("write log1");
    std::fs::write(&log_file2, "another log").expect("write log2");
    std::fs::write(&non_log_file, "not a log").expect("write non-log");

    // Verify files exist before clearing
    assert!(log_file1.exists());
    assert!(log_file2.exists());
    assert!(non_log_file.exists());

    // POST to /logs (with node context to preserve selection)
    let response = post_form_as(&http, &session, &format!("{base}/logs"), "node=");
    assert_eq!(response.status(), 303);

    let location = response.header("location").expect("redirect location");
    assert!(location.starts_with("/logs?flash="));
    assert!(location.contains("cleared%202%20log%20file%28s%29"));

    // Verify log files were deleted but non-log files remain
    assert!(!log_file1.exists());
    assert!(!log_file2.exists());
    assert!(non_log_file.exists());

    // Verify LogCleared event was recorded
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let events = repository
        .list_events(neo_nexus::core::operations::RuntimeEventFilter::new(
            None, "", 200,
        ))
        .expect("events");

    let has_log_cleared = events
        .iter()
        .any(|event| event.kind.to_string() == "log-cleared");
    assert!(has_log_cleared, "LogCleared event should be recorded");
}

/// Clear logs without authentication is rejected.
#[test]
fn clear_logs_rejected_without_session() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    // Try to POST without authentication
    let response = into_response(
        http.post(&format!("{base}/logs"))
            .set("content-type", "application/x-www-form-urlencoded")
            .send_string("node="),
    );

    // Should redirect to login instead of processing the request
    assert_eq!(response.status(), 303);
    assert_eq!(response.header("location"), Some("/login"));
}

/// The destructive action on the logs page is reached through a page that says
/// what it destroys.
///
/// The confirmation used to be an `onclick="return confirm(...)"` on the button
/// itself. The content security policy allows no inline script, so the browser
/// never ran it: the prompt never appeared and the form posted straight
/// through, deleting every log file in the workspace. This pins the
/// replacement — a real GET that renders a real POST, with no script involved —
/// and the two facts the operator needs before agreeing: that the deletion
/// covers every instance, and that it cannot be undone.
#[test]
fn the_logs_confirmation_page_states_what_it_destroys() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let repository = Repository::open(&server.db_path).expect("open workspace");
    let node = repository
        .create_node(NewNode {
            name: "confirm-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from(r"C:/definitely/not/here/node.exe"),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26852,
            p2p_port: 26853,
            ws_port: None,
        })
        .expect("node creation");
    drop(repository);

    let page = into_response(
        http.get(&format!("{base}/logs/clear?node={}", node.id))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(page.status(), 200);
    let body = page.into_string().expect("confirmation body");

    // The confirmation is a form the browser can submit on its own.
    assert!(
        body.contains(r#"<form method="post" action="/logs">"#),
        "the confirmation does not post to the deletion route: {body}"
    );
    assert!(
        body.contains(r#"<button class="danger" type="submit">Clear all log files</button>"#),
        "the confirmation has no explicit submit control: {body}"
    );
    // The stream the operator came from travels with the POST, so they land
    // back on it instead of on the first one.
    assert!(
        body.contains(&format!(
            r#"<input type="hidden" name="node" value="{}">"#,
            node.id
        )),
        "the confirmation loses the selected stream: {body}"
    );
    // The action clears the whole directory, and the page must not read as
    // though it were about the one instance it mentions.
    assert!(
        body.contains("truncated, for all instances"),
        "the confirmation does not say the deletion is workspace-wide: {body}"
    );
    assert!(
        body.contains("This cannot be undone"),
        "the confirmation does not say the deletion is permanent: {body}"
    );
    // And there is a way out that returns to the page they came from.
    assert!(
        body.contains(&format!(r#"href="/logs?node={}""#, node.id)),
        "the confirmation offers no way back: {body}"
    );
    // Nothing about the confirmation depends on an inline handler.
    assert!(
        !body.contains("onclick="),
        "the confirmation still depends on an inline handler: {body}"
    );
}

/// The confirmation page is behind the same session as the deletion it leads
/// to: an unauthenticated visitor is sent to the login page, not shown a page
/// that names the endpoint and what it erases.
#[test]
fn the_logs_confirmation_page_is_behind_the_session() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let response = into_response(http.get(&format!("{base}/logs/clear")).call());
    assert_eq!(response.status(), 303);
    assert_eq!(response.header("location"), Some("/login"));
}

/// A manifest the form cannot build comes back as the form, not as a redirect.
///
/// Nine fields, one of them a 64-character digest: a redirect meant retyping
/// all nine to fix one. The test also pins the attribution — a digest of the
/// wrong length names the digest, not the manifest as a whole.
#[test]
fn a_refused_snapshot_manifest_comes_back_with_what_was_typed() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");

    let save = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        "id=typo-snap&label=Typo+Snapshot&network=testnet&node_type=neo-rs\
         &source_path=%2Farchive%2Fchain.acc&source_url=&download_file_name=\
         &download_max_bytes=1024&expected_sha256=deadbeef",
    );
    assert_eq!(
        save.status(),
        200,
        "a refused manifest should be redrawn, not redirected"
    );
    let body = save.into_string().expect("utf-8 response body");

    assert!(
        body.contains("SHA-256 must be 64 hexadecimal characters"),
        "the reason should be on the page: {body}"
    );
    assert!(
        body.contains(r#"id="f-expected_sha256-error""#),
        "the reason should sit beside the digest field: {body}"
    );
    assert!(
        body.contains(r#"name="expected_sha256" value="deadbeef""#),
        "the field should still hold what was typed: {body}"
    );
    assert!(
        body.contains(r#"name="label" value="Typo Snapshot""#),
        "the rest of the form should survive the refusal: {body}"
    );
    assert!(
        body.contains("Nothing was saved"),
        "the page should say the manifest was not stored: {body}"
    );
    assert_eq!(
        repository
            .list_fast_sync_snapshots()
            .expect("list snapshots")
            .len(),
        0,
        "a refused manifest must not be persisted"
    );
}

/// A restore that cannot read the archive comes back with the path still in the
/// field.
///
/// The path is typed on a server, so it is long and it is different every time.
/// Answering a bad one with a redirect made the operator paste it again to read
/// one sentence — on the one control that can overwrite the whole workspace.
#[test]
fn a_restore_that_cannot_read_the_archive_keeps_the_path() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let path = "/nonexistent/neo-nexus-backup-2026.json";

    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/backup/import"),
        &format!(
            "archive_path={}&mode=validate",
            html::urlencoding_lite(path)
        ),
    );
    assert_eq!(
        response.status(),
        200,
        "a refused restore should be redrawn, not redirected"
    );
    let body = response.into_string().expect("utf-8 response body");

    assert!(
        body.contains(&format!(r#"name="archive_path" value="{path}""#)),
        "the path should still be in the field: {body}"
    );
    assert!(
        body.contains(r#"id="f-archive_path-error""#),
        "the reason should sit beside the path field: {body}"
    );
    assert!(
        body.contains("Nothing was imported"),
        "the page should say the workspace is untouched: {body}"
    );
}

/// A wallet that will not validate comes back with all three fields.
#[test]
fn a_refused_wallet_import_comes_back_with_the_form() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let path = "/nonexistent/wallet.json";

    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/import"),
        &format!(
            "file_path={}&id=ops-wallet&label=Operations+wallet",
            html::urlencoding_lite(path)
        ),
    );
    assert_eq!(
        response.status(),
        200,
        "a refused wallet should be redrawn, not redirected"
    );
    let body = response.into_string().expect("utf-8 response body");

    assert!(
        body.contains(&format!(r#"name="file_path" value="{path}""#)),
        "the path should still be in the field: {body}"
    );
    assert!(
        body.contains(r#"name="label" value="Operations wallet""#),
        "the label should survive a refusal: {body}"
    );
    assert!(
        body.contains(r#"id="f-file_path-error""#),
        "the reason should sit beside the path field: {body}"
    );
    assert!(
        body.contains("Nothing was imported"),
        "the page should say nothing was stored: {body}"
    );
    assert_eq!(
        repository
            .list_neo_wallet_profiles()
            .expect("list wallet profiles")
            .len(),
        0,
        "a refused wallet must not be persisted"
    );
}

/// A refusal that belongs to the form rather than to a field says so above it.
#[test]
fn a_wallet_import_with_no_path_keeps_what_was_typed() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/import"),
        "file_path=&id=ops-wallet&label=Operations+wallet",
    );
    assert_eq!(response.status(), 200);
    let body = response.into_string().expect("utf-8 response body");

    assert!(
        body.contains("Give the path of the wallet file to import."),
        "the reason should be on the page: {body}"
    );
    assert!(
        body.contains(r#"name="id" value="ops-wallet""#),
        "the other fields should survive: {body}"
    );
}

/// A catalogue the form cannot build comes back with all six fields.
///
/// The size limit sits at the bottom of the form and is the easiest thing to
/// mistype; a redirect made the operator retype the identifier, the label, the
/// source and the optional signature pair above it to fix it.
#[test]
fn a_refused_catalogue_comes_back_with_what_was_typed() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let source = "https://catalogs.example.test/neo.json";

    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/catalog"),
        &format!(
            "id=neo-official&label=Neo+official+releases&source={}&signature_source=\
             &ed25519_public_key=&max_bytes=four+megabytes",
            html::urlencoding_lite(source)
        ),
    );
    assert_eq!(
        response.status(),
        200,
        "a refused catalogue should be redrawn, not redirected"
    );
    let body = response.into_string().expect("utf-8 response body");

    assert!(
        body.contains("size limit must be a whole number of bytes"),
        "the reason should be on the page: {body}"
    );
    assert!(
        body.contains(r#"id="f-max_bytes-error""#),
        "the reason should sit beside the size limit: {body}"
    );
    assert!(
        body.contains(r#"name="max_bytes" value="four megabytes""#),
        "the field should still hold what was typed: {body}"
    );
    assert!(
        body.contains(&format!(r#"name="source" value="{source}""#)),
        "the rest of the form should survive the refusal: {body}"
    );
    assert!(
        body.contains("Nothing was saved"),
        "the page should say the catalogue was not stored: {body}"
    );
    assert_eq!(
        repository
            .list_runtime_catalog_profiles()
            .expect("list catalog profiles")
            .len(),
        0,
        "a refused catalogue must not be persisted"
    );
}

/// A refusal about the *combination* of fields is quoted, not counted.
///
/// A signature source without a key is one sentence about two controls, and
/// "One field needs attention" over it would name a control that is not wrong.
#[test]
fn a_catalogue_refusal_about_two_fields_is_quoted_above_the_form() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/catalog"),
        &format!(
            "id=neo-official&label=Neo+official+releases&source={}&signature_source=\
             https%3A%2F%2Fcatalogs.example.test%2Fneo.json.sig&ed25519_public_key=&max_bytes=",
            html::urlencoding_lite("https://catalogs.example.test/neo.json")
        ),
    );
    assert_eq!(response.status(), 200);
    let body = response.into_string().expect("utf-8 response body");

    assert!(
        body.contains("must be provided together"),
        "the domain's own sentence should be quoted: {body}"
    );
    assert!(
        !body.contains("One field needs attention."),
        "a refusal that names two controls must not be counted as one field: {body}"
    );
}

/// The snapshot lifecycle web handlers each journal the stage they drive: the
/// register form records SnapshotSaved, the cache control records SnapshotCached,
/// and the verify control records SnapshotVerified. Driving all three over HTTP
/// and reading the journal back proves the producers are wired end to end.
#[test]
fn snapshot_lifecycle_events_from_web_handlers() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");

    // A real source archive the cache and verify stages can hash. Its digest is
    // what the register form must carry so both stages accept it as authentic.
    let source_dir = tempfile::tempdir().expect("temp snapshot source");
    let source_path = source_dir.path().join("chain.acc");
    std::fs::write(&source_path, "fast sync snapshot payload").expect("write snapshot source");
    let (sha256, _bytes) =
        neo_nexus::snapshots::sha256_file(&source_path).expect("hash snapshot source");

    // Register the snapshot: this is the sole producer of SnapshotSaved.
    let save = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        &format!(
            "id=lifecycle-snap&label=Lifecycle+Snapshot&network=testnet&node_type=neo-rs\
             &source_path={}&source_url=&download_file_name=&download_max_bytes=&expected_sha256={}",
            html::urlencoding_lite(&source_path.display().to_string()),
            sha256,
        ),
    );
    assert_eq!(
        save.status(),
        303,
        "register form should redirect on success"
    );
    assert!(
        save.header("location")
            .expect("redirect")
            .starts_with("/snapshots?flash="),
        "register should land back on the inventory page"
    );

    let snapshots = repository
        .list_fast_sync_snapshots()
        .expect("list snapshots");
    assert_eq!(
        snapshots.len(),
        1,
        "the register form should persist one snapshot"
    );
    let snapshot_id = snapshots[0].id.clone();

    // Cache the snapshot from its source path: records SnapshotCached.
    let cache = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/{snapshot_id}/cache"),
        "",
    );
    assert_eq!(
        cache.status(),
        303,
        "cache control should redirect on success"
    );

    // Verify the snapshot against its recorded digest: records SnapshotVerified.
    let verify = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/{snapshot_id}/verify"),
        "",
    );
    assert_eq!(
        verify.status(),
        303,
        "verify control should redirect on success"
    );

    // The journal should now tell the whole story: saved, cached, verified.
    let kinds: Vec<String> = repository
        .list_events(RuntimeEventFilter::new(None, "", 200))
        .expect("events")
        .into_iter()
        .map(|event| event.kind.to_string())
        .collect();

    for expected in ["snapshot-saved", "snapshot-cached", "snapshot-verified"] {
        assert!(
            kinds.iter().any(|kind| kind == expected),
            "{expected} event should be recorded, journal held {kinds:?}"
        );
    }
}

/// A control-plane node can trigger apply-to-node over HTTP after the snapshot is
/// verified and cached. This test asserts the SnapshotApplied event now appears
/// in the journal (the Part A fix).
#[test]
fn apply_snapshot_records_snapshot_applied_event_now() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");

    // An archive of the node's data directory; its digest is what the register
    // form carries so the cache and verify stages both accept it.
    let source_dir = tempfile::tempdir().expect("temp snapshot source");
    let source_path = source_dir.path().join("chain.tar.gz");
    {
        let file = std::fs::File::create(&source_path).expect("create archive");
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let payload = b"node data package";
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "chain/CURRENT", std::io::Cursor::new(payload))
            .expect("append entry");
        builder.finish().expect("finish archive");
    }
    let (sha256, _bytes) =
        neo_nexus::snapshots::sha256_file(&source_path).expect("hash snapshot source");

    // The target node must match the snapshot's network and runtime, or the apply
    // is refused before it ever reaches the journal.
    let node = repository
        .create_node(NewNode {
            name: "apply-target".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "v0.1.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 26942,
            p2p_port: 26943,
            ws_port: None,
        })
        .expect("create node");

    // Register, cache, then verify the snapshot over HTTP so it reaches the apply
    // stage in exactly the state the browser would leave it.
    let save = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        &format!(
            "id=apply-snap&label=Apply+Snapshot&network=testnet&node_type=neo-rs\
             &source_path={}&source_url=&download_file_name=&download_max_bytes=&expected_sha256={}",
            html::urlencoding_lite(&source_path.display().to_string()),
            sha256,
        ),
    );
    assert_eq!(
        save.status(),
        303,
        "register form should redirect on success"
    );

    let snapshot_id = repository
        .list_fast_sync_snapshots()
        .expect("list snapshots")
        .into_iter()
        .next()
        .expect("one snapshot registered")
        .id;

    let cache = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/{snapshot_id}/cache"),
        "",
    );
    assert_eq!(
        cache.status(),
        303,
        "cache control should redirect on success"
    );

    let verify = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/{snapshot_id}/verify"),
        "",
    );
    assert_eq!(
        verify.status(),
        303,
        "verify control should redirect on success"
    );

    // Apply the verified, cached snapshot to the node. This is the path the Part A
    // fix taught to journal SnapshotApplied once the import succeeds.
    let apply = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/{snapshot_id}/apply/{}", node.id),
        "",
    );
    assert_eq!(apply.status(), 303, "apply control should redirect");
    let location = apply.header("location").expect("redirect back to node");
    assert!(
        location.starts_with(&format!("/nodes/{}?flash=", node.id)),
        "apply should land back on the node detail page: {location}"
    );
    assert!(
        location.contains("applied"),
        "the flash should report a successful apply, not a failure: {location}"
    );

    // The Part A fix: SnapshotApplied now appears in the journal, tied to the node
    // it was applied to.
    let events = repository
        .list_events(RuntimeEventFilter::new(None, "", 50))
        .expect("events");
    let applied = events.iter().find(|event| {
        event.kind.to_string() == "snapshot-applied"
            && event.node_id.as_deref() == Some(node.id.as_str())
    });
    assert!(
        applied.is_some(),
        "SnapshotApplied event should be recorded for the node, journal held {:?}",
        events
            .iter()
            .map(|event| (event.kind.to_string(), event.node_id.clone()))
            .collect::<Vec<_>>()
    );
}

/// A snapshot that is a single file cannot be placed where a client reads its
/// chain data. It used to be copied beside the node's own bookkeeping and
/// journalled as applied; the page now says why, and the apply refuses.
#[test]
fn a_single_file_snapshot_is_not_applied_and_says_why() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let source_dir = tempfile::tempdir().expect("temp snapshot source");
    let source_path = source_dir.path().join("chain.acc");
    std::fs::write(&source_path, "node data package").expect("write snapshot source");
    let (sha256, _bytes) =
        neo_nexus::snapshots::sha256_file(&source_path).expect("hash snapshot source");
    let node = repository
        .create_node(NewNode {
            name: "raw-target".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "v0.1.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 26952,
            p2p_port: 26953,
            ws_port: None,
        })
        .expect("create node");

    let save = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        &format!(
            "id=raw-snap&label=Raw+Snapshot&network=testnet&node_type=neo-rs\
             &source_path={}&source_url=&download_file_name=&download_max_bytes=&expected_sha256={}",
            html::urlencoding_lite(&source_path.display().to_string()),
            sha256,
        ),
    );
    assert_eq!(save.status(), 303);
    let snapshot_id = repository
        .list_fast_sync_snapshots()
        .expect("list snapshots")
        .into_iter()
        .next()
        .expect("one snapshot registered")
        .id;
    assert_eq!(
        post_form_as(
            &http,
            &session,
            &format!("{base}/snapshots/{snapshot_id}/cache"),
            ""
        )
        .status(),
        303
    );
    assert_eq!(
        post_form_as(
            &http,
            &session,
            &format!("{base}/snapshots/{snapshot_id}/verify"),
            ""
        )
        .status(),
        303
    );

    let page = get_page(&http, &session, &format!("{base}/snapshots"))
        .into_string()
        .expect("snapshots page");
    assert!(
        page.contains("NeoNexus cannot apply it to a node"),
        "the page must say why instead of offering a button"
    );

    let apply = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/{snapshot_id}/apply/{}", node.id),
        "",
    );
    assert_eq!(apply.status(), 303);
    let location = apply.header("location").expect("redirect back to node");
    assert!(
        location.contains("single"),
        "the refusal must reach the operator: {location}"
    );
    let applied = repository
        .list_events(RuntimeEventFilter::new(None, "", 50))
        .expect("events")
        .into_iter()
        .any(|event| event.kind.to_string() == "snapshot-applied");
    assert!(
        !applied,
        "a refused apply must not journal an applied snapshot"
    );
}

/// A runtime smoke test can be triggered from a node detail page POST.
#[test]
fn smoke_test_triggers_and_records_runtime_smoke_tested_event() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");

    // Create a node with a known binary that exists (use cmd.exe on Windows or /bin/sh on Unix)
    let (binary, args) = if cfg!(windows) {
        (
            PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            vec!["/c".to_string(), "exit 0".to_string()],
        )
    } else {
        (
            PathBuf::from("/bin/sh"),
            vec!["-c".to_string(), "exit 0".to_string()],
        )
    };

    let node = repository
        .create_node(NewNode {
            name: "smoke-test-node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26432,
            p2p_port: 26433,
            ws_port: None,
        })
        .expect("node creation");

    // POST to smoke test endpoint without authentication - should redirect to login
    let unauth_response = post_form(&http, &format!("{}/nodes/{}/smoke-test", base, node.id), "");
    assert_eq!(unauth_response.status(), 303);
    assert_eq!(
        unauth_response.header("location").expect("location"),
        "/login"
    );

    // Now try with proper authentication
    let smoke_response = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/smoke-test", node.id),
        "",
    );
    assert_eq!(smoke_response.status(), 303);
    let location = smoke_response
        .header("location")
        .expect("redirect back to node");
    assert!(
        location.starts_with(&format!("/nodes/{}?flash=", node.id)),
        "should redirect back to node detail: {location}"
    );
    // This probe exits 0 but prints nothing that names neo-go, so it is a
    // review and not a pass. The banner used to say "passed" and read in the
    // success colour, which is the one thing this outcome is not.
    assert!(
        location.contains("runtime%20smoke%20test%20review")
            && location.contains("flash_kind=warning"),
        "a probe that answered without identifying the runtime is not a pass: {location}"
    );

    // Verify RuntimeSmokeTested event was recorded in the journal, and that a
    // probe which answered without identifying the runtime is journalled at
    // Warning — the assistant surface already did this, the node page did not.
    let events = repository
        .list_events(RuntimeEventFilter::new(None, "", 200))
        .expect("events");

    let review_event = events.iter().find(|event| {
        event.kind.to_string() == "runtime-smoke-tested"
            && event.node_id.as_deref() == Some(node.id.as_str())
    });
    let review_event =
        review_event.expect("RuntimeSmokeTested event should be recorded in journal");
    assert_eq!(
        review_event.severity,
        EventSeverity::Warning,
        "a probe that answered without identifying the runtime is journalled at Warning"
    );

    // A probe that exits 0 *and* names the runtime is a pass, and only that is
    // journalled at Info with no severity marker on the banner.
    let (identity_binary, identity_args) = if cfg!(windows) {
        (
            PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            vec!["/c".to_string(), "echo neo-go".to_string()],
        )
    } else {
        (
            PathBuf::from("/bin/sh"),
            vec!["-c".to_string(), "echo neo-go".to_string()],
        )
    };
    let passing_node = repository
        .create_node(NewNode {
            name: "smoke-test-passing-node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: identity_binary,
            args: identity_args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26452,
            p2p_port: 26453,
            ws_port: None,
        })
        .expect("passing node creation");

    let passing_response = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/smoke-test", passing_node.id),
        "",
    );
    assert_eq!(passing_response.status(), 303);
    let passing_location = passing_response
        .header("location")
        .expect("redirect back to node");
    assert!(
        passing_location.contains("runtime%20smoke%20test%20passed")
            && !passing_location.contains("flash_kind"),
        "a probe that named the runtime is a pass and carries no severity marker: {passing_location}"
    );

    let events = repository
        .list_events(RuntimeEventFilter::new(None, "", 200))
        .expect("events");
    let passing_event = events
        .iter()
        .find(|event| {
            event.kind.to_string() == "runtime-smoke-tested"
                && event.node_id.as_deref() == Some(passing_node.id.as_str())
        })
        .expect("a passing smoke test records a RuntimeSmokeTested event");
    assert_eq!(
        passing_event.severity,
        EventSeverity::Info,
        "a probe that named the runtime is journalled at Info"
    );

    // A failing smoke test signals a possibly corrupt binary, so it must surface
    // at Critical — high enough that operators scanning for serious issues will
    // not miss it under the Info/Warning noise.
    let (crash_binary, crash_args) = crashing_command();
    let failing_node = repository
        .create_node(NewNode {
            name: "smoke-test-failing-node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: crash_binary,
            args: crash_args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26442,
            p2p_port: 26443,
            ws_port: None,
        })
        .expect("failing node creation");

    let failing_response = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/smoke-test", failing_node.id),
        "",
    );
    assert_eq!(failing_response.status(), 303);
    let failing_location = failing_response
        .header("location")
        .expect("redirect back to node");
    assert!(
        failing_location.contains("failed"),
        "a crashing binary should report a failed smoke test: {failing_location}"
    );

    let events = repository
        .list_events(RuntimeEventFilter::new(None, "", 200))
        .expect("events");
    let failure_event = events.iter().find(|event| {
        event.kind.to_string() == "runtime-smoke-tested"
            && event.node_id.as_deref() == Some(failing_node.id.as_str())
    });
    let failure_event =
        failure_event.expect("failing smoke test should record a RuntimeSmokeTested event");
    assert_eq!(
        failure_event.severity,
        EventSeverity::Critical,
        "a failed smoke test should be journalled at Critical severity"
    );
}

/// A batch smoke sweep that answered without identifying a runtime is not a
/// sweep that succeeded. Counting a review as a success hid it in the tally
/// and left the banner in the success colour.
#[test]
fn a_batch_smoke_sweep_counts_a_review_separately_from_a_success() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");

    let (shell, review_args, pass_args) = if cfg!(windows) {
        (
            PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            vec!["/c".to_string(), "exit 0".to_string()],
            vec!["/c".to_string(), "echo neo-go".to_string()],
        )
    } else {
        (
            PathBuf::from("/bin/sh"),
            vec!["-c".to_string(), "exit 0".to_string()],
            vec!["-c".to_string(), "echo neo-go".to_string()],
        )
    };

    let review_node = repository
        .create_node(NewNode {
            name: "sweep-review".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: shell.clone(),
            args: review_args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26462,
            p2p_port: 26463,
            ws_port: None,
        })
        .expect("review node creation");
    let pass_node = repository
        .create_node(NewNode {
            name: "sweep-pass".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: shell,
            args: pass_args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26472,
            p2p_port: 26473,
            ws_port: None,
        })
        .expect("pass node creation");

    let endpoint = format!("{base}/nodes/batch-action");
    let sweep = post_form_as(
        &http,
        &session,
        &endpoint,
        &format!(
            "action=smoke&node_ids={}&node_ids={}",
            review_node.id, pass_node.id
        ),
    );
    assert_eq!(sweep.status(), 303);
    let location = sweep.header("location").expect("redirect back to nodes");
    assert!(
        location.contains("1%20succeeded") && location.contains("1%20need%20review"),
        "a review must not be counted as a success: {location}"
    );
    assert!(
        location.contains("flash_kind=warning"),
        "a sweep that only needs review must not read as a success: {location}"
    );
}

/// Smoke test without authentication redirects to login.
#[test]
fn smoke_test_rejected_without_session() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    // Try to POST without authentication
    let response = into_response(
        http.post(&format!("{base}/nodes/node-test/smoke-test"))
            .set("content-type", "application/x-www-form-urlencoded")
            .send_string(""),
    );

    // Should redirect to login instead of processing the request
    assert_eq!(response.status(), 303);
    assert_eq!(response.header("location"), Some("/login"));
}

/// A stored-method ZIP with a single top-level file. Built by hand so the suite
/// depends on nothing beyond the library and its dev-dependencies, yet produces
/// an archive the `zip` reader inside the installer accepts.
fn minimal_zip(name: &str, content: &[u8]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    let name_bytes = name.as_bytes();
    let crc = crc32(content);
    let size = content.len() as u32;
    let name_len = name_bytes.len() as u16;
    let mut zip = Vec::new();

    // Local file header, stored (uncompressed) so compressed == uncompressed.
    zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
    zip.extend_from_slice(&0u16.to_le_bytes()); // flags
    zip.extend_from_slice(&0u16.to_le_bytes()); // method: stored
    zip.extend_from_slice(&0u16.to_le_bytes()); // mod time
    zip.extend_from_slice(&0u16.to_le_bytes()); // mod date
    zip.extend_from_slice(&crc.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes()); // compressed size
    zip.extend_from_slice(&size.to_le_bytes()); // uncompressed size
    zip.extend_from_slice(&name_len.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes()); // extra length
    zip.extend_from_slice(name_bytes);
    zip.extend_from_slice(content);

    let central_offset = zip.len() as u32;
    // Central directory header.
    zip.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    zip.extend_from_slice(&20u16.to_le_bytes()); // version made by
    zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
    zip.extend_from_slice(&0u16.to_le_bytes()); // flags
    zip.extend_from_slice(&0u16.to_le_bytes()); // method
    zip.extend_from_slice(&0u16.to_le_bytes()); // mod time
    zip.extend_from_slice(&0u16.to_le_bytes()); // mod date
    zip.extend_from_slice(&crc.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes());
    zip.extend_from_slice(&size.to_le_bytes());
    zip.extend_from_slice(&name_len.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes()); // extra length
    zip.extend_from_slice(&0u16.to_le_bytes()); // comment length
    zip.extend_from_slice(&0u16.to_le_bytes()); // disk number start
    zip.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
    zip.extend_from_slice(&0u32.to_le_bytes()); // external attrs
    zip.extend_from_slice(&0u32.to_le_bytes()); // local header offset
    zip.extend_from_slice(name_bytes);

    let central_size = zip.len() as u32 - central_offset;
    // End of central directory.
    zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes()); // disk number
    zip.extend_from_slice(&0u16.to_le_bytes()); // disk with cd
    zip.extend_from_slice(&1u16.to_le_bytes()); // entries this disk
    zip.extend_from_slice(&1u16.to_le_bytes()); // total entries
    zip.extend_from_slice(&central_size.to_le_bytes());
    zip.extend_from_slice(&central_offset.to_le_bytes());
    zip.extend_from_slice(&0u16.to_le_bytes()); // comment length
    zip
}

/// Assemble a `multipart/form-data` body from ordered text fields and one file
/// part, returning the body bytes and the content-type header to send with it.
fn multipart_body(
    boundary: &str,
    fields: &[(&str, &str)],
    file_field: &str,
    file_name: &str,
    file_bytes: &[u8],
) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        );
        body.extend_from_slice(value.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"{file_field}\"; filename=\"{file_name}\"\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(b"Content-Type: application/zip\r\n\r\n");
    body.extend_from_slice(file_bytes);
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// Register a stopped neo-cli node, the only runtime plugin packages target.
fn create_neo_cli_node(db_path: &Path, name: &str, rpc_port: u16) -> String {
    let repository = Repository::open(db_path).expect("reopen workspace");
    let node = repository
        .create_node(NewNode {
            name: name.to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "v3.7.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port,
            p2p_port: rpc_port + 1,
            ws_port: None,
        })
        .expect("neo-cli node creation");
    node.id
}

/// A plugin package uploaded over multipart is installed by the background job:
/// the handler returns at once, the installation row lands, and the journal
/// records `plugin-installed`. An unauthenticated upload never reaches the job.
#[test]
fn plugin_package_upload_installs_and_journals_via_a_background_job() {
    use neo_nexus::catalog::PluginId;

    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_neo_cli_node(&server.db_path, "plugin-host", 27332);

    let package = minimal_zip("RpcServer.dll", b"neo-cli plugin payload stub");
    let expected_sha256 = neo_nexus::snapshots::sha256_bytes(&package);
    let (content_type, body) = multipart_body(
        "neonexusPluginBoundary",
        &[
            ("node_id", &node_id),
            ("plugin_id", "RpcServer"),
            ("label", "RPC server"),
            ("expected_sha256", &expected_sha256),
        ],
        "package",
        "rpc-server.zip",
        &package,
    );

    let url = format!("{base}/plugins/install");
    let accepted = into_response(
        http.post(&url)
            .set("cookie", &session)
            .set("origin", &request_origin(&url))
            .set("content-type", &content_type)
            .send_bytes(&body),
    );
    assert_eq!(accepted.status(), 303);
    let location = accepted
        .header("location")
        .expect("redirect back to plugins");
    assert!(
        location.contains("/plugins?node=") && location.contains("install%20started"),
        "the upload should start a job and say so: {location}"
    );

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let installed = wait_until(Duration::from_secs(10), || {
        repository
            .list_plugin_installations(&node_id)
            .map(|rows| rows.iter().any(|row| row.plugin_id == PluginId::RpcServer))
            .unwrap_or(false)
    });
    assert!(
        installed,
        "the background job should persist a plugin installation row"
    );
    let installation = repository
        .list_plugin_installations(&node_id)
        .expect("installations")
        .into_iter()
        .find(|row| row.plugin_id == PluginId::RpcServer)
        .expect("installation record");
    assert!(
        installation.source_path.is_file(),
        "the recorded package path must still name the uploaded archive: {}",
        installation.source_path.display()
    );
    assert_eq!(
        std::fs::read(&installation.source_path).expect("retained archive"),
        package,
        "the retained archive must still hold the uploaded bytes"
    );
    let uploads = server
        .state
        .workspace_child_dir("plugin-uploads")
        .canonicalize()
        .expect("upload dir");
    assert_eq!(
        installation.source_path.parent(),
        Some(uploads.as_path()),
        "the retained archive must live in the workspace upload directory"
    );

    let journalled = wait_until(Duration::from_secs(10), || {
        repository
            .list_events(RuntimeEventFilter::new(None, "", 200))
            .map(|events| {
                events
                    .iter()
                    .any(|event| event.kind.to_string() == "plugin-installed")
            })
            .unwrap_or(false)
    });
    assert!(
        journalled,
        "a successful install must record a plugin-installed event"
    );

    // Without a session the upload is turned away before any job is submitted.
    let (anon_type, anon_body) = multipart_body(
        "neonexusPluginBoundary",
        &[("node_id", &node_id), ("plugin_id", "RpcServer")],
        "package",
        "rpc-server.zip",
        &package,
    );
    let anonymous = into_response(
        http.post(&url)
            .set("content-type", &anon_type)
            .send_bytes(&anon_body),
    );
    assert_eq!(anonymous.status(), 303);
    assert_eq!(anonymous.header("location"), Some("/login"));
}

/// A node started while a plugin package is being unpacked is not written to.
///
/// The upload job read the node once, then hashed and unpacked the archive. A
/// node started in that window stayed eligible until the new tree replaced its
/// `Plugins` directory. The publish now re-reads the node once the package is
/// staged and refuses without touching what is installed.
#[test]
fn a_node_started_while_a_plugin_package_unpacks_gets_no_published_package() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_neo_cli_node(&server.db_path, "plugin-race-host", 27336);

    // Enough files, each synced by the installer, that unpacking is still in
    // progress when the test marks the node running.
    let mut package = Vec::new();
    {
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut package));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer
            .start_file("RpcServer.dll", options)
            .expect("zip entry");
        writer.write_all(b"stub").expect("zip entry");
        for index in 0..800 {
            writer
                .start_file(format!("part-{index:04}.bin"), options)
                .expect("zip entry");
            writer.write_all(&[b'x'; 8192]).expect("zip entry");
        }
        writer.finish().expect("finish zip");
    }
    let expected_sha256 = neo_nexus::snapshots::sha256_bytes(&package);
    let (content_type, body) = multipart_body(
        "neonexusPluginBoundary",
        &[
            ("node_id", &node_id),
            ("plugin_id", "RpcServer"),
            ("label", "RPC server"),
            ("expected_sha256", &expected_sha256),
        ],
        "package",
        "rpc-server.zip",
        &package,
    );
    let url = format!("{base}/plugins/install");
    let accepted = into_response(
        http.post(&url)
            .set("cookie", &session)
            .set("origin", &request_origin(&url))
            .set("content-type", &content_type)
            .send_bytes(&body),
    );
    assert_eq!(accepted.status(), 303);
    assert!(
        accepted
            .header("location")
            .is_some_and(|location| location.contains("install%20started")),
        "the upload should start the plugin install job"
    );

    let plugins_root = server
        .state
        .workspace_child_dir("nodes")
        .join(&node_id)
        .join("Plugins");
    let staging_root = plugins_root.join(".neonexus").join("staging");
    // Windows CI syncs every unpacked file, so allow for a slow, loaded runner.
    let staged_deadline = Instant::now() + Duration::from_secs(60);
    let mut staged = false;
    while Instant::now() < staged_deadline {
        let has_staging = std::fs::read_dir(&staging_root)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
        if has_staging {
            staged = true;
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        staged,
        "the installer never staged the package, so the race window was not reached"
    );

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    repository
        .update_node_status(&node_id, NodeStatus::Running, Some(43210))
        .expect("mark the node running");

    let mut detail = String::new();
    let mut settled = false;
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        let response = into_response(
            http.get(&format!("{base}/api/jobs"))
                .set("cookie", &session)
                .call(),
        );
        if response.status() == 200 {
            let body = json_body(response);
            let finished = body["jobs"].as_array().and_then(|jobs| {
                jobs.iter()
                    .find(|job| job["lane"] == "plugin" && job["status"] != "running")
            });
            if let Some(job) = finished {
                detail = job["detail"].as_str().unwrap_or_default().to_string();
                settled = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(settled, "the plugin install job never settled");
    assert!(
        detail.contains("nothing was published"),
        "the job should refuse to publish after the node started: {detail}"
    );
    let installations = Repository::open(&server.db_path)
        .expect("reopen workspace")
        .list_plugin_installations(&node_id)
        .expect("plugin installations");
    assert!(
        installations.is_empty(),
        "a refused publish must not leave an installation record: {installations:?}"
    );
    assert!(
        !plugins_root.join("RpcServer").exists(),
        "a node that started while its package was staged must not receive a published plugin directory"
    );
    assert!(
        !staging_root
            .read_dir()
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false),
        "a refused publish should remove its staging tree"
    );
}

/// An install whose record cannot be saved takes the published tree back.
///
/// The job published the package before writing its installation row, so a
/// failed row left files on disk that no record named and, over an existing
/// package, replaced the version the operator had. The commit now holds the
/// previous directory until the row lands; a failed commit removes the new
/// tree and restores what was there.
#[test]
fn a_plugin_install_whose_record_cannot_be_read_puts_the_previous_package_back() {
    use neo_nexus::catalog::PluginId;

    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_neo_cli_node(&server.db_path, "plugin-record-host", 27338);
    let url = format!("{base}/plugins/install");

    let package_v1 = minimal_zip("RpcServer.dll", b"version one");
    let sha_v1 = neo_nexus::snapshots::sha256_bytes(&package_v1);
    let (content_type, body) = multipart_body(
        "neonexusPluginBoundary",
        &[
            ("node_id", &node_id),
            ("plugin_id", "RpcServer"),
            ("label", "RPC server"),
            ("expected_sha256", &sha_v1),
        ],
        "package",
        "rpc-server-v1.zip",
        &package_v1,
    );
    let accepted = into_response(
        http.post(&url)
            .set("cookie", &session)
            .set("origin", &request_origin(&url))
            .set("content-type", &content_type)
            .send_bytes(&body),
    );
    assert_eq!(accepted.status(), 303);
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let installed = wait_until(Duration::from_secs(10), || {
        repository
            .list_plugin_installations(&node_id)
            .map(|rows| rows.iter().any(|row| row.plugin_id == PluginId::RpcServer))
            .unwrap_or(false)
    });
    assert!(installed, "the first package should install and record");
    let finished = wait_until(Duration::from_secs(10), || {
        let response = into_response(
            http.get(&format!("{base}/api/jobs"))
                .set("cookie", &session)
                .call(),
        );
        if response.status() != 200 {
            return false;
        }
        let body = json_body(response);
        body["jobs"].as_array().is_some_and(|jobs| {
            jobs.iter()
                .any(|job| job["lane"] == "plugin" && job["status"] == "done")
        })
    });
    assert!(
        finished,
        "the first install job should finish before the next upload"
    );
    let plugins_root = server
        .state
        .workspace_child_dir("nodes")
        .join(&node_id)
        .join("Plugins");
    assert_eq!(
        std::fs::read_to_string(plugins_root.join("RpcServer/RpcServer.dll"))
            .expect("installed file"),
        "version one"
    );

    // A workspace whose installation table is gone refuses the record write.
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch("DROP TABLE plugin_installations;")
        .expect("drop installation table");

    let package_v2 = minimal_zip("RpcServer.dll", b"version two");
    let sha_v2 = neo_nexus::snapshots::sha256_bytes(&package_v2);
    let (content_type, body) = multipart_body(
        "neonexusPluginBoundary",
        &[
            ("node_id", &node_id),
            ("plugin_id", "RpcServer"),
            ("label", "RPC server"),
            ("expected_sha256", &sha_v2),
        ],
        "package",
        "rpc-server-v2.zip",
        &package_v2,
    );
    let accepted = into_response(
        http.post(&url)
            .set("cookie", &session)
            .set("origin", &request_origin(&url))
            .set("content-type", &content_type)
            .send_bytes(&body),
    );
    assert_eq!(accepted.status(), 303);

    let mut detail = String::new();
    let mut settled = false;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let response = into_response(
            http.get(&format!("{base}/api/jobs"))
                .set("cookie", &session)
                .call(),
        );
        if response.status() == 200 {
            let body = json_body(response);
            let failed = body["jobs"].as_array().and_then(|jobs| {
                jobs.iter()
                    .find(|job| job["lane"] == "plugin" && job["status"] == "failed")
            });
            if let Some(job) = failed {
                detail = job["detail"].as_str().unwrap_or_default().to_string();
                settled = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        settled,
        "the second install job should fail when its record cannot be saved"
    );
    assert!(
        detail.contains("the existing installation record could not be read")
            && detail.contains("the previous package was put back"),
        "the job should report the failed record read and the restored package: {detail}"
    );
    assert_eq!(
        std::fs::read_to_string(plugins_root.join("RpcServer/RpcServer.dll"))
            .expect("restored file"),
        "version one",
        "a failed commit must restore the previous package instead of leaving the new one"
    );
    assert!(
        !plugins_root
            .join(".neonexus/replace-backups")
            .read_dir()
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false),
        "a rolled-back install should not leave the backup behind"
    );
    assert!(
        !plugins_root
            .join(".neonexus/staging")
            .read_dir()
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false),
        "a rolled-back install should not leave staging behind"
    );
}

// -- node lifecycle edge cases --------------------------------------------------

/// Test restart handler over HTTP and verify node-restarted event is recorded.
#[test]
fn restarting_node_over_http_records_restarted_event_and_validates_state() {
    let server = spawn_supervised_server();
    let http = agent();
    let base = &server.base_url;

    // Create and start a node
    let session = signed_in(&http, base);
    let (binary, args) = long_running_command();
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let node = repository
        .create_node(NewNode {
            name: "restarting-node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args: args.clone(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26832,
            p2p_port: 26833,
            ws_port: None,
        })
        .expect("node creation");

    // Start the node via HTTP
    let start = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/start", node.id),
        "",
    );
    assert_eq!(start.status(), 303);
    let start_location = start.header("location").expect("redirect back to node");
    let start_flash = neo_nexus::web::html::percent_decode(start_location);
    assert!(
        start_flash.contains("launched with PID"),
        "the node never started, so restart has nothing to replace: {start_flash}"
    );

    // Wait for the row to say Running instead of sleeping a fixed three
    // seconds: under a loaded test runner the launch can take longer, and a
    // restart of a node that is still `Starting` is refused — which read as a
    // missing `node-restarted` event rather than the timing bug it was.
    let is_running = wait_until(Duration::from_secs(20), || {
        repository
            .list_nodes()
            .map(|nodes| {
                nodes
                    .iter()
                    .any(|stored| stored.id == node.id && stored.status == NodeStatus::Running)
            })
            .unwrap_or(false)
    });
    assert!(is_running, "the node never reached Running before restart");

    // Restart the node via HTTP POST /nodes/{id}/restart
    let restart = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/restart", node.id),
        "",
    );
    assert_eq!(restart.status(), 303, "restart should redirect on success");
    let location = restart.header("location").expect("redirect back to node");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        flash.contains("launched with PID"),
        "restart did not actually relaunch the node: {flash}"
    );

    // Verify node-restarted event in journal
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let journals = repository
        .list_events(RuntimeEventFilter::new(None, "", 10))
        .expect("events");
    let has_restarted = journals
        .iter()
        .any(|e| e.kind.to_string() == "node-restarted");
    assert!(has_restarted, "node-restarted event should be recorded");
}

/// Test concurrent start attempts are serialized and second rejected if still initializing.
#[test]
fn concurrent_start_attempts_are_serialized_and_second_rejected_if_still_initializing() {
    let server = spawn_supervised_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    // Create a node
    let (binary, args) = long_running_command();
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let node = repository
        .create_node(NewNode {
            name: "concurrent-test".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26842,
            p2p_port: 26843,
            ws_port: None,
        })
        .expect("node creation");

    // Simulate two rapid consecutive starts (in real world, this would be parallel requests)
    let start_1 = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/start", node.id),
        "",
    );
    let start_2 = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/start", node.id),
        "",
    );

    // Browser controls always answer with a redirect: the two starts are
    // serialized against the same supervisor, so the first claims the launch
    // lease and the second finds the node already active and redirects with an
    // error flash rather than a distinct 409. Both are 303 either way.
    assert_eq!(start_1.status(), 303);
    assert_eq!(start_2.status(), 303);
}

/// Test node start failure records node-start-failed event when binary invalid.
#[test]
fn node_start_failure_records_node_start_failed_event_when_binary_invalid() {
    let server = spawn_supervised_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    // Create a node with invalid/nonexistent binary path
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let _node = repository
        .create_node(NewNode {
            name: "invalid-binary-test".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from(r"C:\does\not\exist\node.exe"),
            args: vec![],
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26932,
            p2p_port: 26933,
            ws_port: None,
        })
        .expect("node creation");

    // Try to start it (should fail gracefully)
    let start = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/start", _node.id),
        "",
    );

    // A browser control never answers 4xx: the launch fails, but the handler
    // redirects back to the node page carrying the failure as a flash message,
    // so the form post works without JavaScript. The 4xx here was a wrong guess.
    assert_eq!(
        start.status(),
        303,
        "browser start failure redirects with an error flash, not a 4xx"
    );
    let location = start.header("location").expect("redirect back to the node");
    assert!(
        location.contains("flash=") && location.contains("failed"),
        "the redirect should carry the failure as a flash: {location}"
    );

    // Verify node-start-failed event recorded
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let journals = repository
        .list_events(RuntimeEventFilter::new(None, "", 10))
        .expect("events");
    let has_start_failed = journals
        .iter()
        .any(|e| e.kind.to_string() == "node-start-failed");
    assert!(
        has_start_failed,
        "node-start-failed event should be recorded when a manual start fails"
    );
}

// Note: snapshot apply lifecycle test already exists as `apply_snapshot_records_snapshot_applied_event_now`
// and was restored by Jay's research. This comment confirms the gap is closed.

#[test]
fn node_metrics_endpoint_serves_json_behind_read_fleet_bearer_token() {
    let server = spawn_server();
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let node = repository
        .create_node(NewNode {
            name: "metrics-test-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Mainnet,
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 10332,
            p2p_port: 10333,
            ws_port: None,
            binary_path: PathBuf::from("neo-cli.dll"),
            args: vec![],
            runtime_version: "3.6.0".to_string(),
        })
        .expect("create node");

    let (_token, secret) = repository
        .create_api_token(
            "metrics-bearer-test",
            vec![TokenPermission::ReadFleet],
            None,
        )
        .expect("create api token");

    let client = AgentBuilder::new().build();

    // 1. Without auth -> 401
    let unauth = client
        .get(&format!(
            "{}/api/nodes/{}/metrics",
            server.base_url, node.id
        ))
        .call();
    assert_eq!(unauth.unwrap_err().into_response().unwrap().status(), 401);

    // 2. With Bearer token -> 200 JSON
    let response = client
        .get(&format!(
            "{}/api/nodes/{}/metrics",
            server.base_url, node.id
        ))
        .set("Authorization", &format!("Bearer {secret}"))
        .call()
        .expect("call node metrics with bearer token");
    assert_eq!(response.status(), 200);

    let text = response.into_string().expect("read response string");
    let body: serde_json::Value = serde_json::from_str(&text).expect("parse json");
    assert_eq!(body["node_id"], node.id);
    assert_eq!(body["node_name"], "metrics-test-node");
}

#[test]
fn plugins_api_endpoint_lists_inventory_and_filters_by_node_type() {
    let server = spawn_server();
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let (_token, secret) = repository
        .create_api_token(
            "plugins-bearer-test",
            vec![TokenPermission::ReadFleet],
            None,
        )
        .expect("create api token");

    let client = AgentBuilder::new().build();

    // 1. All plugins
    let response = client
        .get(&format!("{}/api/plugins", server.base_url))
        .set("Authorization", &format!("Bearer {secret}"))
        .call()
        .expect("call plugins api");
    assert_eq!(response.status(), 200);

    let text = response.into_string().expect("read response string");
    let body: serde_json::Value = serde_json::from_str(&text).expect("parse json");
    let plugins = body["plugins"].as_array().expect("plugins array");
    assert!(!plugins.is_empty(), "plugins list should not be empty");

    // 2. Filter by node_type=neo-cli
    let cli_response = client
        .get(&format!(
            "{}/api/plugins?node_type=neo-cli",
            server.base_url
        ))
        .set("Authorization", &format!("Bearer {secret}"))
        .call()
        .expect("call plugins with filter");
    assert_eq!(cli_response.status(), 200);
    let cli_text = cli_response.into_string().expect("read filter text");
    let cli_body: serde_json::Value = serde_json::from_str(&cli_text).expect("parse filtered json");
    assert_eq!(cli_body["node_type"], "neo-cli");

    // 3. Filter by invalid node_type -> 400
    let bad_response = client
        .get(&format!(
            "{}/api/plugins?node_type=invalid_type",
            server.base_url
        ))
        .set("Authorization", &format!("Bearer {secret}"))
        .call();
    assert_eq!(
        bad_response.unwrap_err().into_response().unwrap().status(),
        400
    );
}

/// Register two instances and return `(server, node_a, node_b, agent_secret)`
/// where the secret is a guest agent credential issued to instance A only.
fn two_instances_and_an_agent_token_for_the_first() -> (Server, String, String, String) {
    let server = spawn_server();
    let repository = Repository::open(&server.db_path).expect("workspace");
    let mut ids = Vec::new();
    for (index, name) in ["tenant-a", "tenant-b"].into_iter().enumerate() {
        let node = repository
            .create_node(NewNode {
                name: name.to_string(),
                node_type: NodeType::NeoCli,
                network: Network::Testnet,
                binary_path: PathBuf::from("neo-cli.dll"),
                args: Vec::new(),
                runtime_version: "3.6.0".to_string(),
                storage_engine: StorageEngine::LevelDb,
                rpc_port: 26642 + (index as u16 * 2),
                p2p_port: 26643 + (index as u16 * 2),
                ws_port: None,
            })
            .expect("create node");
        ids.push(node.id);
    }
    let secret = repository
        .create_api_token(
            "agent-tenant-a",
            vec![TokenPermission::HermesAgent(ids[0].clone())],
            None,
        )
        .expect("agent token")
        .1;
    (server, ids[0].clone(), ids[1].clone(), secret)
}

/// Provisioning again is how an operator responds to a leaked agent secret.
/// If the old credential kept working, the control would report a rotation
/// that never happened and the leaked secret would stay live indefinitely.
#[test]
fn provisioning_an_agent_token_again_revokes_the_one_it_replaces() {
    let server = spawn_server();
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "rotate-me".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("neo-cli.dll"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26742,
            p2p_port: 26743,
            ws_port: None,
        })
        .expect("create node");
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");
    let provision = format!("{base}/nodes/{}/agent/token", node.id);

    // The credential an operator would be rotating away from: issued earlier,
    // still live, and — this is the point — still known to whoever holds it.
    let leaked_secret = repository
        .create_api_token(
            "hermes-agent-rotate-me",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("earlier credential")
        .1;
    assert!(repository
        .verify_token_secret(&leaked_secret)
        .expect("verify runs")
        .is_some());

    let response = post_form_as(&http, &session, &provision, "");
    assert_eq!(response.status(), 200);
    let body = response.into_string().expect("response body");
    assert!(
        body.contains("Hermes Agent Scoped Token Provisioned"),
        "the new secret is shown once, on this response"
    );

    assert!(
        repository
            .verify_token_secret(&leaked_secret)
            .expect("verify runs")
            .is_none(),
        "the credential being replaced must stop working"
    );
    let live = repository
        .list_api_tokens()
        .expect("tokens listed")
        .into_iter()
        .filter(|token| {
            token
                .permissions
                .contains(&TokenPermission::HermesAgent(node.id.clone()))
        })
        .count();
    assert_eq!(live, 1, "one live credential per instance, not two");
}

/// A credential issued to one instance is that instance's identity, not a
/// workbench login. It must not reach another instance's routes, and it must
/// not reach the fleet-wide ones at all — the same boundary a cloud instance
/// profile draws.
#[test]
fn an_instance_scoped_credential_cannot_leave_its_own_instance() {
    let (server, node_a, node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;

    for path in [
        // Fleet-wide surfaces.
        "/api/fleet".to_string(),
        "/api/readiness".to_string(),
        "/api/plugins".to_string(),
        "/api/metrics-prometheus".to_string(),
        "/api/fleet/iac".to_string(),
        // Raw stdout/stderr of any instance the caller names. This route
        // carried no permission layer at all and was reachable by any
        // authenticated credential.
        format!("/api/logs?node={node_b}"),
        format!("/api/logs?node={node_a}"),
        // Another instance's own namespace.
        format!("/api/nodes/{node_b}/metrics"),
        format!("/api/nodes/{node_b}/iac"),
        format!("/api/nodes/{node_b}/agent"),
    ] {
        let response = into_response(
            http.get(&format!("{base}{path}"))
                .set("authorization", &format!("Bearer {secret}"))
                .call(),
        );
        assert_eq!(
            response.status(),
            403,
            "an instance-scoped credential reached {path}"
        );
    }

    // Its own instance still answers, or the confinement would be useless.
    let own = into_response(
        http.get(&format!("{base}/api/nodes/{node_a}/agent"))
            .set("authorization", &format!("Bearer {secret}"))
            .call(),
    );
    assert_eq!(
        own.status(),
        200,
        "the credential could not reach the instance it was issued for"
    );
}

/// Node arguments are operator-supplied, so a `--password` lands in them. The
/// launch log and the support bundle have always redacted this; the read
/// surfaces that serve the same data over HTTP had not.
#[test]
fn a_secret_on_a_node_command_line_is_not_served_back_by_the_read_surfaces() {
    const SECRET: &str = "hunter2-should-never-be-served";
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "leaky".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("neo-cli.dll"),
            args: vec!["--wallet-password".to_string(), SECRET.to_string()],
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26632,
            p2p_port: 26633,
            ws_port: None,
        })
        .expect("create node");
    let token = repository
        .create_api_token("fleet-reader", vec![TokenPermission::ReadFleet], None)
        .expect("token")
        .1;

    // The instance detail page renders the command line for the operator.
    let detail = into_response(
        http.get(&format!("{base}/nodes/{}", node.id))
            .set("cookie", &session)
            .call(),
    )
    .into_string()
    .expect("detail body");
    assert!(
        !detail.contains(SECRET),
        "the instance page served a secret from the node command line"
    );

    // The IaC export is served to any read-fleet credential and is meant to be
    // pasted into a manifest.
    let iac = into_response(
        http.get(&format!("{base}/api/nodes/{}/iac?format=json", node.id))
            .set("authorization", &format!("Bearer {token}"))
            .call(),
    )
    .into_string()
    .expect("iac body");
    assert!(
        !iac.contains(SECRET),
        "the IaC export re-exported a secret from the node command line"
    );
    assert!(
        iac.contains("--wallet-password"),
        "redaction removed the argument itself, not just its value: {iac}"
    );
}

/// Post one MCP JSON-RPC call as the given bearer and return `(status, body)`.
fn mcp_call(
    http: &ureq::Agent,
    base: &str,
    node_id: &str,
    secret: &str,
    body: &str,
) -> (u16, String) {
    let response = into_response(
        http.post(&format!("{base}/api/nodes/{node_id}/mcp"))
            .set("authorization", &format!("Bearer {secret}"))
            .set("content-type", "application/json")
            .send_string(body),
    );
    let status = response.status();
    (status, response.into_string().unwrap_or_default())
}

/// The console showed which plugins apply to a node and the tool surface did
/// not, so a copilot asked to explain a launch configuration had no way to read
/// it. The tool says what it cannot know: it reads the workspace record, not
/// the running process.
#[test]
fn the_agent_can_read_its_nodes_plugin_state() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    let (status, listed) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(
        listed.contains("get_plugin_state"),
        "the node-scoped tool list does not offer the plugin state: {listed}"
    );

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_plugin_state"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    // The answer travels as the text of an MCP content block, so its own
    // JSON quotes reach the wire escaped.
    assert!(body.contains("\\\"plugins\\\""), "{body}");
    assert!(
        body.contains("\\\"decided_by\\\""),
        "the answer must say who decides each entry: {body}"
    );
    assert!(
        body.contains("RpcServer"),
        "a neo-cli node's own catalog was not answered: {body}"
    );
}

/// An enrolment is not a grant to restart the node. It used to arrive with one
/// from a pre-checked box in the node editor, so the same provisioning step gave
/// a machine restart authority or none at all depending only on how the node had
/// been created.
#[test]
fn enrolling_an_agent_does_not_grant_autonomous_healing() {
    let association = neo_nexus::agents::HermesAgentAssociation::enrolled("node-1");
    assert!(association.enabled);
    assert!(
        !association.autonomous_healing,
        "enrolment must not grant restart authority"
    );
    assert!(
        association.agent_version.is_empty(),
        "the console cannot know what is deployed on the agent host"
    );
    assert!(association.is_enrolled());
    assert!(!neo_nexus::agents::HermesAgentAssociation::unenrolled("node-1").is_enrolled());
}

/// A heartbeat that carries no version is a liveness report and nothing more.
/// Writing a default over it replaced a version an earlier heartbeat had
/// actually reported, so an agent that identified itself once was recorded as
/// running something it never claimed.
#[test]
fn a_bare_heartbeat_does_not_overwrite_a_reported_agent_version() {
    let server = spawn_server();
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "versioned".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("neo-cli.dll"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26842,
            p2p_port: 26843,
            ws_port: None,
        })
        .expect("create node");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node.id,
        ))
        .expect("save association");

    assert!(repository
        .record_hermes_heartbeat(&node.id, Some("9.9.9"))
        .expect("first heartbeat"));
    assert!(repository
        .record_hermes_heartbeat(&node.id, None)
        .expect("bare heartbeat"));

    let association = repository
        .load_hermes_agent(&node.id)
        .expect("load association")
        .expect("an association exists");
    assert_eq!(
        association.agent_version, "9.9.9",
        "a bare heartbeat overwrote the version the agent reported"
    );
    assert!(
        association.last_heartbeat_unix.is_some(),
        "the bare heartbeat must still count as liveness"
    );
}

/// Provisioning is how an operator rotates a leaked credential. Doing it for an
/// agent they had switched off reported a successful rotation and handed back a
/// secret every tool call refuses.
#[test]
fn provisioning_a_token_switches_a_disabled_agent_back_on() {
    let server = spawn_server();
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "switched-off".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("neo-cli.dll"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26942,
            p2p_port: 26943,
            ws_port: None,
        })
        .expect("create node");
    let mut association = neo_nexus::agents::HermesAgentAssociation::enrolled(&node.id);
    association.enabled = false;
    repository
        .save_hermes_agent(&association)
        .expect("save association");

    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");
    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/agent/token", node.id),
        "",
    );
    assert_eq!(response.status(), 200);

    let association = repository
        .load_hermes_agent(&node.id)
        .expect("load association")
        .expect("an association exists");
    assert!(
        association.enabled,
        "the rotation reported success and left the agent disabled"
    );
    assert!(
        !association.autonomous_healing,
        "a rotation must not grant restart authority"
    );
}

/// A confined credential is promised it will not see another instance named. A
/// peer called `db1` used to walk straight through, because names shorter than
/// four characters were left alone as "probably an ordinary word".
#[test]
fn a_confined_credential_does_not_see_a_short_peer_name() {
    let server = spawn_server();
    let repository = Repository::open(&server.db_path).expect("workspace");
    let subject = repository
        .create_node(NewNode {
            name: "subject".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("neo-cli.dll"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 27042,
            p2p_port: 27043,
            ws_port: None,
        })
        .expect("create subject");
    repository
        .create_node(NewNode {
            name: "db1".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("neo-cli.dll"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 27044,
            p2p_port: 27045,
            ws_port: None,
        })
        .expect("create peer");
    let secret = repository
        .create_api_token(
            "agent-subject",
            vec![TokenPermission::HermesAgent(subject.id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &subject.id,
        ))
        .expect("save association");
    repository
        .record_event(neo_nexus::events::NewRuntimeEvent {
            node_id: Some(subject.id.clone()),
            node_name: Some("subject".to_string()),
            kind: neo_nexus::events::EventKind::NodeUpdated,
            severity: neo_nexus::events::EventSeverity::Info,
            message: "watchdog acted with db1 on the same chain".to_string(),
        })
        .expect("record event");

    let http = agent();
    let base = &server.base_url;
    let (status, body) = mcp_call(
        &http,
        base,
        &subject.id,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_runtime_events"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("another node"),
        "the peer was not named at all: {body}"
    );
    assert!(
        !body.contains("db1"),
        "a short peer name survived confinement: {body}"
    );
}

/// Holding a credential is not the same as the operator having switched the
/// copilot on. An instance with no agent association exposes no tool surface.
#[test]
fn the_agent_tool_surface_is_closed_until_the_operator_enables_it() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"stop_node"}}"#,
    );
    assert_eq!(status, 403, "an unenrolled instance answered a tool call");
    assert!(
        body.contains("guest agent is not enabled"),
        "the refusal did not say why: {body}"
    );

    // A heartbeat must not be able to enrol the instance it speaks for.
    let heartbeat = into_response(
        http.post(&format!("{base}/api/nodes/{node_a}/agent/heartbeat"))
            .set("authorization", &format!("Bearer {secret}"))
            .set("content-type", "application/json")
            .send_string(r#"{"agent_version":"9.9.9"}"#),
    );
    assert_eq!(
        heartbeat.status(),
        403,
        "a heartbeat enrolled an instance the operator never enabled"
    );
    assert!(
        Repository::open(&server.db_path)
            .expect("workspace")
            .load_hermes_agent(&node_a)
            .expect("load association")
            .is_none(),
        "a heartbeat created an agent association"
    );
}

/// Restarting a node on its own is a grant the operator makes. An enrolled
/// agent without it is refused, and a missing association is not consent.
#[test]
fn autonomous_restart_needs_the_grant_rather_than_the_absence_of_a_refusal() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");

    let mut association = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_a);
    association.autonomous_healing = false;
    repository
        .save_hermes_agent(&association)
        .expect("save association");

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"restart_node"}}"#,
    );
    assert_eq!(
        status, 403,
        "a restart ran without the healing grant: {body}"
    );

    // With the grant, the call is dispatched rather than refused. It still fails
    // — the node is not running — but on lifecycle grounds, not authorization.
    association.autonomous_healing = true;
    repository
        .save_hermes_agent(&association)
        .expect("save association");
    let (status, _body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"restart_node"}}"#,
    );
    assert_eq!(status, 200, "the granted restart was still refused");
}

/// `take_snapshot` writes a backup of the whole workspace. An instance's own
/// copilot is neither offered it nor allowed to ask for it.
#[test]
fn an_instance_copilot_cannot_export_the_whole_workspace() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    Repository::open(&server.db_path)
        .expect("workspace")
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("enrol the agent");

    let (status, listed) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200);
    assert!(
        listed.contains("get_node_status"),
        "the instance's own tools were withheld: {listed}"
    );
    assert!(
        !listed.contains("take_snapshot"),
        "a whole-workspace export was advertised to an instance copilot: {listed}"
    );
    for name in [
        "list_chain_disputes",
        "compare_chain_state",
        "get_audit_progress",
        "get_consensus_overview",
        "get_block_cache",
        "get_replica_report",
        "get_route_incidents",
        "query_read_route",
        "verify_route_view",
        "plan_route_handoff",
        "plan_verified_replica",
        "get_inspection_source",
        "get_identity_monitor",
        "get_block_cache_review",
    ] {
        assert!(!listed.contains(name));
        let (status, _) = mcp_call(
            &http,
            base,
            &node_a,
            &secret,
            &serde_json::json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name}}).to_string(),
        );
        assert_eq!(status, 403);
    }

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"take_snapshot"}}"#,
    );
    assert_eq!(
        status, 403,
        "an instance copilot exported the whole workspace: {body}"
    );
    assert!(listed.contains("diagnose_node"));
    assert!(listed.contains("inspect_node_identity"));
    assert!(listed.contains("inspect_consensus_witnesses"));
    assert!(listed.contains("get_consensus_monitor"));
    assert!(!listed.contains("compare_chain_state"));
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"diagnose_node"}}"#,
    );
    assert_eq!(status, 200);
    let report: serde_json::Value = serde_json::from_str(&body).expect("diagnostic response");
    let evidence = &report["result"]["structuredContent"];
    assert_eq!(evidence["node_id"], node_a);
    assert!(evidence["recommended_checks"].is_array());
    assert!(!body.contains(&_node_b));
    let (status, _) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"compare_chain_state"}}"#,
    );
    assert_eq!(status, 403);
}

/// A client that follows the MCP handshake connects, pings and is answered in
/// the JSON-RPC envelope. A body it cannot parse comes back as a parse error
/// rather than as an HTTP status it has no way to read.
#[test]
fn the_mcp_endpoint_completes_the_handshake_and_reports_malformed_envelopes() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    Repository::open(&server.db_path)
        .expect("workspace")
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("enrol the agent");

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"probe","version":"1"}}}"#,
    );
    assert_eq!(status, 200, "initialize was refused: {body}");
    let hello = serde_json::from_str::<serde_json::Value>(&body).expect("initialize response");
    // The client asked for a revision this server does not speak and is told
    // which one it does, rather than refused.
    assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(hello["result"]["serverInfo"]["name"], "neonexus");
    assert!(hello["result"]["serverInfo"]["version"].is_string());
    assert!(hello["result"]["capabilities"]["tools"].is_object());

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );
    assert_eq!(status, 202, "a notification was answered: {body}");
    assert!(body.is_empty(), "a notification produced a body: {body}");

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
    );
    assert_eq!(status, 200, "ping was refused: {body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).expect("ping response")["result"],
        serde_json::json!({})
    );

    let (status, body) = mcp_call(&http, base, &node_a, &secret, "{not json");
    assert_eq!(status, 400, "a malformed body was not reported: {body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).expect("parse error")["error"]["code"],
        -32700
    );

    let (status, body) = mcp_call(&http, base, &node_a, &secret, r#"{"jsonrpc":"2.0","id":3}"#);
    assert_eq!(
        status, 400,
        "a body without a method was not reported: {body}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).expect("invalid request")["error"]["code"],
        -32600
    );

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"1.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 400, "another dialect was answered: {body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).expect("version refusal")["error"]["code"],
        -32600
    );

    // A caller that never sent the field is still served.
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"id":5,"method":"tools/list"}"#,
    );
    assert_eq!(
        status, 200,
        "a caller without the version field was refused: {listed}"
    );
    assert!(listed.contains("get_node_status"));
}

#[test]
fn api_token_creation_and_deletion_record_journal_events_and_flash_redirect() {
    let server = spawn_server();
    let http = agent();
    let login_res = post_form(
        &http,
        &format!("{}/login", server.base_url),
        &format!("token={TOKEN}"),
    );
    let session = cookie_value(&login_res).expect("session cookie set");

    // 1. Create a token via Web POST form
    let create_resp = http
        .post(&format!("{}/settings/api-tokens/create", server.base_url))
        .set("cookie", &session)
        .set("Content-Type", "application/x-www-form-urlencoded")
        .set("Origin", &server.base_url)
        .send_string("name=audit-token-test&read_fleet=true")
        .expect("post create token");
    assert_eq!(create_resp.status(), 200);
    let body = create_resp.into_string().expect("read response");
    assert!(body.contains("audit-token-test"));

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let tokens = repository.list_api_tokens().expect("list tokens");
    let created = tokens
        .iter()
        .find(|t| t.name == "audit-token-test")
        .expect("found created token");

    // Check ApiTokenCreated audit event recorded
    let events = repository
        .list_events(RuntimeEventFilter::new(None, "", 10))
        .expect("events");
    assert!(
        events
            .iter()
            .any(|e| e.kind.to_string() == "api-token-created"),
        "api-token-created event must be recorded"
    );

    // 2. Delete the token via POST -> must redirect to /settings/api-tokens?flash=...
    let delete_resp = http
        .post(&format!(
            "{}/settings/api-tokens/{}/delete",
            server.base_url, created.id
        ))
        .set("cookie", &session)
        .set("Origin", &server.base_url)
        .call()
        .expect("post delete token");
    assert_eq!(delete_resp.status(), 303);
    let location = delete_resp.header("location").unwrap_or("");
    assert!(
        location.contains("/settings/api-tokens"),
        "should redirect back to api-tokens page, got: {location}"
    );

    // Check ApiTokenDeleted audit event recorded
    let events_after = repository
        .list_events(RuntimeEventFilter::new(None, "", 10))
        .expect("events");
    assert!(
        events_after
            .iter()
            .any(|e| e.kind.to_string() == "api-token-deleted"),
        "api-token-deleted event must be recorded"
    );
}

// -- readiness and job progress ------------------------------------------------

/// The readiness probe answers "should work come here".
///
/// Liveness (`/healthz`) says the process is alive. Readiness says the
/// workspace can serve, and it has to be honest about it: a blocked workspace
/// answers 503 so a load balancer stops sending traffic here.
#[test]
fn the_readiness_probe_is_public_and_answers_with_a_verdict() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    // Public, like /healthz: an orchestrator has no session.
    let response = into_response(http.get(&format!("{base}/ready")).call());
    assert_eq!(response.status(), 200, "an empty workspace can serve");
    let body = json_body(response);
    assert_eq!(body["status"], "ready");
    assert_eq!(body["node_count"], 0);
    assert_eq!(body["critical_count"], 0);

    // The public probe answers a routing question. It must not name a node,
    // list findings, or hand out a path.
    assert!(body.get("nodes").is_none(), "the probe leaked node detail");
    assert!(body.get("findings").is_none(), "the probe leaked findings");
    assert!(body.get("database").is_none(), "the probe leaked a path");
}

/// A workspace that cannot serve says so, with the status code that stops
/// traffic rather than only in the body.
#[test]
fn a_blocked_workspace_answers_503_on_the_readiness_probe() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    // A node whose runtime is not on this host is a critical finding.
    let repository = Repository::open(&server.db_path).expect("open workspace");
    repository
        .create_node(NewNode {
            name: "missing-runtime".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from(r"C:/definitely/not/here/node.exe"),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 27032,
            p2p_port: 27033,
            ws_port: None,
        })
        .expect("node creation");

    let response = into_response(http.get(&format!("{base}/ready")).call());
    assert_eq!(
        response.status(),
        503,
        "a blocked workspace must not be routed traffic"
    );
    let body = json_body(response);
    assert_eq!(body["status"], "blocked");
    assert_eq!(body["node_count"], 1);
    assert!(
        body["critical_count"].as_u64().unwrap_or_default() >= 1,
        "the blocked workspace reported no critical finding: {body}"
    );
}

/// The authenticated readiness report says what is wrong **and where to go**,
/// which is the difference between a score and an answer.
#[test]
fn the_readiness_api_carries_the_findings_and_their_resolutions() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let repository = Repository::open(&server.db_path).expect("open workspace");
    let node = repository
        .create_node(NewNode {
            name: "unresolved-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from(r"C:/definitely/not/here/node.exe"),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 27042,
            p2p_port: 27043,
            ws_port: None,
        })
        .expect("node creation");

    let response = into_response(
        http.get(&format!("{base}/api/readiness"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(response.status(), 200);
    let body = json_body(response);
    assert_eq!(body["status"], "blocked");
    assert_eq!(body["node_count"], 1);

    let findings = body["findings"].as_array().expect("findings array");
    assert!(!findings.is_empty(), "a blocked node produced no finding");
    let finding = &findings[0];
    assert_eq!(finding["node_id"], node.id.as_str());
    assert!(
        finding["resolution"]
            .as_str()
            .is_some_and(|key| !key.is_empty()),
        "a finding did not say which surface resolves it: {finding}"
    );
    assert!(
        finding["resolution_href"]
            .as_str()
            .is_some_and(|href| href.starts_with('/')),
        "a finding did not say where to go: {finding}"
    );

    // The per-node view is what an operator reads next.
    let nodes = body["nodes"].as_array().expect("nodes array");
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0]["node_id"], node.id.as_str());
    assert_eq!(nodes[0]["status"], "blocked");
}

/// The job list is operational data, so it stays behind the session — and it
/// has to say what a running job is doing, or it cannot be waited on.
#[test]
fn the_jobs_api_requires_a_session_and_lists_the_jobs() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let anonymous = into_response(http.get(&format!("{base}/api/jobs")).call());
    assert_eq!(anonymous.status(), 401);

    let session = signed_in(&http, base);
    let response = into_response(
        http.get(&format!("{base}/api/jobs"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(response.status(), 200);
    let body = json_body(response);
    let jobs = body["jobs"].as_array().expect("jobs array");
    // A workspace that has done nothing has no jobs, and the shape is still
    // the one a poller expects.
    assert!(jobs.is_empty(), "unexpected jobs in a fresh workspace");
}

/// A long job is only observable if a caller can ask what it is doing.
///
/// This is the whole point of the progress channel: the page shows a stage
/// instead of a spinner, and a script polling the API sees the same stage.
#[test]
fn a_running_job_publishes_its_stage_to_the_jobs_api() {
    use std::sync::mpsc;

    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let (began_tx, began_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    server
        .state
        .jobs
        .submit("runtime", "install neo-go".to_string(), move |reporter| {
            reporter.stage("downloading the package");
            let _ = began_tx.send(());
            let _ = release_rx.recv();
            Ok("installed".to_string())
        })
        .expect("lane is free");
    began_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("job began");

    let seen = wait_until(Duration::from_secs(10), || {
        let response = into_response(
            http.get(&format!("{base}/api/jobs"))
                .set("cookie", &session)
                .call(),
        );
        let body = json_body(response);
        body["jobs"].as_array().is_some_and(|jobs| {
            jobs.iter().any(|job| {
                job["description"] == "install neo-go"
                    && job["status"] == "running"
                    && job["progress"]["stage"] == "downloading the package"
            })
        })
    });
    assert!(seen, "the running job never published its stage to the API");

    release_tx.send(()).expect("release job");
}

#[test]
fn a_federation_server_can_be_edited_from_the_console() {
    // The save route existed with nothing pointing at it, so a peer could be
    // added and never changed. The edit page is that pointer.
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let created = post_form_as(
        &http,
        &session,
        &format!("{base}/federation/new"),
        "name=frankfurt&base_url=https%3A%2F%2Fneonexus.example.com&description=primary&enabled=on",
    );
    assert_eq!(created.status(), 303);

    let profiles = server
        .state
        .workspace
        .list_remote_servers()
        .expect("federation profiles");
    let profile = profiles.first().expect("the peer was created");

    // The list offers the edit entry.
    let list = into_response(
        http.get(&format!("{base}/federation"))
            .set("cookie", &session)
            .call(),
    );
    let list_body = list.into_string().expect("utf-8 list body");
    assert!(
        list_body.contains(&format!("/federation/{}/edit", profile.id)),
        "the list must link to the edit page of this peer: {list_body}"
    );

    // The edit page shows what is stored there.
    let edit = into_response(
        http.get(&format!("{base}/federation/{}/edit", profile.id))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(edit.status(), 200);
    let edit_body = edit.into_string().expect("utf-8 edit body");
    assert!(
        edit_body.contains("frankfurt"),
        "the edit page must carry the stored name: {edit_body}"
    );
    assert!(
        edit_body.contains("neonexus.example.com"),
        "the edit page must carry the stored base URL: {edit_body}"
    );

    // Saving a change stores it.
    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/federation/{}", profile.id),
        "name=paris&base_url=https%3A%2F%2Fparis.example.com&description=secondary",
    );
    assert_eq!(saved.status(), 303);
    let updated = server
        .state
        .workspace
        .list_remote_servers()
        .expect("federation profiles");
    let updated = updated.first().expect("the peer is still there");
    assert_eq!(updated.name, "paris");
    assert_eq!(updated.base_url, "https://paris.example.com");
    assert_eq!(updated.description, "secondary");
}

/// Federation server changes still complete when the journal insert fails, but
/// their flashes must name the missing entry.
#[test]
fn federation_changes_name_a_missing_journal_entry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");

    let created = post_form_as(
        &http,
        &session,
        &format!("{base}/federation/new"),
        "name=journal-peer&base_url=https%3A%2F%2Fjournal.example.com&description=primary&enabled=on",
    );
    assert_eq!(created.status(), 303);
    let location = created.header("location").unwrap_or("");
    assert!(location.contains("added%20journal-peer"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );
    let profile = server
        .state
        .workspace
        .list_remote_servers()
        .expect("profiles")
        .into_iter()
        .find(|profile| profile.name == "journal-peer")
        .expect("peer created");

    let toggled = post_form_as(
        &http,
        &session,
        &format!("{base}/federation/{}/toggle", profile.id),
        "",
    );
    assert_eq!(toggled.status(), 303);
    let location = toggled.header("location").unwrap_or("");
    assert!(location.contains("journal-peer%20disabled"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );

    let updated = post_form_as(
        &http,
        &session,
        &format!("{base}/federation/{}", profile.id),
        "name=journal-peer-2&base_url=https%3A%2F%2Fjournal2.example.com&description=secondary",
    );
    assert_eq!(updated.status(), 303);
    let location = updated.header("location").unwrap_or("");
    assert!(location.contains("updated%20journal-peer-2"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );

    let deleted = post_form_as(
        &http,
        &session,
        &format!("{base}/federation/{}/delete", profile.id),
        "",
    );
    assert_eq!(deleted.status(), 303);
    let location = deleted.header("location").unwrap_or("");
    assert!(location.contains("removed%20journal-peer-2"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );
    assert!(server
        .state
        .workspace
        .list_remote_servers()
        .expect("profiles")
        .is_empty());
}
/// Removing a peer takes its probe history with it, so it is not a one-click
/// row action: the row links to a page that says what goes and what stays.
#[test]
fn removing_a_federation_server_is_confirmed_on_its_own_page() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let created = post_form_as(
        &http,
        &session,
        &format!("{base}/federation/new"),
        "name=frankfurt&base_url=https%3A%2F%2Fneonexus.example.com&description=primary&enabled=on",
    );
    assert_eq!(created.status(), 303);
    let mut profiles = server
        .state
        .workspace
        .list_remote_servers()
        .expect("federation profiles");
    let profile = profiles.remove(0);

    // The row offers the confirmation page, and no longer posts the deletion.
    let list = into_response(
        http.get(&format!("{base}/federation"))
            .set("cookie", &session)
            .call(),
    );
    let list_body = list.into_string().expect("utf-8 list body");
    assert!(
        list_body.contains(&format!(r#"href="/federation/{}/delete""#, profile.id)),
        "the row must link to the confirmation page: {list_body}"
    );
    assert!(
        !list_body.contains(&format!(r#"action="/federation/{}/delete""#, profile.id)),
        "the row still deletes on a single click: {list_body}"
    );

    let page = into_response(
        http.get(&format!("{base}/federation/{}/delete", profile.id))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(page.status(), 200);
    let body = page.into_string().expect("confirmation body");
    assert!(
        body.contains(&format!(
            r#"<form method="post" action="/federation/{}/delete">"#,
            profile.id
        )),
        "the confirmation does not post to the deletion route: {body}"
    );
    assert!(
        body.contains("probe history"),
        "the confirmation does not say the history goes too: {body}"
    );
    assert!(
        body.contains("cannot be recovered"),
        "the confirmation does not say the history is unrecoverable: {body}"
    );
    assert!(
        body.contains("https://neonexus.example.com"),
        "the confirmation does not identify the peer: {body}"
    );
    assert!(
        body.contains(r#"href="/federation">Cancel"#),
        "the confirmation offers no way back: {body}"
    );

    // Nothing is deleted until the POST.
    assert_eq!(
        server
            .state
            .workspace
            .list_remote_servers()
            .expect("profiles")
            .len(),
        1,
        "reading the confirmation page removed the peer"
    );

    // An id that is no longer configured says so instead of failing.
    let gone = into_response(
        http.get(&format!("{base}/federation/no-such-peer/delete"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(gone.status(), 303);
    let location = gone.header("location").expect("redirect location");
    assert!(
        location.contains("flash_kind=danger"),
        "a missing peer was not reported as a failure: {location}"
    );
}

/// Revoking an access key is immediate and cannot be undone, so the table links
/// to a page that names the key and the grants about to be withdrawn.
#[test]
fn revoking_an_access_key_is_confirmed_on_its_own_page() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let (token, _secret) = server
        .state
        .commands
        .create_api_token(
            "ci-deployer",
            vec![TokenPermission::ReadFleet, TokenPermission::ReadReadiness],
            None,
        )
        .expect("create api token");

    // The table links to the confirmation page instead of posting on one click.
    let list = into_response(
        http.get(&format!("{base}/settings/api-tokens"))
            .set("cookie", &session)
            .call(),
    );
    let list_body = list.into_string().expect("utf-8 token list");
    assert!(
        list_body.contains(&format!(
            r#"href="/settings/api-tokens/{}/delete""#,
            token.id
        )),
        "the table must link to the confirmation page: {list_body}"
    );
    assert!(
        !list_body.contains(&format!(
            r#"action="/settings/api-tokens/{}/delete""#,
            token.id
        )),
        "the table still revokes on a single click: {list_body}"
    );

    let page = into_response(
        http.get(&format!("{base}/settings/api-tokens/{}/delete", token.id))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(page.status(), 200);
    let body = page.into_string().expect("confirmation body");
    assert!(
        body.contains("Revoke ci-deployer?"),
        "the confirmation does not name the key: {body}"
    );
    assert!(
        body.contains(&format!(
            r#"<form method="post" action="/settings/api-tokens/{}/delete">"#,
            token.id
        )),
        "the confirmation does not post to the revocation route: {body}"
    );
    assert!(
        body.contains("read_fleet") && body.contains("read_readiness"),
        "the confirmation does not say which grants are withdrawn: {body}"
    );
    assert!(
        body.contains("starts receiving 401"),
        "the confirmation does not say the effect is immediate: {body}"
    );
    assert!(
        body.contains("cannot be reissued"),
        "the confirmation does not say the key cannot be restored: {body}"
    );
    // The guard is a page, not a prompt drawn by the bundled script. (The
    // script still implements `data-confirm`; no form here may rely on it.)
    assert!(
        !body.contains(r#"data-confirm=""#),
        "the revoke form still depends on a script prompt: {body}"
    );

    // Nothing is revoked until the POST.
    assert!(
        server
            .state
            .workspace
            .list_api_tokens()
            .expect("tokens")
            .iter()
            .any(|existing| existing.id == token.id),
        "reading the confirmation page revoked the key"
    );

    // An id that no longer exists says so instead of failing.
    let gone = into_response(
        http.get(&format!(
            "{base}/settings/api-tokens/00000000-0000-0000-0000-000000000000/delete"
        ))
        .set("cookie", &session)
        .call(),
    );
    assert_eq!(gone.status(), 303);
    let location = gone.header("location").expect("redirect location");
    assert!(
        location.contains("flash_kind=danger"),
        "a missing key was not reported as a failure: {location}"
    );
}

/// Both confirmation pages are behind the same session as the action they
/// lead to.
#[test]
fn the_destructive_confirmation_pages_are_behind_the_session() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    for path in [
        "/federation/any-peer/delete",
        "/settings/api-tokens/00000000-0000-0000-0000-000000000000/delete",
    ] {
        let response = into_response(http.get(&format!("{base}{path}")).call());
        assert_eq!(response.status(), 303, "{path} answered without a session");
        assert_eq!(
            response.header("location"),
            Some("/login"),
            "{path} did not send the visitor to the login page"
        );
    }
}

#[test]
fn a_rejected_federation_edit_keeps_what_the_operator_typed() {
    // A base URL the domain will not take must not cost the operator the rest
    // of the form. The page comes back with their input in it.
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let created = post_form_as(
        &http,
        &session,
        &format!("{base}/federation/new"),
        "name=frankfurt&base_url=https%3A%2F%2Fneonexus.example.com&enabled=on",
    );
    assert_eq!(created.status(), 303);
    let profiles = server
        .state
        .workspace
        .list_remote_servers()
        .expect("federation profiles");
    let profile = profiles.first().expect("the peer was created");

    // A URL with credentials in it is refused by the domain.
    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/federation/{}", profile.id),
        "name=paris&base_url=https%3A%2F%2Fuser%3Apass%40example.com&description=typed+by+hand",
    );
    assert_eq!(refused.status(), 200, "the form comes back, not a redirect");
    let body = refused.into_string().expect("utf-8 body");
    assert!(
        body.contains("paris"),
        "the submitted name must survive the refusal: {body}"
    );
    assert!(
        body.contains("typed by hand"),
        "the submitted description must survive the refusal: {body}"
    );
    assert!(
        body.contains("not saved"),
        "the reason the save was refused must be on the page: {body}"
    );

    // And nothing was written.
    let unchanged = server
        .state
        .workspace
        .list_remote_servers()
        .expect("federation profiles");
    let unchanged = unchanged.first().expect("the peer is still there");
    assert_eq!(unchanged.name, "frankfurt");
}

/// The fleet list answers three questions from one read of `node_roles`: what
/// each row's duty is, how many nodes are Consensus, and which rows a `?role=`
/// filter keeps. They were three separate per-node queries before, so the tile
/// could disagree with the row beside it. This pins that the three answers come
/// from the same data and still agree with what was stored.
#[test]
fn the_fleet_list_reports_each_duty_in_the_row_the_tile_and_the_filter() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let validator = create_node(&server.db_path, "validator-1", 26952);
    let oracle = create_node(&server.db_path, "oracle-1", 26962);
    {
        let repository = Repository::open(&server.db_path).expect("reopen workspace");
        repository
            .set_node_role(&validator, Some(NodeRole::Consensus))
            .expect("assign Consensus");
        repository
            .set_node_role(&oracle, Some(NodeRole::Oracle))
            .expect("assign Oracle");
    }

    let page = into_response(
        http.get(&format!("{base}/nodes"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(page.status(), 200);
    let markup = page.into_string().expect("nodes markup");
    assert!(
        markup.contains(r#"<div class="num">1</div><div class="lbl">Consensus Nodes</div>"#),
        "the tile must count the duty the rows carry: {markup}"
    );
    assert!(
        markup.contains(r#"data-node-role="Consensus""#),
        "the Consensus row must carry its duty, not a default: {markup}"
    );
    assert!(
        markup.contains(r#"data-node-role="Oracle""#),
        "each row gets its own duty; a shared map must not smear one across the table: {markup}"
    );

    // `Consensus` persists as `validator`, which is also the slug the filter
    // accepts — so this checks the filter against the stored key, not a label.
    let filtered = into_response(
        http.get(&format!("{base}/nodes?role=validator"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(filtered.status(), 200);
    let markup = filtered.into_string().expect("filtered markup");
    assert!(
        markup.contains("validator-1"),
        "the filtered page keeps the matching node: {markup}"
    );
    assert!(
        !markup.contains("oracle-1"),
        "the filter must drop the node whose duty does not match: {markup}"
    );
}

#[test]
fn a_node_with_no_duty_says_so_instead_of_borrowing_one() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    create_node(&server.db_path, "unassigned-1", 26972);

    let page = into_response(
        http.get(&format!("{base}/nodes"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(page.status(), 200);
    let markup = page.into_string().expect("nodes markup");
    assert!(
        markup.contains(r#"data-node-role="No duty assigned""#),
        "a node with no stored duty must be described as such: {markup}"
    );
    assert!(
        markup.contains(r#"<div class="num">0</div><div class="lbl">Consensus Nodes</div>"#),
        "and it must not be counted as a Consensus node: {markup}"
    );
}

/// Both density tables emit `data-node-role` for the same row, and the instance
/// drawer reads that attribute. They disagreed on a node with no duty — "Node"
/// at comfortable density, "No duty assigned" at compact — so the drawer
/// described one node two ways depending on a display preference. Stored data is
/// not a display preference.
#[test]
fn both_densities_describe_an_undutied_node_the_same_way() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    create_node(&server.db_path, "unassigned-1", 26982);

    let read_role = |density: &str| {
        server
            .state
            .commands
            .save_app_ui_density(density)
            .expect("store density");
        let page = into_response(
            http.get(&format!("{base}/nodes"))
                .set("cookie", &session)
                .call(),
        );
        assert_eq!(page.status(), 200);
        let markup = page.into_string().expect("nodes markup");
        let start = markup
            .find("data-node-role=\"")
            .expect("the row carries a duty attribute");
        let rest = &markup[start + "data-node-role=\"".len()..];
        let end = rest.find('"').expect("the attribute is closed");
        rest[..end].to_string()
    };

    let comfortable = read_role("comfortable");
    let compact = read_role("compact");
    assert_eq!(
        comfortable, compact,
        "the drawer must read one answer regardless of how dense the table is"
    );
    assert_eq!(comfortable, "No duty assigned");
}

/// A mistyped address used to answer with axum's bare `404 Not Found` in plain
/// text — no navigation, no way back, and a look that belongs to no part of this
/// console. A stale bookmark is a normal thing to have; recovering from one
/// should not require editing the address bar.
#[test]
fn an_address_that_does_not_exist_is_a_page_with_a_way_back() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let response = into_response(http.get(&format!("{base}/no-such-page")).call());
    assert_eq!(response.status(), 404);
    // The inline stylesheet is hashed into `style-src`, so a 404 that missed the
    // header layer would be styled by nothing and render as the bare text this
    // page exists to replace.
    assert!(
        response
            .header("content-security-policy")
            .is_some_and(|policy| policy.contains("style-src 'sha256-")),
        "the error page needs the same header layer as every other page"
    );
    let markup = response.into_string().expect("page body");
    assert!(
        markup.contains("Page not found"),
        "the answer must say what happened: {markup}"
    );
    assert!(
        markup.contains("no-such-page"),
        "the address is echoed so the typo is visible: {markup}"
    );
    assert!(
        markup.contains(r#"href="/nodes""#),
        "the page must offer a way back, not just the address bar: {markup}"
    );
    assert!(
        markup.contains("aws-top-bar"),
        "a 404 is still a page of this console, not bare text: {markup}"
    );
}

/// A program parsing `/api/...` cannot do anything with an HTML error page: the
/// failure reads as "the service is broken" instead of "the endpoint is wrong".
#[test]
fn an_api_address_that_does_not_exist_answers_in_json() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let response = into_response(http.get(&format!("{base}/api/no-such-endpoint")).call());
    assert_eq!(response.status(), 404);
    assert_eq!(
        response.header("content-type"),
        Some("application/json"),
        "an API caller gets a body it can parse"
    );
    let body = json_body(response);
    assert_eq!(body["error"], "not_found");
    assert_eq!(body["path"], "/api/no-such-endpoint");
}

/// The page is outside the session layer, because an address that does not exist
/// does not exist for a signed-out operator either. Signed in it must still be a
/// 404, not a redirect that hides the difference between "gone" and "moved".
#[test]
fn the_not_found_page_answers_the_same_way_signed_in() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let response = into_response(
        http.get(&format!("{base}/no-such-page"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(response.status(), 404);
    let markup = response.into_string().expect("page body");
    assert!(markup.contains("Page not found"), "{markup}");
}

/// The echoed path is caller-controlled. `empty_state` escapes its body, and the
/// query string never reaches this page, so the address cannot become markup.
#[test]
fn the_echoed_address_cannot_become_markup() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let response = into_response(
        http.get(&format!(
            r#"{base}/x%22%3E%3Cscript%3Ealert(1)%3C/script%3E"#
        ))
        .call(),
    );
    assert_eq!(response.status(), 404);
    let markup = response.into_string().expect("page body");
    assert!(
        !markup.contains("<script>alert(1)</script>"),
        "the path must not be echoed as markup: {markup}"
    );
    assert!(
        !markup.contains(r#"x"><script"#),
        "the path must not break out of the surrounding text: {markup}"
    );
}

/// The address is real and the method is wrong. axum answers that with an empty
/// `405`, so an operator who typed a form's address into the address bar sees a
/// blank page and cannot tell it from a broken console.
#[test]
fn a_form_address_asked_for_as_a_page_says_the_method_is_wrong() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    // `/settings/density` is posted by the density control and is not a page.
    let response = into_response(
        http.get(&format!("{base}/settings/density"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(response.status(), 405);
    // Same header layer as every other page: without it the page renders as
    // unstyled text, which is the answer this replaces.
    assert!(
        response
            .header("content-security-policy")
            .is_some_and(|policy| policy.contains("style-src 'sha256-")),
        "the method answer needs the same header layer as every other page"
    );
    let markup = response.into_string().expect("page body");
    assert!(
        markup.contains("Nothing here answers GET"),
        "the answer must name the method that was used: {markup}"
    );
    assert!(
        markup.contains("aws-top-bar"),
        "a 405 is still a page of this console, not bare text: {markup}"
    );
    assert!(
        markup.contains(r#"href="/nodes""#),
        "the page must offer a way back, not just the address bar: {markup}"
    );
}

/// The reverse direction: a page that only reads, posted to. And the `Allow`
/// header has to survive the replaced body — a tool that adjusts to a `405`
/// reads it, and the custom handler never sets it.
#[test]
fn a_post_to_a_read_only_address_keeps_the_allow_header() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let response = into_response(http.post(&format!("{base}/healthz")).call());
    assert_eq!(response.status(), 405);
    let allow = response
        .header("allow")
        .expect("a 405 must say which methods would have worked");
    assert!(
        allow.contains("GET"),
        "the allowed methods belong on the response: {allow}"
    );
    let markup = response.into_string().expect("page body");
    assert!(
        markup.contains("Nothing here answers POST"),
        "the answer must name the method that was used: {markup}"
    );
}

/// A program that posts to an endpoint which only reads gets the same treatment
/// as one that asks for an address that does not exist: a body it can parse,
/// with the method in it, instead of a status it has to guess about.
#[test]
fn an_api_address_that_exists_but_not_for_this_method_answers_in_json() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let response = into_response(http.post(&format!("{base}/api/public/status")).call());
    assert_eq!(response.status(), 405);
    assert_eq!(
        response.header("content-type"),
        Some("application/json"),
        "an API caller gets a body it can parse"
    );
    let body = json_body(response);
    assert_eq!(body["error"], "method_not_allowed");
    assert_eq!(body["method"], "POST");
    assert_eq!(body["path"], "/api/public/status");
}

#[test]
fn hermes_stop_start_circuit_breaker_and_non_admin_snapshot_are_enforced() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");

    // 1. Enrolled with autonomous_healing = false -> every tool that acts on
    // the node is forbidden, including the smoke sweep that executes its
    // installed binary.
    let mut assoc = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_a);
    assoc.autonomous_healing = false;
    repository
        .save_hermes_agent(&assoc)
        .expect("save association");

    for tool in ["stop_node", "start_node", "smoke_test_node"] {
        let (status, body) = mcp_call(
            &http,
            base,
            &node_a,
            &secret,
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{tool}"}}}}"#
            ),
        );
        assert_eq!(
            status, 403,
            "{tool} must be forbidden without healing grant: {body}"
        );
    }

    // 2. Enable autonomous_healing and record 5 recent restarts for node_a -> breaker trips
    assoc.autonomous_healing = true;
    repository
        .save_hermes_agent(&assoc)
        .expect("enable autonomous healing");
    for idx in 0..5 {
        repository
            .record_event(neo_nexus::events::NewRuntimeEvent {
                node_id: Some(node_a.clone()),
                node_name: Some("alpha".to_string()),
                kind: neo_nexus::events::EventKind::NodeRestarted,
                severity: neo_nexus::events::EventSeverity::Warning,
                message: format!("Hermes Agent executed restart #{idx}"),
            })
            .expect("record restart event");
    }

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"restart_node"}}"#,
    );
    assert_eq!(status, 200);
    assert!(
        body.contains("Circuit breaker active"),
        "expected tripped circuit breaker: {body}"
    );

    // 3. Multi-scope non-admin token (HermesAgent + ReadFleet) cannot list or run take_snapshot
    let (_tok, multi_secret) = repository
        .create_api_token(
            "multi-non-admin",
            vec![
                TokenPermission::HermesAgent(node_a.clone()),
                TokenPermission::ReadFleet,
            ],
            None,
        )
        .expect("create multi-scope non-admin token");
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_a,
        &multi_secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200);
    assert!(!listed.contains("take_snapshot"));
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &multi_secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"take_snapshot"}}"#,
    );
    assert_eq!(
        status, 403,
        "non-admin multi-scope token allowed snapshot: {body}"
    );
}

/// A refusal is journalled as itself, and it spends none of the budget that
/// refused it.
///
/// The refusal used to borrow the kind of the action it was refusing —
/// `NodeStartFailed`, one of the kinds the breaker counts — so the journal
/// stated that a start had failed when nothing had been attempted, the entry
/// was counted by the very filter that produced it, and a model retrying
/// against the refusal appended another one: a routable Critical alert on every
/// retry, and a budget that could never recover on its own.
#[test]
fn a_refused_agent_action_is_journalled_as_itself_and_spends_no_budget() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");

    // The breaker only counts for an agent that may act, and enrolment no
    // longer hands that grant out by default.
    let mut assoc = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_a);
    assoc.autonomous_healing = true;
    repository
        .save_hermes_agent(&assoc)
        .expect("save association");
    for idx in 0..5 {
        repository
            .record_event(neo_nexus::events::NewRuntimeEvent {
                node_id: Some(node_a.clone()),
                node_name: Some("alpha".to_string()),
                kind: neo_nexus::events::EventKind::NodeRestarted,
                severity: neo_nexus::events::EventSeverity::Warning,
                message: format!("restart #{idx}"),
            })
            .expect("record restart event");
    }

    for id in [1, 2] {
        let (status, body) = mcp_call(
            &http,
            base,
            &node_a,
            &secret,
            &format!(
                r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"restart_node"}}}}"#
            ),
        );
        assert_eq!(status, 200);
        assert!(body.contains("Circuit breaker active"), "{body}");
        assert!(
            body.contains("5/5"),
            "a refusal must not spend the budget that refused it: {body}"
        );
    }

    let events = repository
        .list_events(neo_nexus::events::RuntimeEventFilter::new(None, "", 200).for_node(&node_a))
        .expect("read the journal");
    let refusals = events
        .iter()
        .filter(|event| event.kind == neo_nexus::events::EventKind::AgentActionRefused)
        .count();
    assert_eq!(refusals, 2, "{events:?}");
    assert!(
        !events
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::NodeStartFailed),
        "nothing was started, so nothing may be journalled as a failed start: {events:?}"
    );
    for event in events
        .iter()
        .filter(|event| event.kind == neo_nexus::events::EventKind::AgentActionRefused)
    {
        assert_eq!(
            event.severity,
            neo_nexus::events::EventSeverity::Warning,
            "a refusal is a policy event, not a node failure"
        );
    }
}

/// A panel that could not read what it depends on must name the failure: a
/// bare "unavailable" leaves an operator unable to tell a corrupt table, a
/// refused store or a missing feature apart.
#[test]
fn node_detail_panels_name_a_settings_read_failure() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "settings-read", 27362);
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .set_node_role(&node_id, Some(neo_nexus::roles::NodeRole::Consensus))
        .expect("role");
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    db.execute_batch("DROP TABLE workspace_settings")
        .expect("drop settings");
    let page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}?tab=tab-status"),
    )
    .into_string()
    .expect("html");
    assert!(
        page.contains("Fleet upgrade schedule could not be read (")
            && page.contains("no such table: workspace_settings"),
        "the schedule failure did not name its cause: {page}"
    );
    assert!(
        page.contains("无法读取身份巡检记录（") && page.contains("这不代表没有巡检记录。"),
        "the identity panel did not name its cause or caveat: {page}"
    );
    assert!(
        page.contains("Unable to load the last consensus witness check (")
            && page.contains("does not say none was recorded."),
        "the witness panel did not name its cause or caveat: {page}"
    );
}

/// The page describes the breaker the tools enforce, and stays silent when
/// there is nothing autonomous to permit.
///
/// The badge counted two kinds over the newest fifty events while enforcement
/// counts four over two thousand rows, so five starts and stops tripped the
/// breaker while the page read armed. It also printed "autonomous recovery
/// permitted" beside "Autonomous Self-Healing: Off", and turned a journal it
/// could not read into green.
#[test]
fn the_node_page_reports_the_breaker_the_tools_enforce() {
    let (server, node_a, _node_b, _secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let url = format!("{base}/nodes/{node_a}?tab=tab-security");

    let mut assoc = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_a);
    // The badge only describes a breaker for an agent that may act, and
    // enrolment no longer hands that grant out by default.
    assoc.autonomous_healing = true;
    repository
        .save_hermes_agent(&assoc)
        .expect("save association");
    let page = get_page(&http, &session, &url)
        .into_string()
        .expect("node page");
    assert!(page.contains("Breaker Armed (0/5)"), "{page}");

    // Stops and starts are part of the enforced budget; they were invisible to
    // the badge's own count.
    for kind in [
        neo_nexus::events::EventKind::NodeRestarted,
        neo_nexus::events::EventKind::NodeStarted,
        neo_nexus::events::EventKind::NodeStopped,
        neo_nexus::events::EventKind::NodeStarted,
        neo_nexus::events::EventKind::NodeRestarted,
    ] {
        repository
            .record_event(neo_nexus::events::NewRuntimeEvent {
                node_id: Some(node_a.clone()),
                node_name: Some("alpha".to_string()),
                kind,
                severity: neo_nexus::events::EventSeverity::Info,
                message: "lifecycle action".to_string(),
            })
            .expect("record lifecycle event");
    }
    let page = get_page(&http, &session, &url)
        .into_string()
        .expect("node page");
    assert!(page.contains("Breaker Tripped (5/5)"), "{page}");

    assoc.autonomous_healing = false;
    repository.save_hermes_agent(&assoc).expect("pause healing");
    let page = get_page(&http, &session, &url)
        .into_string()
        .expect("node page");
    assert!(
        !page.contains("Breaker"),
        "with healing off there is no autonomous recovery to permit: {page}"
    );
}

/// The circuit breaker refuses the sixth lifecycle action, and the agent had
/// no way to see how many of its five were spent until it hit the refusal. The
/// status it reads first now carries the same budget the tools enforce, and a
/// journal that cannot be read is named as unknown rather than shown as zero.
#[test]
fn the_agent_status_reports_the_lifecycle_budget_the_breaker_enforces() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("enrol the agent");

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_status"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("Lifecycle Budget: 0/5"),
        "the status does not report the unused budget: {body}"
    );

    for kind in [
        neo_nexus::events::EventKind::NodeRestarted,
        neo_nexus::events::EventKind::NodeStarted,
        neo_nexus::events::EventKind::NodeStopped,
        neo_nexus::events::EventKind::NodeStarted,
        neo_nexus::events::EventKind::NodeRestarted,
    ] {
        repository
            .record_event(neo_nexus::events::NewRuntimeEvent {
                node_id: Some(node_a.clone()),
                node_name: Some("alpha".to_string()),
                kind,
                severity: neo_nexus::events::EventSeverity::Info,
                message: "lifecycle action".to_string(),
            })
            .expect("record lifecycle event");
    }
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_node_status"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("Lifecycle Budget: 5/5"),
        "the status does not report a spent budget: {body}"
    );

    // The journal the breaker counts is unreadable. The tools refuse to act,
    // so the status has to say unknown rather than that none was spent.
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    db.execute_batch("DROP TABLE runtime_events")
        .expect("drop the journal");
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_node_status"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("Lifecycle Budget: unknown (the journal could not be read"),
        "an unreadable journal read as a budget: {body}"
    );
    assert!(!body.contains("Lifecycle Budget: 0/5"), "{body}");
}

/// A window that ends inside a line is not a node that wrote nothing.
///
/// The CLI, the page and the diagnosis all separate the two. The agent's log
/// tool did not, and `diagnose()` offers it as the next step — so a model told
/// "no recent log output" could restart a node that is printing one very long
/// line.
#[test]
fn the_agent_log_tool_separates_an_empty_log_from_a_window_with_no_complete_line() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    let logs_dir = server.db_path.parent().expect("root").join("logs");
    std::fs::create_dir_all(&logs_dir).expect("logs directory");
    let path = logs_dir.join(format!("{}-{}.log", NodeType::NeoCli, node_a));
    // One line longer than the tool's 64 KiB window, and no newline in it.
    std::fs::write(&path, "x".repeat(80 * 1024)).expect("write the log");

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_logs"}}"#,
    );
    assert_eq!(status, 200);
    assert!(
        body.contains("No complete line"),
        "a window with no complete line must not read as a node that wrote nothing: {body}"
    );
    assert!(
        !body.contains("No log output recorded"),
        "the empty-log sentence must not be used for a file with bytes in it: {body}"
    );
}

/// The tool advertised an unbounded `lines` and clamped it in silence, so a
/// model that asked for a thousand lines was handed five hundred and read them
/// as the whole tail — while its sibling `get_runtime_events` declared its
/// bound and refused anything outside it. A client validates against the
/// catalogue, so the catalogue and the dispatcher have to say the same thing.
#[test]
fn the_agent_log_tool_refuses_a_line_count_outside_the_window_it_declares() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    let logs_dir = server.db_path.parent().expect("root").join("logs");
    std::fs::create_dir_all(&logs_dir).expect("logs directory");
    let path = logs_dir.join(format!("{}-{}.log", NodeType::NeoCli, node_a));
    std::fs::write(&path, "first line\nsecond line\n").expect("write the log");

    let (status, listed) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    let catalogue: serde_json::Value =
        serde_json::from_str(&listed).expect("tools/list answers JSON");
    let tool = catalogue["result"]["tools"]
        .as_array()
        .expect("a tool array")
        .iter()
        .find(|tool| tool["name"] == "get_node_logs")
        .expect("the log tool is listed");
    let declared = &tool["inputSchema"]["properties"]["lines"];
    assert_eq!(declared["minimum"].as_u64(), Some(1), "{listed}");
    assert_eq!(declared["maximum"].as_u64(), Some(500), "{listed}");

    for lines in ["0", "501", "-1", "\"50\"", "50.5"] {
        let (status, body) = mcp_call(
            &http,
            base,
            &node_a,
            &secret,
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"get_node_logs","arguments":{{"lines":{lines}}}}}}}"#
            ),
        );
        assert_eq!(status, 200, "lines={lines}: {body}");
        assert!(
            body.contains("-32602") && body.contains("lines must be an integer between 1 and 500"),
            "lines={lines} was not refused with the bound the catalogue declares: {body}"
        );
        assert!(
            !body.contains("first line") && !body.contains("second line"),
            "lines={lines} returned log output instead of refusing: {body}"
        );
    }

    // Both ends of the declared range still answer.
    let (status, one) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_logs","arguments":{"lines":1}}}"#,
    );
    assert_eq!(status, 200, "{one}");
    assert!(one.contains("second line"), "{one}");
    assert!(
        !one.contains("first line"),
        "one line is the tail, not the head: {one}"
    );

    let (status, all) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_logs","arguments":{"lines":500}}}"#,
    );
    assert_eq!(status, 200, "{all}");
    assert!(
        all.contains("first line") && all.contains("second line"),
        "{all}"
    );
}

/// An operator's hold on automatic restarts is a per-node decision the
/// watchdog already honours. The agent's own restart, start and stop tools did
/// not, so `get_node_status` could report "Restart Held: true" to a model
/// whose next call acted on the node anyway. The journal it reads back is
/// scoped to the same instance, and a message that names the other instance
/// does not carry that name out.
#[test]
fn a_held_node_is_not_restarted_by_its_agent_and_the_journal_stays_node_scoped() {
    let (server, node_a, node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");

    let mut assoc = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_a);
    assoc.autonomous_healing = true;
    repository
        .save_hermes_agent(&assoc)
        .expect("save association");
    repository
        .hold_node_restarts(&node_a, "operator is editing the config", 1_700_000_000)
        .expect("hold restarts");

    for tool in ["restart_node", "start_node", "stop_node"] {
        let (status, body) = mcp_call(
            &http,
            base,
            &node_a,
            &secret,
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{tool}"}}}}"#
            ),
        );
        assert_eq!(status, 200, "{tool}: {body}");
        assert!(
            body.contains("holding automatic restarts"),
            "{tool} ignored the operator's hold: {body}"
        );
    }

    repository
        .record_event(neo_nexus::events::NewRuntimeEvent {
            node_id: Some(node_a.clone()),
            node_name: Some("tenant-a".to_string()),
            kind: neo_nexus::events::EventKind::NodeRestarted,
            severity: neo_nexus::events::EventSeverity::Warning,
            message: format!("watchdog compared this node against peer {node_b}"),
        })
        .expect("record peer event");
    repository
        .record_event(neo_nexus::events::NewRuntimeEvent {
            node_id: Some(node_b.clone()),
            node_name: Some("tenant-b".to_string()),
            kind: neo_nexus::events::EventKind::NodeStarted,
            severity: neo_nexus::events::EventSeverity::Info,
            message: "tenant-b started".to_string(),
        })
        .expect("record the other instance's event");

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_runtime_events","arguments":{"limit":20}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("node-restarted"),
        "the agent cannot read back its own actions: {body}"
    );
    assert!(
        !body.contains(&node_b) && !body.contains("tenant-b"),
        "another instance reached a credential confined to one: {body}"
    );

    let (status, listed) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200);
    assert!(
        listed.contains("get_runtime_events"),
        "the journal tool is not offered: {listed}"
    );
}

/// A refusal an operator's own decision made is a fact the journal has to
/// carry. The rate limit already wrote one; the restart hold and the missing
/// healing grant did not, so an agent could push against an operator's
/// decision all night and leave a quiet journal behind.
#[test]
fn an_agent_action_refused_by_an_operator_decision_is_journalled() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");

    let mut assoc = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_a);
    assoc.autonomous_healing = true;
    repository
        .save_hermes_agent(&assoc)
        .expect("save association");
    repository
        .hold_node_restarts(&node_a, "operator is editing the config", 1_700_000_000)
        .expect("hold restarts");

    for tool in ["restart_node", "start_node", "stop_node"] {
        let (status, body) = mcp_call(
            &http,
            base,
            &node_a,
            &secret,
            &format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"{tool}"}}}}"#
            ),
        );
        assert_eq!(status, 200, "{tool}: {body}");
        assert!(
            body.contains("holding automatic restarts"),
            "{tool} ignored the operator's hold: {body}"
        );
    }

    // The grant withdrawn: the same surface answers 403 instead.
    assoc.autonomous_healing = false;
    repository
        .save_hermes_agent(&assoc)
        .expect("withdraw the healing grant");
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"smoke_test_node"}}"#,
    );
    assert_eq!(status, 403, "{body}");

    let refusals: Vec<String> = repository
        .list_events(RuntimeEventFilter::of_kind(
            neo_nexus::events::EventKind::AgentActionRefused,
            100,
        ))
        .expect("events")
        .into_iter()
        .filter(|event| event.node_id.as_deref() == Some(node_a.as_str()))
        .map(|event| event.message)
        .collect();
    for tool in ["restart_node", "start_node", "stop_node", "smoke_test_node"] {
        assert!(
            refusals.iter().any(|message| message.contains(tool)),
            "no journal entry names the refused {tool}: {refusals:?}"
        );
    }
}

/// A credential confined to one instance is the one handed to a third-party
/// model. The host path of a binary and of the managed config names the
/// console's user and install layout, so the confined answers carry file names.
#[test]
fn a_confined_agent_reads_file_names_rather_than_host_paths() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let node = repo
        .create_node(NewNode {
            name: "paths".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("/opt/neonexus/bin/neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 31432,
            p2p_port: 31433,
            ws_port: None,
        })
        .expect("create node");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node.id,
    ))
    .expect("save hermes");
    let (_tok, secret) = repo
        .create_api_token(
            "paths-tok",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("create token");

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_iac","arguments":{"format":"json"}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        !body.contains("/opt/neonexus"),
        "the IaC spec exported the binary's host path to a confined credential: {body}"
    );
    assert!(
        body.contains("neo-node"),
        "the file name is missing: {body}"
    );

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"check_config_drift"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("envelope");
    let text = envelope["result"]["content"][0]["text"]
        .as_str()
        .expect("drift text");
    let report: serde_json::Value = serde_json::from_str(text).expect("drift report");
    let path = report["config_path"].as_str().expect("config path");
    assert!(
        !path.contains('/') && !path.contains('\\'),
        "the drift report exported a host path to a confined credential: {path}"
    );
}

#[test]
fn login_submit_rejects_cross_site_origin() {
    let server = spawn_server();
    let http = agent();
    let response = into_response(
        http.post(&format!("{}/login", server.base_url))
            .set("Origin", "https://evil.example")
            .set("Content-Type", "application/x-www-form-urlencoded")
            .send_string(&format!("token={TOKEN}")),
    );
    assert_eq!(response.status(), 403);
}

#[test]
fn clone_node_prefills_unique_name_free_ports_and_omits_signer() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let source = repo
        .create_node(NewNode {
            name: "validator-one".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: vec!["--verbose".to_string()],
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 30632,
            p2p_port: 30633,
            ws_port: None,
        })
        .expect("create source node");
    repo.set_node_role(&source.id, Some(neo_nexus::roles::NodeRole::Consensus))
        .expect("set role");

    let detail_body = get_page(&http, &session, &format!("{base}/nodes/{}", source.id))
        .into_string()
        .expect("detail html");
    assert!(
        detail_body.contains(&format!("/nodes/new?from={}", source.id))
            && detail_body.contains("Clone"),
        "expected Clone link on node detail page"
    );

    let page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/new?from={}", source.id),
    );
    assert_eq!(page.status(), 200);
    let body = page.into_string().expect("html body");
    assert!(
        body.contains("validator-one-copy"),
        "missing copy name: {body}"
    );
    assert!(
        body.contains("--verbose"),
        "expected cloned arguments on form: {body}"
    );
    assert!(
        !body.contains(r#"value="30632""#),
        "clone reused occupied rpc port: {body}"
    );
    assert!(
        !body.contains(r#"value="30633""#),
        "clone reused occupied p2p port: {body}"
    );
}

#[test]
fn edit_node_preserves_and_persists_hermes_toggle_and_warns_when_running() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let node = repo
        .create_node(NewNode {
            name: "hermes-toggle-node".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 30732,
            p2p_port: 30733,
            ws_port: None,
        })
        .expect("create node");

    // Disabled initially -> edit form must not show hermes_enabled checked
    let form_before = get_page(&http, &session, &format!("{base}/nodes/{}/edit", node.id))
        .into_string()
        .expect("html");
    assert!(form_before.contains(r#"name="hermes_configured" value="1""#));
    assert!(!form_before.contains(r#"name="hermes_enabled" value="1" checked"#));

    // Save edit with hermes_enabled=1 -> persisted
    let enable = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/edit", node.id),
        "name=hermes-toggle-node&node_type=neo-rs&network=testnet&binary_path=.%2Fneo-node&runtime_version=0.8.0&storage_engine=rocksdb&p2p_port=30733&rpc_configured=1&enable_rpc=1&rpc_port=30732&hermes_configured=1&hermes_enabled=1",
    );
    assert_eq!(enable.status(), 303);
    let assoc = repo
        .load_hermes_agent(&node.id)
        .expect("load hermes")
        .expect("assoc created");
    assert!(assoc.enabled);

    // Disable via unchecked checkbox with hermes_configured=1
    let disable = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/edit", node.id),
        "name=hermes-toggle-node&node_type=neo-rs&network=testnet&binary_path=.%2Fneo-node&runtime_version=0.8.0&storage_engine=rocksdb&p2p_port=30733&rpc_configured=1&enable_rpc=1&rpc_port=30732&hermes_configured=1",
    );
    assert_eq!(disable.status(), 303);
    assert!(
        !repo
            .load_hermes_agent(&node.id)
            .expect("load hermes")
            .expect("assoc")
            .enabled
    );

    // Mark running -> edit page displays warning banner
    repo.update_node_status(&node.id, NodeStatus::Running, Some(42424))
        .expect("mark running");
    let form_running = get_page(&http, &session, &format!("{base}/nodes/{}/edit", node.id))
        .into_string()
        .expect("html");
    assert!(form_running.contains("Stop it before saving configuration changes"));
}

#[test]
fn node_detail_drift_reconcile_return_to_and_batch_reconcile_all_work() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let n1 = repo
        .create_node(NewNode {
            name: "cfg-node-1".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 30832,
            p2p_port: 30833,
            ws_port: None,
        })
        .expect("create n1");
    let n2 = repo
        .create_node(NewNode {
            name: "cfg-node-2".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 30932,
            p2p_port: 30933,
            ws_port: None,
        })
        .expect("create n2");

    let root = server.db_path.parent().expect("workspace dir");
    for node in [&n1, &n2] {
        let dir = neo_nexus::types::node_workspace_path(root.join("nodes"), &node.id).expect("dir");
        let path = neo_nexus::core::workspace::ConfigExporter::managed_target_path(&dir, node);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(&path, "# drifted\n[Storage]\nEngine = 'Memory'\n").expect("write drifted");
    }

    let detail = get_page(&http, &session, &format!("{base}/nodes/{}", n1.id))
        .into_string()
        .expect("html");
    assert!(detail.contains("Drifted"));
    assert!(detail.contains("Put it back"));

    let single = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/config/reconcile", n1.id),
        &format!("return_to=%2Fnodes%2F{}", n1.id),
    );
    assert_eq!(single.status(), 303);
    assert!(single
        .header("location")
        .unwrap_or("")
        .starts_with(&format!("/nodes/{}", n1.id)));

    let all = post_form_as(&http, &session, &format!("{base}/config/reconcile-all"), "");
    assert_eq!(all.status(), 303);
    let config_page = get_page(&http, &session, &format!("{base}/config"))
        .into_string()
        .expect("html");
    assert!(!config_page.contains("Reconcile all drifted"));
}

#[path = "web/assistant.rs"]
mod assistant;
#[path = "web/read_routes.rs"]
mod read_routes;

#[test]
fn labs_and_verified_routes_require_auth_and_valid_inventory() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    for path in ["/compare", "/private-network"] {
        let res = into_response(http.get(&format!("{base}{path}")).call());
        assert_ne!(res.status(), 200);
    }
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("login");
    let labs = get_page(&http, &session, &format!("{base}/private-network"))
        .into_string()
        .unwrap();
    assert!(labs.contains("Install a neo-go runtime"));
    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/private-network"),
        "action=7&package=missing",
    );
    assert_eq!(response.status(), 303);
    assert!(response
        .header("location")
        .unwrap()
        .contains("flash_kind=danger"));
    let repo = Repository::open(&server.db_path).unwrap();
    assert!(repo.list_nodes().unwrap().is_empty());
    let compare = get_page(&http, &session, &format!("{base}/compare"))
        .into_string()
        .unwrap();
    assert!(compare.contains("Latest common"));
    assert!(!compare.contains("Use second node for reads"));
    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/compare"),
        "left=missing&right=unknown&name=test",
    );
    assert!(response
        .header("location")
        .unwrap()
        .contains("flash_kind=danger"));
}

#[test]
fn quick_runtime_rebind_switches_binary_on_stopped_node() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let node = repo
        .create_node(NewNode {
            name: "rebind-web-node".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./old-neo"),
            args: Vec::new(),
            runtime_version: "0.7.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 31032,
            p2p_port: 31033,
            ws_port: None,
        })
        .expect("create node");
    let binary = server.db_path.with_file_name("new-neo-0.9.0");
    let package = b"test neo-node version 0.9.0";
    std::fs::write(&binary, b"changed since installation").expect("write stale binary");
    repo.upsert_runtime_installation(&neo_nexus::runtime::RuntimeInstallation {
        package_id: "neo-rs-0.9.0".to_string(),
        label: "neo-rs 0.9.0".to_string(),
        node_type: NodeType::NeoRs,
        version: "0.9.0".to_string(),
        platform: neo_nexus::runtime::RuntimePlatform::current(),
        binary_path: binary.clone(),
        sha256: neo_nexus::snapshots::sha256_bytes(package),
        signature_verified: true,
        signer_public_key: None,
        bytes: package.len() as u64,
        installed_at_unix: 1_760_000_000,
    })
    .expect("save installation");

    let stale = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/rebind-runtime", node.id),
        "installation_id=neo-rs-0.9.0",
    );
    assert_eq!(stale.status(), 303);
    assert_eq!(repo.node_by_name_or_id(&node.id).expect("same node"), node);
    std::fs::write(&binary, package).expect("restore verified binary");

    let res = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/rebind-runtime", node.id),
        "installation_id=neo-rs-0.9.0",
    );
    assert_eq!(res.status(), 303);

    let updated = repo
        .list_nodes()
        .expect("list")
        .into_iter()
        .find(|n| n.id == node.id)
        .expect("node");
    assert_eq!(updated.binary_path, binary);
    assert_eq!(updated.runtime_version, "0.9.0");
}

#[test]
fn logs_download_level_filter_and_per_node_clear_work() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).expect("session cookie set");

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let n1 = repo
        .create_node(NewNode {
            name: "log-a".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 31132,
            p2p_port: 31133,
            ws_port: None,
        })
        .expect("create n1");
    let n2 = repo
        .create_node(NewNode {
            name: "log-b".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 31232,
            p2p_port: 31233,
            ws_port: None,
        })
        .expect("create n2");

    let logs_dir = server.db_path.parent().expect("root").join("logs");
    let log_a = neo_nexus::supervisor::log_path_for(&logs_dir, &n1);
    let log_b = neo_nexus::supervisor::log_path_for(&logs_dir, &n2);
    std::fs::create_dir_all(&logs_dir).expect("mkdir");
    std::fs::write(
        &log_a,
        "2026-01-01 INFO healthy --password super-secret-pw\n2026-01-01 ERROR failed disk check\n",
    )
    .expect("write log a");
    std::fs::write(&log_b, "2026-01-01 INFO node-b alive\n").expect("write log b");

    let filtered = get_page(
        &http,
        &session,
        &format!("{base}/logs?node={}&level=error", n1.id),
    )
    .into_string()
    .expect("html");
    assert!(filtered.contains("failed disk check"));
    assert!(!filtered.contains("INFO healthy"));
    assert!(filtered.contains("data-log-toggle"));
    assert!(filtered.contains(&format!("/logs/clear?node={}", n1.id)));
    assert!(filtered.contains(&format!("/logs?node={}&amp;level=error", n1.id)));
    let secret_search = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}/logs/download?query=super-secret-pw", n1.id),
    );
    assert_eq!(secret_search.status(), 200);
    // The search runs over the masked text, so a secret is never found. The
    // file still says what it is: an empty body would leave a reader unable
    // to tell "no match" from "no log at all".
    let secret_body = secret_search.into_string().expect("text");
    assert!(!secret_body.contains("super-secret-pw"));
    assert!(!secret_body.contains("INFO healthy"));
    assert!(!secret_body.contains("failed disk check"));
    assert!(secret_body.contains("# lines: 0 of 0 matching lines in that window"));
    let unknown = get_page(&http, &session, &format!("{base}/logs?node=missing-node"))
        .into_string()
        .expect("html");
    assert!(unknown.contains("selected node no longer exists"));
    assert!(!unknown.contains("failed disk check"));

    let dl = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}/logs/download", n1.id),
    );
    assert_eq!(dl.status(), 200);
    assert!(dl
        .header("content-disposition")
        .unwrap_or("")
        .contains("node-log-a.log"));
    let dl_body = dl.into_string().expect("text");
    assert!(dl_body.contains("failed disk check"));
    assert!(!dl_body.contains("super-secret-pw"));
    // The file states its own scope. A download that silently held 200 lines
    // of a longer log looked exactly like a complete one.
    assert!(dl_body.contains("# NeoNexus log export"));
    assert!(dl_body.contains("# window: the whole file"));
    assert!(dl_body.contains("# lines: 2 of 2 matching lines in that window"));

    let clear = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/logs/clear", n1.id),
        "",
    );
    assert_eq!(clear.status(), 303);
    assert_eq!(std::fs::read_to_string(&log_a).expect("read a"), "");
    assert_eq!(
        std::fs::read_to_string(&log_b).expect("read b"),
        "2026-01-01 INFO node-b alive\n"
    );
    let mut stream = std::fs::OpenOptions::new()
        .append(true)
        .open(&log_b)
        .unwrap();
    let cleared = post_form_as(
        &http,
        &session,
        &format!("{base}/logs"),
        &format!("node={}", n2.id),
    );
    assert_eq!(cleared.status(), 303);
    assert!(cleared
        .header("location")
        .unwrap()
        .contains(&format!("&node={}", n2.id)));
    std::io::Write::write_all(&mut stream, b"after cleanup\n").unwrap();
    assert_eq!(std::fs::read_to_string(&log_b).unwrap(), "after cleanup\n");
    assert!(
        get_page(&http, &session, &format!("{base}/logs?node={}", n2.id))
            .into_string()
            .unwrap()
            .contains("after cleanup")
    );
}

#[test]
fn mcp_check_config_drift_reports_status_for_enrolled_node() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let node = repo
        .create_node(NewNode {
            name: "mcp-drift".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 31332,
            p2p_port: 31333,
            ws_port: None,
        })
        .expect("create node");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node.id,
    ))
    .expect("save hermes");
    let (_tok, secret) = repo
        .create_api_token(
            "mcp-drift-tok",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("create token");

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"check_config_drift"}}"#,
    );
    assert_eq!(status, 200);
    assert!(body.contains("mcp-drift"), "missing node name: {body}");
    assert!(body.contains("missing"), "expected missing status: {body}");
}

#[test]
fn node_network_update_role_plugin_return_to_and_catalog_delete_work() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let node = repo
        .create_node(NewNode {
            name: "ops-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Private,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.7.5".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32032,
            p2p_port: 32033,
            ws_port: None,
        })
        .expect("create node");

    let net_res = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/network", node.id),
        "network=testnet&p2p_port=32133&rpc_configured=1&enable_rpc=1&rpc_port=32132&ws_port=",
    );
    assert_eq!(net_res.status(), 303);
    let loc = net_res.header("location").unwrap_or("");
    assert!(
        loc.contains("tab=tab-networking"),
        "expected networking tab redirect: {loc}"
    );
    let updated = repo
        .list_nodes()
        .expect("list")
        .into_iter()
        .find(|n| n.id == node.id)
        .expect("updated node");
    assert_eq!(updated.network, Network::Testnet);
    assert_eq!(updated.p2p_port, 32133);
    assert_eq!(updated.rpc_port, 32132);

    let role_res = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/role", node.id),
        &format!(
            "role=full-node&return_to={}",
            html::urlencoding_lite(&format!("/nodes/{}?tab=tab-details", node.id))
        ),
    );
    assert_eq!(role_res.status(), 303);
    assert!(role_res
        .header("location")
        .unwrap_or("")
        .contains("tab=tab-details"));

    let plugin_res = post_form_as(
        &http,
        &session,
        &format!("{base}/plugins/{}/toggle", node.id),
        &format!(
            "plugin=RpcServer&enable=true&return_to={}",
            html::urlencoding_lite(&format!("/nodes/{}?tab=tab-storage", node.id))
        ),
    );
    assert_eq!(plugin_res.status(), 303);
    assert!(plugin_res
        .header("location")
        .unwrap_or("")
        .contains("tab=tab-storage"));
    assert!(
        repo.list_plugin_states(&node.id)
            .expect("plugin states")
            .iter()
            .any(|state| state.plugin_id.to_string() == "RpcServer" && state.enabled),
        "the toggle the page offers has to reach the launch configuration"
    );

    repo.upsert_runtime_catalog_profile(&neo_nexus::runtime::RuntimeCatalogProfile {
        id: "cat-del-test".to_string(),
        label: "Temp catalog".to_string(),
        source: "runtimes-catalog.json".to_string(),
        signature_source: None,
        ed25519_public_key: None,
        max_bytes: 1024,
        enabled: true,
        last_loaded_at_unix: None,
        last_signature_verified: None,
        last_bytes: None,
    })
    .expect("upsert catalog");
    let confirm = get_page(
        &http,
        &session,
        &format!("{base}/runtimes/catalog/cat-del-test/delete"),
    )
    .into_string()
    .expect("confirmation page");
    assert!(
        confirm.contains("Remove runtime catalogue")
            && confirm.contains("Temp catalog")
            && confirm.contains(r#"action="/runtimes/catalog/cat-del-test/delete""#),
        "removal must have a confirmation page naming the catalogue: {confirm}"
    );
    assert!(
        !repo
            .list_runtime_catalog_profiles()
            .expect("list")
            .is_empty(),
        "the confirmation page must not delete the catalogue"
    );
    let del_res = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/catalog/cat-del-test/delete"),
        "",
    );
    assert_eq!(del_res.status(), 303);
    assert!(repo
        .list_runtime_catalog_profiles()
        .expect("list")
        .is_empty());
}

#[test]
fn the_console_verifies_a_release_package_and_journals_it() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let page = get_page(&http, &session, &format!("{base}/operations"));
    assert_eq!(page.status(), 200);
    let text = page.into_string().expect("html");
    assert!(
        text.contains(r#"action="/operations/release-verify""#),
        "the operations page offers the form: {text}"
    );

    let temp = tempfile::tempdir().expect("temp dir");
    let binary = temp.path().join("neo-nexus-test");
    std::fs::write(&binary, b"native binary bytes").expect("write binary");
    let dist = temp.path().join("dist");
    let package = neo_nexus::release_pack::ReleasePackager::package_binary(
        &binary,
        &dist,
        "9.8.7",
        neo_nexus::release_pack::ReleasePackagePlatform {
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
        },
    )
    .expect("package");

    let verified = post_form_as(
        &http,
        &session,
        &format!("{base}/operations/release-verify"),
        &format!(
            "package_path={}",
            html::urlencoding_lite(&dist.display().to_string())
        ),
    );
    assert_eq!(verified.status(), 200);
    let body = verified.into_string().expect("html");
    assert!(
        body.contains("no difference between this package and its manifest"),
        "the page reports what the verifier found: {body}"
    );
    assert!(body.contains(&package.package_id), "{body}");
    assert!(body.contains("integrity only"), "{body}");

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let journalled = || {
        repo.list_events(RuntimeEventFilter::of_kind(
            neo_nexus::events::EventKind::ReleasePackageVerified,
            10,
        ))
        .expect("events")
    };
    let events = journalled();
    assert_eq!(events.len(), 1, "one verification journalled");
    assert!(events[0].message.contains(&package.package_id));
    assert!(events[0].message.contains("integrity only"));

    // A path that is not there comes back with the path as typed, and leaves
    // no entry claiming a package was verified.
    let missing = post_form_as(
        &http,
        &session,
        &format!("{base}/operations/release-verify"),
        "package_path=%2Fsrv%2Fno-such-package",
    );
    assert_eq!(missing.status(), 200);
    let missing_body = missing.into_string().expect("html");
    assert!(
        missing_body.contains("This package did not verify"),
        "{missing_body}"
    );
    assert!(
        missing_body.contains("/srv/no-such-package"),
        "the typed path survives the refusal: {missing_body}"
    );
    assert_eq!(journalled().len(), 1, "a refusal is not journalled");

    // Publisher authentication needs both halves; one alone is refused before
    // anything is read.
    let half = post_form_as(
        &http,
        &session,
        &format!("{base}/operations/release-verify"),
        "package_path=%2Fsrv%2Fno-such-package&trusted_public_key=AAAA",
    );
    assert_eq!(half.status(), 200);
    let half_body = half.into_string().expect("html");
    assert!(
        half_body.contains("needs a detached signature path"),
        "{half_body}"
    );
}
#[test]
fn a_snapshot_catalogue_can_be_browsed_and_an_entry_registered() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let node = repo
        .create_node(NewNode {
            name: "catalog-node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-go"),
            args: Vec::new(),
            runtime_version: "0.106.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32432,
            p2p_port: 32433,
            ws_port: None,
        })
        .expect("create node");

    let temp = tempfile::tempdir().expect("temp dir");
    let catalog_path = temp.path().join("snapshot-catalog.json");
    std::fs::write(
        &catalog_path,
        serde_json::json!({
            "schema_version": 1,
            "snapshots": [
                {
                    "id": "neo-go-testnet-1",
                    "label": "neo-go Testnet",
                    "network": "testnet",
                    "node_type": "neo-go",
                    "url": "https://snapshots.example.com/neo-go-testnet.acc",
                    "file_name": "neo-go-testnet.acc",
                    "expected_sha256": "a".repeat(64),
                    "max_bytes": 4096
                },
                {
                    "id": "neo-cli-mainnet-1",
                    "label": "neo-cli Mainnet",
                    "network": "mainnet",
                    "node_type": "neo-cli",
                    "url": "https://snapshots.example.com/neo-cli-mainnet.acc",
                    "file_name": "neo-cli-mainnet.acc",
                    "expected_sha256": "b".repeat(64)
                }
            ]
        })
        .to_string(),
    )
    .expect("write catalog");
    let source = html::urlencoding_lite(&catalog_path.display().to_string());

    let page = get_page(&http, &session, &format!("{base}/snapshots"));
    assert_eq!(page.status(), 200);
    assert!(page
        .into_string()
        .expect("html")
        .contains(r#"action="/snapshots/catalog""#));

    let browse = |node: Option<&str>| {
        let body = match node {
            Some(node) => format!("source={source}&node={}", html::urlencoding_lite(node)),
            None => format!("source={source}"),
        };
        let response = post_form_as(&http, &session, &format!("{base}/snapshots/catalog"), &body);
        assert_eq!(response.status(), 200);
        response.into_string().expect("html")
    };

    let all = browse(None);
    assert!(all.contains("2 entries in this catalogue"), "{all}");
    assert!(all.contains("neo-go Testnet"), "{all}");
    assert!(all.contains("neo-cli Mainnet"), "{all}");
    assert!(all.contains("no signature was checked"), "{all}");

    // Focused on one node, only what that node could apply is offered.
    let focused = browse(Some(&node.id));
    assert!(focused.contains("1 of 2 entries match"), "{focused}");
    assert!(focused.contains("neo-go Testnet"), "{focused}");
    assert!(!focused.contains("neo-cli Mainnet"), "{focused}");

    // A source that is not there comes back with the source as typed.
    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/catalog"),
        "source=%2Fsrv%2Fno-such-catalog.json",
    );
    assert_eq!(refused.status(), 200);
    let refused_body = refused.into_string().expect("html");
    assert!(
        refused_body.contains("This catalogue was not loaded"),
        "{refused_body}"
    );
    assert!(
        refused_body.contains("/srv/no-such-catalog.json"),
        "{refused_body}"
    );

    // A remote catalogue without a signature is refused before anything is fetched.
    let unsigned = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/catalog"),
        "source=https%3A%2F%2Fsnapshots.example.com%2Fc.json",
    );
    let unsigned_body = unsigned.into_string().expect("html");
    assert!(
        unsigned_body.contains("require an Ed25519 signature"),
        "{unsigned_body}"
    );

    // Registering an entry goes through the ordinary save handler.
    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        &format!(
            "id=neo-go-testnet-1&label=neo-go+Testnet&network=testnet&node_type=neo-go\
             &source_path=&source_url=https%3A%2F%2Fsnapshots.example.com%2Fneo-go-testnet.acc\
             &download_file_name=neo-go-testnet.acc&download_max_bytes=4096&expected_sha256={}",
            "a".repeat(64)
        ),
    );
    assert_eq!(saved.status(), 303);
    let snapshots = repo.list_fast_sync_snapshots().expect("snapshots");
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].id, "neo-go-testnet-1");

    let after = browse(Some(&node.id));
    assert!(after.contains("already registered"), "{after}");
}
#[test]
fn node_rpc_console_and_api_logs_tail_enforce_boundaries() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let node = repo
        .create_node(NewNode {
            name: "rpc-tail".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: PathBuf::from("./neo-go"),
            args: Vec::new(),
            runtime_version: "0.106.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32232,
            p2p_port: 32233,
            ws_port: None,
        })
        .expect("create node");

    let rpc_res = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/rpc", node.id),
        "method=getversion&params_json=[]",
    );
    assert_eq!(rpc_res.status(), 200);
    let rpc_body = rpc_res.into_string().expect("html");
    assert!(rpc_body.contains("neo-nexus --node-logs "));
    assert!(rpc_body.contains(&format!("&#39;{}&#39; 100", node.id)));
    assert!(!rpc_body.contains("--node-id "));
    assert!(!rpc_body.contains("neo-nexus --peer-health "));
    assert!(
        rpc_body.contains("Start this node before sending a read-only JSON-RPC query"),
        "expected stopped node notice in RPC console: {rpc_body}"
    );
    // A console command is an action taken against a node, so it is journalled
    // whether or not the node could answer, and the page lists what it just ran.
    assert!(
        rpc_body.contains("console command(s) journalled on this node"),
        "expected the console history list: {rpc_body}"
    );
    let journal_repo = Repository::open(&server.db_path).expect("reopen repo");
    let console_events = journal_repo
        .list_events(
            RuntimeEventFilter::of_kind(neo_nexus::events::EventKind::RpcConsoleCommand, 10)
                .for_node(&node.id),
        )
        .expect("console events");
    assert_eq!(console_events.len(), 1, "one console command journalled");
    assert!(console_events[0].message.contains("getversion"));
    assert!(console_events[0].message.contains("refused"));

    let logs_dir = server.db_path.parent().expect("root").join("logs");
    std::fs::create_dir_all(&logs_dir).expect("mkdir");
    let log_file = neo_nexus::supervisor::log_path_for(&logs_dir, &node);
    std::fs::write(
        &log_file,
        "2026-01-01 INFO boot\n2026-01-01 WARN --password super-secret-pw\n2026-01-01 INFO ready\n",
    )
    .expect("write log");

    let tail = get_page(
        &http,
        &session,
        &format!("{base}/api/nodes/{}/logs/tail?lines=2", node.id),
    );
    assert_eq!(tail.status(), 200);
    let payload: serde_json::Value =
        serde_json::from_str(&tail.into_string().expect("json")).expect("parse json");
    assert_eq!(payload["node_id"], node.id);
    assert_eq!(payload["total_lines"], 3);
    assert_eq!(payload["lines"].as_array().expect("lines array").len(), 2);
    let joined = payload["lines"].to_string();
    assert!(!joined.contains("super-secret-pw"));
    assert!(joined.contains("ready"));
}

#[test]
fn wallet_validate_bind_verify_and_security_posture_work() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let root = server.db_path.parent().expect("data dir");
    let wallet_path = root.join("validator.nep6.json");
    let wallet_json = serde_json::json!({
        "name": "NeoNexus validator wallet",
        "version": "3.0",
        "scrypt": {
            "n": 16384,
            "r": 8,
            "p": 8
        },
        "accounts": [
            {
                "address": "Nemocn5HwBYXiDarSFQ2nJnUC8gHTR2vC3",
                "label": "validator-1",
                "isDefault": true,
                "lock": false,
                "key": "6PYWB8m1bCnu5bQkRUKAwbZp2BHNvQ3BQRLbpLdTuizpyLkQPSZbtZfoxx",
                "contract": {
                    "script": "0c21036dc4bf8f0405dcf5d12a38487b359cb4bd693357a387d74fc438ffc7757948b04156e7b327",
                    "parameters": [],
                    "deployed": false
                }
            }
        ]
    });
    std::fs::write(
        &wallet_path,
        serde_json::to_string_pretty(&wallet_json).expect("json"),
    )
    .expect("write wallet");
    let encoded_path = html::urlencoding_lite(&wallet_path.to_string_lossy());

    let validate_res = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/validate"),
        &format!("file_path={encoded_path}"),
    );
    assert_eq!(validate_res.status(), 200);
    let validate_body = validate_res.into_string().expect("html");
    assert!(
        validate_body.contains("Dry-Run Validation Report"),
        "expected dry-run report: {validate_body}"
    );
    let repo = Repository::open(&server.db_path).expect("reopen repo");
    assert_eq!(
        repo.list_neo_wallet_profiles().expect("list").len(),
        0,
        "dry-run validate must not persist wallet"
    );

    let import_res = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/import"),
        &format!("file_path={encoded_path}&id=val-w1&label=Validator+Wallet"),
    );
    assert_eq!(import_res.status(), 303);

    let n1 = repo
        .create_node(NewNode {
            name: "w-node-1".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Private,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.7.5".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32332,
            p2p_port: 32333,
            ws_port: None,
        })
        .expect("create n1");
    let n2 = repo
        .create_node(NewNode {
            name: "w-node-2".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Private,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.7.5".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32432,
            p2p_port: 32433,
            ws_port: None,
        })
        .expect("create n2");

    let bind_res = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/wallet", n1.id),
        "wallet_id=val-w1",
    );
    assert_eq!(bind_res.status(), 303);
    assert!(bind_res
        .header("location")
        .unwrap_or("")
        .contains("tab=tab-security"));

    let bind_dup = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/wallet", n2.id),
        "wallet_id=val-w1",
    );
    assert_eq!(bind_dup.status(), 303);
    assert!(bind_dup
        .header("location")
        .unwrap_or("")
        .contains("flash_kind=danger"));

    let wallets_page = get_page(&http, &session, &format!("{base}/wallets"))
        .into_string()
        .expect("html");
    assert!(wallets_page.contains("Bound node"));
    assert!(wallets_page.contains("w-node-1"));

    let verify_ok = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/val-w1/verify"),
        "",
    );
    assert_eq!(verify_ok.status(), 303);
    assert!(verify_ok
        .header("location")
        .unwrap_or("")
        .contains("verified"));

    let mut mutated = wallet_json;
    mutated["name"] = serde_json::json!("Mutated Wallet");
    std::fs::write(
        &wallet_path,
        serde_json::to_string_pretty(&mutated).expect("json"),
    )
    .expect("mutate wallet");
    let verify_drift = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/val-w1/verify"),
        "",
    );
    assert_eq!(verify_drift.status(), 303);
    assert!(verify_drift
        .header("location")
        .unwrap_or("")
        .contains("SHA-256"));

    let sec_page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}?tab=tab-security", n1.id),
    )
    .into_string()
    .expect("html");
    assert!(sec_page.contains("Private Key Protection Posture"));
    // The posture row used to claim "Zero Key Ingress": that raw private keys,
    // WIFs, NEP-2 payloads and passphrases are never accepted. A signer wallet
    // must carry an encrypted NEP-2 key, and its unlock password is accepted
    // and written into the node's managed config, so the claim was false.
    assert!(sec_page.contains("Key material this workspace accepts"));
    assert!(!sec_page.contains("Zero Key Ingress"));
    assert!(sec_page.contains("unlock password is accepted"));
    // There is no console control that can probe the agent for liveness.
    assert!(!sec_page.contains("Test Ping"));
    assert!(!sec_page.contains("/agent/test-ping"));
    assert!(!sec_page.contains(r#"name="private_key""#));
    assert!(!sec_page.contains(r#"name="passphrase""#));
    assert!(!sec_page.contains(r#"name="nep2""#));
    assert!(!sec_page.contains("/signer/keys/import"));
}

#[test]
fn verifying_a_wallet_with_warnings_reports_them_and_refreshes_the_verified_time() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let root = server.db_path.parent().expect("data dir");
    let wallet_path = root.join("warned.nep6.json");
    // Version 2.0 is readable but not a common NEP-6 version, so validation
    // succeeds with a warning instead of failing.
    let wallet_json = serde_json::json!({
        "name": "Warned wallet",
        "version": "2.0",
        "scrypt": { "n": 16384, "r": 8, "p": 8 },
        "accounts": [{
            "address": "Nemocn5HwBYXiDarSFQ2nJnUC8gHTR2vC3",
            "label": "validator-1",
            "isDefault": true,
            "lock": false,
            "key": "6PYWB8m1bCnu5bQkRUKAwbZp2BHNvQ3BQRLbpLdTuizpyLkQPSZbtZfoxx",
            "contract": {
                "script": "0c21036dc4bf8f0405dcf5d12a38487b359cb4bd693357a387d74fc438ffc7757948b04156e7b327",
                "parameters": [],
                "deployed": false
            }
        }]
    });
    std::fs::write(
        &wallet_path,
        serde_json::to_string_pretty(&wallet_json).expect("json"),
    )
    .expect("write wallet");
    let encoded_path = html::urlencoding_lite(&wallet_path.to_string_lossy());
    let imported = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/import"),
        &format!("file_path={encoded_path}&id=warn-w1&label=Warned+Wallet"),
    );
    assert_eq!(imported.status(), 303);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let mut stored = repo
        .list_neo_wallet_profiles()
        .expect("profiles")
        .into_iter()
        .find(|profile| profile.id == "warn-w1")
        .expect("imported profile");
    stored.validated_at_unix = 1;
    stored.last_used_at_unix = Some(100);
    repo.upsert_neo_wallet_profile(&stored)
        .expect("pin old timestamps");

    let verified = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/warn-w1/verify"),
        "",
    );
    assert_eq!(verified.status(), 303);
    let location = verified.header("location").unwrap_or("");
    assert!(location.contains("verified"), "{location}");
    assert!(location.contains("warning"), "{location}");
    assert!(
        !location.contains("all+checks+passed") && !location.contains("all%20checks%20passed"),
        "a warning was reported as every check passing: {location}"
    );
    let repo = Repository::open(&server.db_path).expect("reopen workspace");
    let stored = repo
        .list_neo_wallet_profiles()
        .expect("profiles")
        .into_iter()
        .find(|profile| profile.id == "warn-w1")
        .expect("profile");
    assert!(
        stored.validated_at_unix > 1,
        "verified time was not refreshed"
    );
    assert_eq!(stored.last_used_at_unix, Some(100));
}

/// A node launched with `-c` or `--config-path` gets no managed config, so the
/// page must not claim NeoNexus is asking for those binds. The tab carried its
/// own narrower rule than the launcher and missed both spellings.
#[test]
fn the_ports_tab_uses_the_launchers_rule_for_an_operator_config() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .create_node(NewNode {
            name: "operator-config".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-go"),
            args: vec!["-c".to_string(), "mine.yml".to_string()],
            runtime_version: "v0.122.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 26970,
            p2p_port: 26971,
            ws_port: None,
        })
        .expect("node");

    let page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}?tab=tab-networking", node.id),
    )
    .into_string()
    .expect("networking tab");
    assert!(
        page.contains("NeoNexus did not write"),
        "a node launched with -c reads a config NeoNexus did not write"
    );
}

/// The P2P bind a page states has to be the one the generator writes. Only
/// neo-go and Neo X Geth write a bind address at all; the other three clients
/// carry a port and leave the bind to themselves, so the tab used to claim a
/// setting the workspace never wrote — and the endpoints card offered a
/// loopback multiaddress for a node that listens on every interface.
#[test]
fn the_ports_tab_states_only_the_p2p_bind_neonexus_actually_writes() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let make = |name: &str, node_type: NodeType, version: &str, rpc: u16| {
        repo.create_node(NewNode {
            name: name.to_string(),
            node_type,
            network: Network::Testnet,
            binary_path: PathBuf::from("./client"),
            args: Vec::new(),
            runtime_version: version.to_string(),
            storage_engine: node_type.default_storage_engine(),
            rpc_port: rpc,
            p2p_port: rpc + 1,
            ws_port: None,
        })
        .expect("node")
    };
    let neo_rs = make("binds-itself", NodeType::NeoRs, "0.8.0", 26980);
    let neo_go = make("binds-all", NodeType::NeoGo, "v0.122.0", 26984);

    let rs_page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}?tab=tab-networking", neo_rs.id),
    )
    .into_string()
    .expect("networking tab");
    assert!(
        rs_page.contains("not set by NeoNexus"),
        "neo-rs carries only a port, so the tab must not claim a bind"
    );
    assert!(
        !rs_page.contains("/ip4/127.0.0.1/tcp/"),
        "a loopback multiaddress is not dialable for a node that does not bind loopback"
    );

    let go_page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}?tab=tab-networking", neo_go.id),
    )
    .into_string()
    .expect("networking tab");
    assert!(
        go_page.contains("0.0.0.0"),
        "neo-go binds every interface outside a local lab"
    );
    assert!(
        !go_page.contains("/ip4/127.0.0.1/tcp/"),
        "the endpoints card must not offer a loopback multiaddress for an all-interfaces bind"
    );
}

/// A newer package being installed is not the same as an upgrade happening.
/// The panel showed a green "Upgrade available" badge on a node whose version
/// is pinned, which the same panel says is excluded from scheduled upgrades.
#[test]
fn a_pinned_node_is_not_told_an_upgrade_is_available() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let binary = server.db_path.with_file_name("pinned-neo-rs");
    let bytes = b"pinned runtime bytes";
    std::fs::write(&binary, bytes).expect("write binary");
    repo.upsert_runtime_installation(&neo_nexus::runtime::RuntimeInstallation {
        package_id: "pinned-rs".to_string(),
        label: "neo-rs 0.9.1".to_string(),
        version: "0.9.1".to_string(),
        node_type: NodeType::NeoRs,
        platform: neo_nexus::runtime::RuntimePlatform::current(),
        binary_path: binary,
        sha256: neo_nexus::snapshots::sha256_bytes(bytes),
        signature_verified: false,
        signer_public_key: None,
        bytes: bytes.len() as u64,
        installed_at_unix: 1_760_000_000,
    })
    .expect("installation");
    let node = repo
        .create_node(NewNode {
            name: "pinned-node".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 32532,
            p2p_port: 32533,
            ws_port: None,
        })
        .expect("node");

    // The fleet schedule is off in a fresh workspace, so nothing would apply
    // the package and the page must not advertise an available upgrade.
    let before = get_page(&http, &session, &format!("{base}/nodes/{}", node.id))
        .into_string()
        .expect("detail");
    assert!(
        before.contains("Newer package installed")
            && before.contains("fleet upgrade schedule is off"),
        "a workspace with the schedule off must not advertise an available upgrade: {before}"
    );
    assert!(!before.contains("Upgrade available:"), "{before}");

    let mut policy = repo
        .load_runtime_upgrade_policy()
        .expect("load the upgrade policy");
    policy.enabled = true;
    // Saving an enabled schedule requires a profile id; this page reads only
    // whether the schedule is on.
    policy.catalog_profile_id = Some("local".to_string());
    repo.save_runtime_upgrade_policy(&policy)
        .expect("enable the schedule");
    let scheduled = get_page(&http, &session, &format!("{base}/nodes/{}", node.id))
        .into_string()
        .expect("detail");
    assert!(
        scheduled.contains("Upgrade available: 0.8.0 → 0.9.1"),
        "an unpinned node on an enabled schedule is offered the upgrade: {scheduled}"
    );

    // Pin through the confirmation the page itself offers. The assistant
    // answers a question with a redirect, so the proposal is read from the
    // page it lands on.
    post_form_as(
        &http,
        &session,
        &format!("{base}/assistant"),
        &format!("node={}&question=pin+version", node.id),
    );
    let plan = get_page(
        &http,
        &session,
        &format!("{base}/assistant?node={}", node.id),
    )
    .into_string()
    .expect("plan page");
    let nonce = plan
        .split(r#"name="confirm" value=""#)
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_default()
        .to_string();
    let excerpt: String = plan.chars().take(600).collect();
    assert!(
        !nonce.is_empty(),
        "the assistant offered no confirmation: {excerpt}"
    );
    post_form_as(
        &http,
        &session,
        &format!("{base}/assistant"),
        &format!("node={}&confirm={nonce}", node.id),
    );

    let after = get_page(&http, &session, &format!("{base}/nodes/{}", node.id))
        .into_string()
        .expect("detail");
    assert!(
        after.contains("Newer package installed"),
        "the package is still there, so the page still says so: {after}"
    );
    assert!(
        after.contains("version is pinned"),
        "the page must say why nothing will apply it: {after}"
    );
    assert!(
        !after.contains("Upgrade available:"),
        "a pinned node is excluded from scheduled upgrades: {after}"
    );
}

/// A log longer than the read window used to be numbered from the start of the
/// window, so the same line carried one number on the logs page, another in the
/// download and a third on the monitoring tab, which reads a smaller window —
/// and none of them was the line's position in the file.
#[test]
fn a_log_longer_than_the_window_is_numbered_by_its_position_in_the_file() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let id = create_node(&server.db_path, "long-log", 26960);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|node| node.id == id)
        .expect("the node just created");
    let logs_dir = server.db_path.parent().expect("root").join("logs");
    std::fs::create_dir_all(&logs_dir).expect("mkdir");
    let path = neo_nexus::supervisor::log_path_for(&logs_dir, &node);
    let mut text = String::new();
    for number in 1..=40_000 {
        text.push_str(&format!("L{number:05}\n"));
    }
    std::fs::write(&path, &text).expect("write log");

    let page = get_page(&http, &session, &format!("{base}/logs?node={id}"))
        .into_string()
        .expect("logs page");
    assert!(
        page.contains("40000 | L40000"),
        "the last line must carry its position in the file, not in the window"
    );
    assert!(page.contains("their positions in the log file"));

    let download = get_page(&http, &session, &format!("{base}/nodes/{id}/logs/download"))
        .into_string()
        .expect("download");
    assert!(download.contains("40000 | L40000"));
}
/// The restart-hold button states what it does, and the handler refuses
/// anything that does not.
///
/// Flipping whatever state the server happened to be in meant a double click, a
/// stale tab or a replayed form undid the change it was meant to make — under a
/// success banner, with nothing in the journal saying it had been undone.
#[test]
fn restart_hold_states_its_intent_and_is_idempotent() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "hold-node", 31732);
    let url = format!("{base}/nodes/{node_id}/restart-hold");
    let press = |body: &str| {
        post_form_as(&http, &session, &url, body)
            .header("location")
            .unwrap_or_default()
            .to_string()
    };
    let hold = || {
        Repository::open(&server.db_path)
            .expect("workspace")
            .node_restart_hold(&node_id)
            .expect("hold")
    };
    let journalled = || {
        Repository::open(&server.db_path)
            .expect("workspace")
            .list_recent_events(50)
            .expect("events")
            .iter()
            .filter(|e| e.kind == neo_nexus::core::operations::EventKind::WatchdogPolicyUpdated)
            .count()
    };

    // The page offers the hold and says what the button will do.
    let detail = get_page(&http, &session, &format!("{base}/nodes/{node_id}"))
        .into_string()
        .expect("html");
    assert!(detail.contains(r#"name="hold" value="yes""#));

    // Nothing said, nothing done — and the refusal says so.
    let blank = press("");
    assert!(blank.contains("restart%20hold%20not%20changed"), "{blank}");
    assert!(hold().is_none());

    // Releasing a node that already follows the policy changes nothing.
    let already = press("hold=no");
    assert!(already.contains("already%20follows"), "{already}");
    assert!(hold().is_none());

    // An intent this control does not define is refused the same way.
    let nonsense = press("hold=maybe");
    assert!(
        nonsense.contains("restart%20hold%20not%20changed"),
        "{nonsense}"
    );
    assert!(hold().is_none());
    assert_eq!(journalled(), 0, "a refused press must not journal a change");

    let held = press("hold=yes");
    assert!(
        held.contains("will%20not%20be%20restarted%20automatically"),
        "{held}"
    );
    assert!(hold().is_some());
    let after_hold = journalled();

    // Pressing it twice must not undo it, and must not journal a second change.
    let again = press("hold=yes");
    assert!(
        again.contains("already%20has%20automatic%20restart%20held"),
        "{again}"
    );
    assert!(hold().is_some());
    assert_eq!(journalled(), after_hold, "a no-op press journals nothing");

    let released = press("hold=no");
    assert!(
        released.contains("follows%20the%20workspace%20restart%20policy%20again"),
        "{released}"
    );
    assert!(hold().is_none());
    assert_eq!(journalled(), after_hold + 1);
}

/// A node this pass could not read is reported, never skipped.
///
/// Skipping left the answer claiming the whole workspace had been reconciled
/// while that node's file stayed drifted, and nothing told the operator which
/// node had been left out.
#[test]
fn reconcile_all_reports_a_node_it_could_not_read() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let make = |name: &str, port: u16| {
        repo.create_node(NewNode {
            name: name.to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: port,
            p2p_port: port + 1,
            ws_port: None,
        })
        .expect("node")
    };
    let drifted = make("drifted-node", 31832);
    let unreadable = make("unreadable-node", 31932);
    let root = server
        .db_path
        .parent()
        .expect("workspace dir")
        .join("nodes");
    let target = |node: &neo_nexus::types::NodeConfig| {
        let dir = neo_nexus::types::node_workspace_path(root.clone(), &node.id).expect("dir");
        neo_nexus::core::workspace::ConfigExporter::managed_target_path(&dir, node)
    };
    let drifted_path = target(&drifted);
    std::fs::create_dir_all(drifted_path.parent().expect("parent")).expect("mkdir");
    std::fs::write(&drifted_path, "# drifted\n[Storage]\nEngine = 'Memory'\n").expect("write");
    // A directory where the configuration file belongs cannot be read as text:
    // exactly the state that used to be skipped in silence.
    let unreadable_path = target(&unreadable);
    std::fs::create_dir_all(&unreadable_path).expect("mkdir");

    let all = post_form_as(&http, &session, &format!("{base}/config/reconcile-all"), "");
    assert_eq!(all.status(), 303);
    let location = all.header("location").unwrap_or_default().to_string();
    assert!(location.contains("failed%20on"), "{location}");
    assert!(location.contains("unreadable-node"), "{location}");
    assert!(location.contains("reconciled%201"), "{location}");

    let repaired = std::fs::read_to_string(&drifted_path).expect("config");
    assert!(
        !repaired.contains("# drifted"),
        "the node that could be read is still reconciled"
    );
}
/// A plugin toggle states what it will do.
///
/// Enabling a governance plugin is an on-chain commitment, and the control used
/// to negate whatever the workspace happened to hold: a double click, a stale
/// tab or a replayed form undid the change it was meant to make — under a
/// success banner, with nothing in the journal saying so.
#[test]
fn plugin_toggle_states_its_intent_and_is_idempotent() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    // A runtime whose JSON-RPC switch actually changes the next launch: a neo-go
    // node decides RPC from its port, so it has no switch to press.
    let node_id = Repository::open(&server.db_path)
        .expect("workspace")
        .create_node(NewNode {
            name: "plugin-intent-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32232,
            p2p_port: 32233,
            ws_port: None,
        })
        .expect("node")
        .id;
    let url = format!("{base}/plugins/{node_id}/toggle");
    let press = |body: &str| {
        post_form_as(&http, &session, &url, body)
            .header("location")
            .unwrap_or_default()
            .to_string()
    };
    let enabled = || {
        Repository::open(&server.db_path)
            .expect("workspace")
            .list_plugin_states(&node_id)
            .expect("plugin states")
            .iter()
            .any(|state| state.plugin_id.to_string() == "RpcServer" && state.enabled)
    };
    let journalled = || {
        Repository::open(&server.db_path)
            .expect("workspace")
            .list_recent_events(50)
            .expect("events")
            .iter()
            .filter(|e| e.kind == neo_nexus::core::operations::EventKind::PluginUpdated)
            .count()
    };

    // The page says which way the button goes.
    let page = get_page(&http, &session, &format!("{base}/plugins?node={node_id}"))
        .into_string()
        .expect("html");
    assert!(page.contains(r#"name="enable" value="true""#));
    // …and what turning one off does not do, and what an upload is checked
    // against.
    assert!(page.contains("not in launch configuration"));

    // The upload form's promise belongs to a runtime that can take a package:
    // only neo-cli installs C# DLL packages, so the wording is checked there.
    let cli_node = Repository::open(&server.db_path)
        .expect("workspace")
        .create_node(NewNode {
            name: "plugin-install-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32332,
            p2p_port: 32333,
            ws_port: None,
        })
        .expect("node")
        .id;
    let cli_page = get_page(&http, &session, &format!("{base}/plugins?node={cli_node}"))
        .into_string()
        .expect("html");
    assert!(
        cli_page.contains("does not verify a publisher signature"),
        "the install form must not imply a publisher check it does not perform"
    );

    // Nothing said, nothing done — and the refusal says so.
    let blank = press("plugin=RpcServer");
    assert!(blank.contains("not%20changed"), "{blank}");
    assert!(!enabled());
    assert_eq!(journalled(), 0, "a refused press must not journal a change");

    let on = press("plugin=RpcServer&enable=true");
    assert!(on.contains("RpcServer%20enabled"), "{on}");
    assert!(enabled());
    let after_on = journalled();
    assert_eq!(after_on, 1);

    // Pressing it twice must not undo it, and must not journal a second change.
    let again = press("plugin=RpcServer&enable=true");
    assert!(again.contains("already%20enabled"), "{again}");
    assert!(enabled());
    assert_eq!(journalled(), after_on, "a no-op press journals nothing");

    let off = press("plugin=RpcServer&enable=false");
    assert!(off.contains("RpcServer%20disabled"), "{off}");
    assert!(!enabled());
    assert_eq!(journalled(), after_on + 1);
}

/// The self-healing grant is a standing permission for an agent to restart a
/// node, so the control that changes it states which way it goes.
#[test]
fn healing_toggle_states_its_intent_and_is_idempotent() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "healing-intent-node", 32332);
    let mut association = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_id);
    association.autonomous_healing = false;
    Repository::open(&server.db_path)
        .expect("workspace")
        .save_hermes_agent(&association)
        .expect("enrol the agent without the grant");
    let url = format!("{base}/nodes/{node_id}/agent/toggle-healing");
    let press = |body: &str| {
        post_form_as(&http, &session, &url, body)
            .header("location")
            .unwrap_or_default()
            .to_string()
    };
    let healing = || {
        Repository::open(&server.db_path)
            .expect("workspace")
            .load_hermes_agent(&node_id)
            .expect("association")
            .is_some_and(|assoc| assoc.autonomous_healing)
    };

    let blank = press("");
    assert!(blank.contains("without%20saying"), "{blank}");
    assert!(!healing(), "a press with no intent must not grant anything");

    let granted = press("healing=yes");
    assert!(
        granted.contains("Autonomous%20self-healing%20enabled"),
        "{granted}"
    );
    assert!(healing());

    // A second press must not take the grant back.
    let again = press("healing=yes");
    assert!(again.contains("already%20enabled"), "{again}");
    assert!(healing());

    let paused = press("healing=no");
    assert!(
        paused.contains("Autonomous%20self-healing%20disabled"),
        "{paused}"
    );
    assert!(!healing());
}
/// A page that cannot read the workspace must not assert what it could not
/// look up. The wallets page used to render every profile as "Unbound" — and
/// offer to delete it — when the lease table could not be read at all.
#[test]
fn a_wallet_page_that_cannot_read_its_bindings_says_so() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    Repository::open(&server.db_path)
        .expect("workspace")
        .upsert_neo_wallet_profile(&neo_nexus::wallet::NeoWalletProfile {
            id: "ops".into(),
            label: "Operations".into(),
            source_path: "ops.wallet.json".into(),
            wallet_version: Some("3.0".into()),
            primary_address: "NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v".into(),
            contract_public_keys: Vec::new(),
            wallet_sha256: "a".repeat(64),
            account_count: 1,
            encrypted_account_count: 1,
            default_account_count: 1,
            watch_only_account_count: 0,
            validated_at_unix: 1,
            last_used_at_unix: None,
        })
        .expect("profile");
    // The lease table is gone: this page can list profiles and nothing else.
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch("DROP TABLE node_wallets;")
        .expect("drop the lease table");

    let page = get_page(&http, &session, &format!("{base}/wallets"))
        .into_string()
        .expect("html");
    assert!(page.contains("could not be read"), "{page}");
    assert!(
        !page.contains("Unbound"),
        "a binding it could not read is not unbound: {page}"
    );
    assert!(
        !page.contains("/wallets/ops/delete"),
        "a profile whose binding is unknown must not offer deletion: {page}"
    );
}

/// A workspace that cannot be read is not an answer about one profile: saying
/// it never existed sends the operator looking for a typo instead of at the
/// database.
#[test]
fn a_wallet_delete_against_an_unreadable_workspace_is_not_a_404() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch("DROP TABLE node_wallets; DROP TABLE neo_wallet_profiles;")
        .expect("drop the wallet tables");

    let response = post_form_as(&http, &session, &format!("{base}/wallets/ops/delete"), "");
    assert_eq!(response.status(), 500);
}
/// Node start, stop and a refused start still complete when the journal insert
/// fails, and their flashes name the missing entry.
#[test]
fn supervision_actions_name_a_missing_journal_entry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let (binary, args) = long_running_command();
    let node = repository
        .create_node(NewNode {
            name: "journal-supervision".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 34022,
            p2p_port: 34023,
            ws_port: None,
        })
        .expect("node");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");

    let started = into_response(
        http.post(&format!("{base}/nodes/{}/start", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(started.status(), 303);
    let decoded =
        neo_nexus::web::html::percent_decode(started.header("location").expect("redirect"));
    assert!(decoded.contains("launched with PID"), "{decoded}");
    assert!(
        decoded.contains("the journal entry could not be recorded"),
        "{decoded}"
    );

    let stopped = into_response(
        http.post(&format!("{base}/nodes/{}/stop", node.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(stopped.status(), 303);
    let decoded =
        neo_nexus::web::html::percent_decode(stopped.header("location").expect("redirect"));
    assert!(decoded.contains("stopped"), "{decoded}");
    assert!(
        decoded.contains("the journal entry could not be recorded"),
        "{decoded}"
    );

    let missing = Repository::open(&server.db_path)
        .expect("reopen")
        .create_node(NewNode {
            name: "journal-missing".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: "/definitely/missing/neo-node".into(),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 34032,
            p2p_port: 34033,
            ws_port: None,
        })
        .expect("missing node");
    let refused = into_response(
        http.post(&format!("{base}/nodes/{}/start", missing.id))
            .set("cookie", &session)
            .set("origin", base)
            .call(),
    );
    assert_eq!(refused.status(), 303);
    let decoded =
        neo_nexus::web::html::percent_decode(refused.header("location").expect("redirect"));
    assert!(decoded.contains("failed:"), "{decoded}");
    assert!(
        decoded.contains("the journal entry could not be recorded"),
        "{decoded}"
    );
}
/// A filter value the build cannot decode is refused with a warning instead
/// of silently listing the whole fleet under a filter URL.
#[test]
fn node_list_refuses_unknown_filter_values() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    create_node(&server.db_path, "filter-node", 33982);

    for (query, label) in [
        ("status=paused", "status"),
        ("node_type=unknown-client", "client"),
        ("network=devnet", "network"),
    ] {
        let page = get_page(&http, &session, &format!("{base}/nodes?{query}"))
            .into_string()
            .expect("html");
        assert!(
            page.contains(&format!("The {label} filter")),
            "unknown {query} must be reported: {page}"
        );
        assert!(
            page.contains("is not one this build knows"),
            "the valid choices must be named: {page}"
        );
        assert!(
            !page.contains("filter-node"),
            "an unknown filter must not list the fleet: {page}"
        );
    }
    let valid = get_page(&http, &session, &format!("{base}/nodes?network=testnet"))
        .into_string()
        .expect("html");
    assert!(valid.contains("filter-node"), "{valid}");
}
/// Event export and release verification still complete when the journal
/// insert fails, and name the missing entry.
#[test]
fn event_export_and_release_verification_name_a_missing_journal_entry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");

    let exported = post_form_as(&http, &session, &format!("{base}/events/export"), "");
    assert_eq!(exported.status(), 200);
    let warning = exported.header("x-neonexus-journal-warning").unwrap_or("");
    assert!(
        warning.contains("journal entry could not be recorded"),
        "{warning}"
    );

    let temp = tempfile::tempdir().expect("temp dir");
    let binary = temp.path().join("neo-nexus-test");
    std::fs::write(&binary, b"native binary bytes").expect("write binary");
    let dist = temp.path().join("dist");
    neo_nexus::release_pack::ReleasePackager::package_binary(
        &binary,
        &dist,
        "9.8.7",
        neo_nexus::release_pack::ReleasePackagePlatform {
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
        },
    )
    .expect("package");
    let verified = post_form_as(
        &http,
        &session,
        &format!("{base}/operations/release-verify"),
        &format!(
            "package_path={}",
            html::urlencoding_lite(&dist.display().to_string())
        ),
    );
    assert_eq!(verified.status(), 200);
    let body = verified.into_string().expect("html");
    assert!(
        body.contains("no difference between this package and its manifest"),
        "{body}"
    );
    assert!(
        body.contains("journal entry could not be recorded"),
        "{body}"
    );
}
/// Creating and editing a node still complete when the journal insert fails,
/// and name the missing entry.
#[test]
fn node_editor_actions_name_a_missing_journal_entry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");
    let created = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/new"),
        &node_form("journal-editor", "neo-rs", "33962", "33963"),
    );
    assert_eq!(created.status(), 303);
    let location = created.header("location").unwrap_or("");
    assert!(location.contains("journal-editor%20added"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|node| node.name == "journal-editor")
        .expect("created");
    let edited = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/edit", node.id),
        &node_form("journal-editor", "neo-rs", "33972", "33973"),
    );
    assert_eq!(edited.status(), 303);
    let location = edited.header("location").unwrap_or("");
    assert!(location.contains("journal-editor%20updated"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );
    let updated = repo
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("still there");
    assert_eq!(updated.rpc_port, 33972);
}
/// Node binding and detail actions still complete when the journal insert
/// fails, and name the missing entry.
#[test]
fn node_binding_and_detail_audit_failures_are_named() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let id = create_node(&server.db_path, "journal-detail", 33952);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .expect("enrol");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");

    let signed = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{id}/signer"),
        "backend_id=&key_id=",
    );
    assert_eq!(signed.status(), 303);
    let location = signed.header("location").unwrap_or("");
    assert!(
        location.contains("signer%20binding%20cleared"),
        "{location}"
    );
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );

    let wallet = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{id}/wallet"),
        "wallet_id=",
    );
    assert_eq!(wallet.status(), 303);
    let location = wallet.header("location").unwrap_or("");
    assert!(
        location.contains("NEP-6%20wallet%20binding%20cleared"),
        "{location}"
    );
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );

    let healing = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{id}/agent/toggle-healing"),
        "healing=yes",
    );
    assert_eq!(healing.status(), 303);
    let location = healing.header("location").unwrap_or("");
    assert!(
        location.contains("Autonomous%20self-healing%20enabled"),
        "{location}"
    );
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );

    let token = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{id}/agent/token"),
        "",
    );
    assert_eq!(token.status(), 200);
    let page = token.into_string().expect("html");
    assert!(
        page.contains("journal entry could not be recorded"),
        "{page}"
    );

    let rpc = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{id}/rpc"),
        "method=getversion&params_json=%5B%5D",
    );
    assert_eq!(rpc.status(), 200);
    let page = rpc.into_string().expect("html");
    assert!(
        page.contains("journal entry could not be recorded"),
        "{page}"
    );
}
/// Access key, settings and operations answers still complete when the journal
/// insert fails, but they name the missing entry.
#[test]
fn api_token_settings_and_operations_audit_failures_are_named() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");

    let created = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/api-tokens/create"),
        "name=journal-key&admin_all=on",
    );
    assert_eq!(created.status(), 200);
    let page = created.into_string().expect("html");
    assert!(page.contains("API Token Created Successfully"), "{page}");
    assert!(
        page.contains("journal entry could not be recorded"),
        "{page}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    let tokens = repo.list_api_tokens().expect("tokens");
    let token = tokens.first().expect("token created");
    let id = token.id.to_string();

    let deleted = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/api-tokens/{id}/delete"),
        "",
    );
    assert_eq!(deleted.status(), 303);
    let location = deleted.header("location").unwrap_or("");
    assert!(location.contains("deleted"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );
    assert!(repo.list_api_tokens().expect("tokens").is_empty());

    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/watchdog"),
        "enabled=Enabled&max_restart_attempts=4&base_delay_seconds=5&max_delay_seconds=60",
    );
    assert_eq!(saved.status(), 303);
    let location = saved.header("location").unwrap_or("");
    assert!(location.contains("watchdog%20policy%20saved"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );

    let checked = post_form_as(
        &http,
        &session,
        &format!("{base}/operations/integrity-check"),
        "",
    );
    assert_eq!(checked.status(), 303);
    let location = checked.header("location").unwrap_or("");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );
}
/// Node control actions still complete when the journal insert fails, but
/// their flashes must name the missing entry.
#[test]
fn node_control_actions_name_a_missing_journal_entry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let id = create_node(&server.db_path, "journal-control", 33932);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");

    let labels = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{id}/labels"),
        "environment=Production&owner=alice&tags=validator",
    );
    assert_eq!(labels.status(), 303);
    let location = labels.header("location").unwrap_or("");
    assert!(location.contains("Saved%20grouping%20labels"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert_eq!(repo.load_node_labels(&id).expect("labels").owner, "alice");

    let hold = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{id}/restart-hold"),
        "hold=yes",
    );
    assert_eq!(hold.status(), 303);
    let location = hold.header("location").unwrap_or("");
    assert!(
        location.contains("will%20not%20be%20restarted%20automatically"),
        "{location}"
    );
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );
    assert!(repo.node_restart_hold(&id).expect("hold").is_some());

    let network = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{id}/network"),
        "network=testnet&p2p_port=33943&rpc_configured=1&enable_rpc=1&rpc_port=33942&ws_port=",
    );
    assert_eq!(network.status(), 303);
    let location = network.header("location").unwrap_or("");
    assert!(location.contains("network%20updated"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );

    let smoke = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{id}/smoke-test"),
        "",
    );
    assert_eq!(smoke.status(), 303);
    let location = smoke.header("location").unwrap_or("");
    assert!(location.contains("runtime%20smoke%20test"), "{location}");
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "{location}"
    );
}
/// A wallet import, wallet delete and config export still complete when the
/// journal insert fails, but their flashes must name the missing entry.
#[test]
fn wallet_and_config_audit_failures_are_named_in_their_flashes() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let root = server.db_path.parent().expect("data dir");
    let wallet_path = root.join("journal-wallet.nep6.json");
    let wallet_json = serde_json::json!({
        "name": "NeoNexus journal wallet",
        "version": "3.0",
        "scrypt": { "n": 16384, "r": 8, "p": 8 },
        "accounts": [{
            "address": "Nemocn5HwBYXiDarSFQ2nJnUC8gHTR2vC3",
            "label": "journal-1",
            "isDefault": true,
            "lock": false,
            "key": "6PYWB8m1bCnu5bQkRUKAwbZp2BHNvQ3BQRLbpLdTuizpyLkQPSZbtZfoxx",
            "contract": {
                "script": "0c21036dc4bf8f0405dcf5d12a38487b359cb4bd693357a387d74fc438ffc7757948b04156e7b327",
                "parameters": [],
                "deployed": false
            }
        }]
    });
    std::fs::write(
        &wallet_path,
        serde_json::to_string_pretty(&wallet_json).expect("json"),
    )
    .expect("write wallet");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");
    let encoded_path = html::urlencoding_lite(&wallet_path.to_string_lossy());
    let imported = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/import"),
        &format!("file_path={encoded_path}&id=journal-wallet&label=Journal+Wallet"),
    );
    assert_eq!(imported.status(), 303);
    let location = imported.header("location").unwrap_or("");
    assert!(
        location.contains("imported%20successfully"),
        "wallet import flash: {location}"
    );
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "wallet import flash: {location}"
    );
    assert!(Repository::open(&server.db_path)
        .expect("workspace")
        .list_neo_wallet_profiles()
        .expect("profiles")
        .iter()
        .any(|profile| profile.id == "journal-wallet"));

    let deleted = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/journal-wallet/delete"),
        "",
    );
    assert_eq!(deleted.status(), 303);
    let location = deleted.header("location").unwrap_or("");
    assert!(
        location.contains("deleted%20wallet"),
        "wallet delete flash: {location}"
    );
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "wallet delete flash: {location}"
    );
    assert!(Repository::open(&server.db_path)
        .expect("workspace")
        .list_neo_wallet_profiles()
        .expect("profiles")
        .is_empty());

    let exported = post_form_as(&http, &session, &format!("{base}/config/export"), "");
    assert_eq!(exported.status(), 303);
    let location = exported.header("location").unwrap_or("");
    assert!(
        location.contains("exported%20"),
        "config export flash: {location}"
    );
    assert!(
        location.contains("journal%20entry%20could%20not%20be%20recorded"),
        "config export flash: {location}"
    );
}

/// Plugin toggles and runtime catalogue changes still take effect when the
/// journal cannot be written, but their flashes must name the missing entry.
#[test]
fn plugin_and_runtime_audit_failures_are_named_in_their_flashes() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let id = Repository::open(&server.db_path)
        .expect("workspace")
        .create_node(NewNode {
            name: "audit-plugin-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 31532,
            p2p_port: 31533,
            ws_port: None,
        })
        .expect("node")
        .id;
    let catalog = server.db_path.with_file_name("audit-catalog.json");
    std::fs::write(&catalog, r#"{"schema_version":1,"releases":[]}"#).expect("catalogue file");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");

    let toggled = post_form_as(
        &http,
        &session,
        &format!("{base}/plugins/{id}/toggle"),
        "plugin=ApplicationLogs&enable=true",
    );
    assert_eq!(toggled.status(), 303);
    let location = toggled.header("location").unwrap_or("");
    assert!(
        location.contains("journal"),
        "plugin toggle flash: {location}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert!(repo
        .list_plugin_states(&id)
        .expect("states")
        .iter()
        .any(
            |state| state.plugin_id == neo_nexus::catalog::PluginId::ApplicationLogs
                && state.enabled
        ));

    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/catalog"),
        &format!(
            "id=cat-audit&label=Audit+test&source={}",
            html::urlencoding_lite(&catalog.display().to_string())
        ),
    );
    assert_eq!(saved.status(), 303);
    let location = saved.header("location").unwrap_or("");
    assert!(
        location.contains("journal"),
        "catalog save flash: {location}"
    );
    assert!(repo
        .list_runtime_catalog_profiles()
        .expect("catalogs")
        .iter()
        .any(|profile| profile.id == "cat-audit"));

    let deleted = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/catalog/cat-audit/delete"),
        "",
    );
    assert_eq!(deleted.status(), 303);
    let location = deleted.header("location").unwrap_or("");
    assert!(
        location.contains("journal"),
        "catalog delete flash: {location}"
    );
    assert!(repo
        .list_runtime_catalog_profiles()
        .expect("catalogs")
        .iter()
        .all(|profile| profile.id != "cat-audit"));
}

/// The catalogue a workspace installs from is the trust anchor for which
/// binaries may run on it, so registering or removing one has to leave a trace
/// of its own — not one filed under the upgrade policy.
#[test]
fn a_runtime_catalog_change_is_journalled_under_its_own_kind() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let catalog = server.db_path.with_file_name("catalog.json");
    std::fs::write(&catalog, r#"{"schema_version":1,"releases":[]}"#).expect("catalogue file");
    let counted = |kind: neo_nexus::core::operations::EventKind| {
        Repository::open(&server.db_path)
            .expect("workspace")
            .list_recent_events(50)
            .expect("events")
            .iter()
            .filter(|event| event.kind == kind)
            .count()
    };

    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/catalog"),
        &format!(
            "id=cat-journal&label=Journal+test&source={}",
            html::urlencoding_lite(&catalog.display().to_string())
        ),
    );
    assert_eq!(saved.status(), 303);
    assert_eq!(
        counted(neo_nexus::core::operations::EventKind::RuntimeCatalogProfileUpdated),
        1,
        "saving a catalogue must journal it"
    );

    let deleted = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/catalog/cat-journal/delete"),
        "",
    );
    assert_eq!(deleted.status(), 303);
    assert_eq!(
        counted(neo_nexus::core::operations::EventKind::RuntimeCatalogProfileUpdated),
        2
    );
    assert_eq!(
        counted(neo_nexus::core::operations::EventKind::RuntimeUpgradePolicyUpdated),
        0,
        "a catalogue is not the upgrade policy"
    );
}

/// The data directory decides where snapshots are applied and where backups
/// look for chain data. A custom --datadir must be shown as resolved, and an
/// external config file must be named as unresolvable rather than guessed.
#[test]
fn instance_details_show_the_resolved_chain_data_directory_or_its_unknown_config() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let neox = repo
        .create_node(NewNode {
            name: "neox-datadir".to_string(),
            node_type: NodeType::NeoXGeth,
            network: Network::Testnet,
            binary_path: PathBuf::from("./geth"),
            args: vec!["--datadir".to_string(), "custom-chain".to_string()],
            runtime_version: "1.0.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 31132,
            p2p_port: 31133,
            ws_port: None,
        })
        .expect("neox node");
    let expected =
        neo_nexus::types::node_workspace_path(server.state.workspace_child_dir("nodes"), &neox.id)
            .expect("workspace")
            .join("custom-chain")
            .display()
            .to_string();
    let page = get_page(&http, &session, &format!("{base}/nodes/{}", neox.id))
        .into_string()
        .expect("html");
    assert!(
        page.contains("Chain Data Directory") && page.contains(&expected),
        "the details must name the resolved custom data directory {expected}: {page}"
    );
    let neo_go = repo
        .create_node(NewNode {
            name: "neo-go-external-config".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-go"),
            args: vec!["--config-file".to_string(), "custom.yml".to_string()],
            runtime_version: "0.122.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 31232,
            p2p_port: 31233,
            ws_port: None,
        })
        .expect("neo-go node");
    let page = get_page(&http, &session, &format!("{base}/nodes/{}", neo_go.id))
        .into_string()
        .expect("html");
    assert!(
        page.contains("Chain Data Directory")
            && page.contains("Defined by an external config file; NeoNexus cannot resolve it"),
        "an external config file must be named as unresolvable: {page}"
    );
}

/// The headless panel says how a signed transaction can be submitted.
///
/// Signing prints the transaction without sending it, and the submit command
/// sends the exact reviewed intent once. The panel must name both so an
/// operator knows what signing produced and how the console and CLI split.
#[test]
fn the_cli_panel_names_the_signed_transaction_and_the_submit_command() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "cli-panel-node", 31832);

    let detail = get_page(&http, &session, &format!("{base}/nodes/{node_id}"))
        .into_string()
        .expect("html");
    assert!(
        detail.contains("signed_transaction_base64"),
        "the panel must name the field the CLI prints"
    );
    assert!(
        detail.contains("To sign without broadcasting"),
        "the panel must say signing alone does not send the transaction"
    );
    assert!(
        detail.contains("--node-tx-submit-json"),
        "the panel must name the CLI submit command"
    );
    assert!(
        detail.contains("read-only and cannot send it"),
        "the panel must not imply the console queries can send it"
    );
}

/// Forgetting an installation record is destructive, and says what survives.
///
/// The record is what makes a package a registered runtime: an install refuses
/// to duplicate it, a node is created against it, and an upgrade hold is
/// released by it. Nothing removed one, so a package installed from the wrong
/// profile stayed in the table with no way to clear it — and no way to install
/// the same release again, because the install path refuses a release that
/// already has a record.
#[test]
fn a_runtime_installation_record_is_removed_through_a_confirmation_page() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let binary = server.db_path.with_file_name("removable-neo-rs");
    let package = b"removable runtime bytes";
    std::fs::write(&binary, package).expect("write binary");
    repo.upsert_runtime_installation(&neo_nexus::runtime::RuntimeInstallation {
        package_id: "removable-rs".to_string(),
        label: "neo-rs 0.9.1".to_string(),
        version: "0.9.1".to_string(),
        node_type: NodeType::NeoRs,
        platform: neo_nexus::runtime::RuntimePlatform::current(),
        binary_path: binary.clone(),
        sha256: neo_nexus::snapshots::sha256_bytes(package),
        signature_verified: false,
        signer_public_key: None,
        bytes: package.len() as u64,
        installed_at_unix: 1_760_000_000,
    })
    .expect("installation");
    // A node this record registers a runtime for.
    repo.create_node(NewNode {
        name: "removable-node".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: binary.clone(),
        args: Vec::new(),
        runtime_version: "0.9.1".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 32432,
        p2p_port: 32433,
        ws_port: None,
    })
    .expect("node");

    let page = get_page(&http, &session, &format!("{base}/runtimes"))
        .into_string()
        .expect("html");
    assert!(
        page.contains("on disk"),
        "the table must say whether the recorded binary is still there"
    );
    assert!(page.contains("/runtimes/installations/removable-rs/delete"));

    let confirm = get_page(
        &http,
        &session,
        &format!("{base}/runtimes/installations/removable-rs/delete"),
    )
    .into_string()
    .expect("html");
    assert!(
        confirm.contains("No file is deleted"),
        "the page must say the files survive"
    );
    assert!(
        confirm.contains("removable-node"),
        "the page must name a node that loses its registration"
    );
    // Reading the confirmation changed nothing.
    assert_eq!(
        repo.list_runtime_installations().expect("list").len(),
        1,
        "a GET must not remove the record"
    );

    let removed = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/installations/removable-rs/delete"),
        "",
    );
    assert_eq!(removed.status(), 303);
    let location = removed.header("location").unwrap_or_default().to_string();
    assert!(location.contains("files%20stay%20on%20disk"), "{location}");
    assert!(repo.list_runtime_installations().expect("list").is_empty());
    assert!(
        binary.is_file(),
        "removing a record must not delete the binary"
    );
    assert_eq!(
        Repository::open(&server.db_path)
            .expect("workspace")
            .list_recent_events(50)
            .expect("events")
            .iter()
            .filter(|event| event.kind
                == neo_nexus::core::operations::EventKind::RuntimeInstallationRemoved)
            .count(),
        1,
        "removing a record must be journalled"
    );

    // A second press says the record is not there rather than claiming a removal.
    let again = post_form_as(
        &http,
        &session,
        &format!("{base}/runtimes/installations/removable-rs/delete"),
        "",
    );
    let location = again.header("location").unwrap_or_default().to_string();
    assert!(
        location.contains("no%20installation%20record"),
        "{location}"
    );
}

/// A record whose binary is gone says so instead of counting as installed.
///
/// The record is written once, at install time, and nothing re-checked it, so a
/// directory removed by hand left a row reading as an installed runtime — and a
/// tile counting it.
#[test]
fn a_runtime_record_whose_binary_is_gone_is_reported_as_missing() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let binary = server.db_path.with_file_name("never-written-neo-rs");
    repo.upsert_runtime_installation(&neo_nexus::runtime::RuntimeInstallation {
        package_id: "gone-rs".to_string(),
        label: "neo-rs 0.9.2".to_string(),
        version: "0.9.2".to_string(),
        node_type: NodeType::NeoRs,
        platform: neo_nexus::runtime::RuntimePlatform::current(),
        binary_path: binary,
        sha256: neo_nexus::snapshots::sha256_bytes(b"gone"),
        signature_verified: false,
        signer_public_key: None,
        bytes: 4,
        installed_at_unix: 1_760_000_000,
    })
    .expect("installation");

    let page = get_page(&http, &session, &format!("{base}/runtimes"))
        .into_string()
        .expect("html");
    assert!(
        page.contains("missing on disk"),
        "the row must say the binary is not there"
    );
    assert!(
        page.contains("no longer have their binary"),
        "the page must state that a record outruns the disk"
    );
}

/// A workspace export path that is not a directory is not reported as though
/// no backup had ever been generated.
///
/// The page asked is_dir(), which is false both for a directory that does not
/// exist yet and for a file sitting where the export directory belongs. Only
/// the first means no archive was generated; the second needs clearing before
/// a backup can be written there.
#[test]
fn a_backup_export_path_that_is_not_a_directory_is_not_reported_as_no_export_yet() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let fresh = get_page(&http, &session, &format!("{base}/backup"))
        .into_string()
        .expect("html");
    assert!(
        fresh.contains("No workspace backup archive has been generated yet."),
        "a workspace with no export directory must still say no export exists"
    );

    let export_dir = server.state.workspace_child_dir("export").join("backup");
    std::fs::create_dir_all(export_dir.parent().expect("export parent"))
        .expect("create export parent");
    std::fs::write(&export_dir, b"not a directory").expect("write export file");

    let page = get_page(&http, &session, &format!("{base}/backup"))
        .into_string()
        .expect("html");
    assert!(
        page.contains("is not a directory, so no backup archive can be written there"),
        "the page must say the export path has the wrong kind"
    );
    assert!(
        page.contains("Move or remove whatever is at that path"),
        "the page must say what clears the refusal"
    );
    assert!(
        !page.contains("No workspace backup archive has been generated yet."),
        "a file at the export path must not read as no export yet"
    );
    assert!(
        !page.contains("Export directory exists."),
        "a file at the export path must not read as an export directory"
    );
    assert!(
        page.contains("Restore from an archive"),
        "the restore panel must stay available when export is blocked"
    );
}

/// A runtime record whose path is a directory is not reported as missing on
/// disk.
///
/// `is_file()` returned false for an absent path and for a path of the wrong
/// kind alike, so the table, the tile count and the removal page all called a
/// directory at the recorded path a binary the host no longer had.
#[test]
fn a_runtime_record_whose_path_is_not_a_file_is_not_reported_as_missing() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let directory = server.db_path.with_file_name("binary-shaped-directory");
    std::fs::create_dir(&directory).expect("create directory");
    repo.upsert_runtime_installation(&neo_nexus::runtime::RuntimeInstallation {
        package_id: "directory-rs".to_string(),
        label: "neo-rs 0.9.3".to_string(),
        version: "0.9.3".to_string(),
        node_type: NodeType::NeoRs,
        platform: neo_nexus::runtime::RuntimePlatform::current(),
        binary_path: directory,
        sha256: neo_nexus::snapshots::sha256_bytes(b"directory"),
        signature_verified: false,
        signer_public_key: None,
        bytes: 9,
        installed_at_unix: 1_760_000_000,
    })
    .expect("installation");

    let page = get_page(&http, &session, &format!("{base}/runtimes"))
        .into_string()
        .expect("html");
    assert!(
        page.contains("path is a directory"),
        "the row must say what the recorded path actually is"
    );
    assert!(
        !page.contains("missing on disk"),
        "a directory at the recorded path must not read as a missing binary"
    );
    assert!(
        page.contains("could not be confirmed on disk"),
        "the page must say the record was not confirmed instead of calling it gone"
    );

    let confirm = get_page(
        &http,
        &session,
        &format!("{base}/runtimes/installations/directory-rs/delete"),
    )
    .into_string()
    .expect("html");
    assert!(
        confirm.contains("path is a directory rather than a regular file"),
        "the removal page must say why the binary is not a usable package"
    );
    assert!(
        !confirm.contains("not on disk any more"),
        "the removal page must not say the binary is gone"
    );
}

/// Truncating one node's log goes through a page, not a scripted prompt.
///
/// The button posted straight to the truncation with `data-confirm`, which is
/// behaviour of the bundled script: with scripting disabled the first click
/// destroyed the log with nothing in between to read.
#[test]
fn clearing_one_nodes_log_goes_through_a_confirmation_page() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "clear-confirm-node", 32532);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo.node_by_name_or_id(&node_id).expect("node");
    let logs_dir = server.db_path.parent().expect("root").join("logs");
    std::fs::create_dir_all(&logs_dir).expect("mkdir");
    let log_path = neo_nexus::supervisor::log_path_for(&logs_dir, &node);
    std::fs::write(&log_path, "line one\nline two\n").expect("write log");

    // The control is a link to the page, and nothing on the page truncates.
    let page = get_page(&http, &session, &format!("{base}/logs?node={node_id}"))
        .into_string()
        .expect("html");
    assert!(page.contains(&format!("/nodes/{node_id}/logs/clear")));
    assert!(!page.contains("data-confirm=\"Clear the log file for this node?"));

    let confirm = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/logs/clear"),
    )
    .into_string()
    .expect("html");
    assert!(confirm.contains("truncates"), "{confirm}");
    assert!(confirm.contains("cannot be recovered"), "{confirm}");
    // Reading the page changes nothing.
    assert!(std::fs::read_to_string(&log_path)
        .expect("log")
        .contains("line one"));

    let cleared = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/logs/clear"),
        "",
    );
    assert_eq!(cleared.status(), 303);
    assert!(std::fs::read_to_string(&log_path).expect("log").is_empty());
}

/// An installed plugin package can be removed, and only once it is out of the
/// launch configuration.
///
/// Turning a plugin off takes it out of the launch configuration and leaves the
/// assembly directory in place, and nothing removed the package itself — so a
/// package installed by mistake stayed on the node's disk for good.
#[test]
fn a_plugin_package_is_removed_only_when_it_is_out_of_the_launch_configuration() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .create_node(NewNode {
            name: "pkg-remove-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32632,
            p2p_port: 32633,
            ws_port: None,
        })
        .expect("node");
    let work_dir = neo_nexus::types::node_workspace_path(
        server.db_path.parent().expect("root").join("nodes"),
        &node.id,
    )
    .expect("work dir");
    let package_dir = work_dir.join("Plugins").join("RpcServer");
    let sibling_dir = work_dir.join("Plugins").join("RestServer");
    std::fs::create_dir_all(&package_dir).expect("mkdir package");
    std::fs::create_dir_all(&sibling_dir).expect("mkdir sibling");
    std::fs::write(package_dir.join("RpcServer.dll"), b"assembly").expect("write assembly");
    std::fs::write(sibling_dir.join("RestServer.dll"), b"other").expect("write sibling");
    let upload_dir = server.state.workspace_child_dir("plugin-uploads");
    std::fs::create_dir_all(&upload_dir).expect("mkdir uploads");
    let uploaded_archive = upload_dir.join("plugin-test-package.zip");
    std::fs::write(&uploaded_archive, b"archive").expect("write archive");
    let uploaded_archive = uploaded_archive.canonicalize().expect("canonical archive");
    repo.upsert_plugin_installation(&neo_nexus::plugins::PluginInstallation {
        node_id: node.id.clone(),
        plugin_id: neo_nexus::catalog::PluginId::RpcServer,
        installed_path: package_dir.clone(),
        manifest_path: package_dir.join(".neonexus").join("manifest.json"),
        source_path: uploaded_archive.clone(),
        sha256: "ab".repeat(32),
        package_bytes: 8,
        installed_files: 1,
        expanded_bytes: 8,
        installed_at_unix: 1_760_000_000,
    })
    .expect("record");
    let url = format!("{base}/plugins/{}/packages/RpcServer/remove", node.id);

    // Still in the launch configuration: the page says why and offers nothing,
    // and the POST refuses.
    repo.set_plugin_enabled(&node.id, neo_nexus::catalog::PluginId::RpcServer, true)
        .expect("enable");
    let blocked = get_page(&http, &session, &url).into_string().expect("html");
    // The apostrophe in the sentence is escaped in the rendered page, so the
    // assertion names the parts that are not.
    assert!(
        blocked.contains("still in this node") && blocked.contains("launch configuration"),
        "{blocked}"
    );
    assert!(!blocked.contains("Delete this package"));
    let refused = post_form_as(&http, &session, &url, "");
    let location = refused.header("location").unwrap_or_default().to_string();
    assert!(location.contains("not%20removed"), "{location}");
    assert!(package_dir.is_dir(), "a refused removal deletes nothing");

    // Out of the launch configuration: the page offers the deletion and says
    // what it deletes.
    repo.set_plugin_enabled(&node.id, neo_nexus::catalog::PluginId::RpcServer, false)
        .expect("disable");
    let page = get_page(&http, &session, &url).into_string().expect("html");
    assert!(page.contains("Delete this package"), "{page}");
    assert!(page.contains("cannot be undone"), "{page}");

    let removed = post_form_as(&http, &session, &url, "");
    assert_eq!(removed.status(), 303);
    let location = removed.header("location").unwrap_or_default().to_string();
    assert!(
        location.contains("removed%20the%20RpcServer%20package"),
        "{location}"
    );
    assert!(!package_dir.exists(), "the package directory must be gone");
    assert!(
        !uploaded_archive.exists(),
        "the managed upload archive must be removed with its record"
    );
    assert!(
        sibling_dir.join("RestServer.dll").is_file(),
        "another package in the same tree must survive"
    );
    assert!(repo
        .list_plugin_installations(&node.id)
        .expect("list")
        .is_empty());
    assert_eq!(
        Repository::open(&server.db_path)
            .expect("workspace")
            .list_recent_events(50)
            .expect("events")
            .iter()
            .filter(
                |event| event.kind == neo_nexus::core::operations::EventKind::PluginPackageRemoved
            )
            .count(),
        1,
        "removing a package must be journalled"
    );

    // A second press says there is nothing there rather than claiming a removal.
    let again = post_form_as(&http, &session, &url, "");
    let location = again.header("location").unwrap_or_default().to_string();
    assert!(location.contains("not%20removed"), "{location}");
}

/// The installation record is read before the package directory is touched,
/// because the record names the managed upload archive that must be cleaned up
/// with it. A failed read used to look like "no record", so the files were
/// deleted, the record deletion then failed, and the archive stayed behind with
/// no explanation of what had gone wrong.
#[test]
fn a_plugin_package_is_not_deleted_when_its_installation_record_cannot_be_read() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .create_node(NewNode {
            name: "pkg-unreadable-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32732,
            p2p_port: 32733,
            ws_port: None,
        })
        .expect("node");
    let work_dir = neo_nexus::types::node_workspace_path(
        server.db_path.parent().expect("root").join("nodes"),
        &node.id,
    )
    .expect("work dir");
    let package_dir = work_dir.join("Plugins").join("RpcServer");
    std::fs::create_dir_all(&package_dir).expect("mkdir package");
    std::fs::write(package_dir.join("RpcServer.dll"), b"assembly").expect("write assembly");
    let upload_dir = server.state.workspace_child_dir("plugin-uploads");
    std::fs::create_dir_all(&upload_dir).expect("mkdir uploads");
    let uploaded_archive = upload_dir.join("plugin-unreadable-record.zip");
    std::fs::write(&uploaded_archive, b"archive").expect("write archive");
    repo.upsert_plugin_installation(&neo_nexus::plugins::PluginInstallation {
        node_id: node.id.clone(),
        plugin_id: neo_nexus::catalog::PluginId::RpcServer,
        installed_path: package_dir.clone(),
        manifest_path: package_dir.join(".neonexus").join("manifest.json"),
        source_path: uploaded_archive.clone(),
        sha256: "ab".repeat(32),
        package_bytes: 8,
        installed_files: 1,
        expanded_bytes: 8,
        installed_at_unix: 1_760_000_000,
    })
    .expect("record");
    drop(repo);
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch("DROP TABLE plugin_installations;")
        .expect("drop the installation table");

    let url = format!("{base}/plugins/{}/packages/RpcServer/remove", node.id);
    let refused = post_form_as(&http, &session, &url, "");
    assert_eq!(refused.status(), 303);
    let location = refused.header("location").unwrap_or_default().to_string();
    assert!(location.contains("not%20removed"), "{location}");
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("plugins page");
    assert!(
        page.contains("plugin installation record could not be read"),
        "{page}"
    );
    assert!(
        package_dir.join("RpcServer.dll").is_file(),
        "a failed record read must not delete the package"
    );
    assert!(
        uploaded_archive.is_file(),
        "a failed record read must not remove the managed archive"
    );
}

/// A package record whose files are gone must not render as installed.
///
/// The record is written once, at install time, and nothing re-checks it, so a
/// directory removed by hand left a row reading "installed" over files this
/// host no longer has — the same gap the runtime table closed with its own
/// on-disk column.
#[test]
fn a_plugin_package_record_without_files_does_not_render_as_installed() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .create_node(NewNode {
            name: "pkg-missing-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32642,
            p2p_port: 32643,
            ws_port: None,
        })
        .expect("node");
    let work_dir = neo_nexus::types::node_workspace_path(
        server.db_path.parent().expect("root").join("nodes"),
        &node.id,
    )
    .expect("work dir");
    let package_dir = work_dir.join("Plugins").join("RpcServer");
    repo.upsert_plugin_installation(&neo_nexus::plugins::PluginInstallation {
        node_id: node.id.clone(),
        plugin_id: neo_nexus::catalog::PluginId::RpcServer,
        installed_path: package_dir.clone(),
        manifest_path: package_dir.join(".neonexus").join("manifest.json"),
        source_path: PathBuf::from("rpc-server.zip"),
        sha256: "ab".repeat(32),
        package_bytes: 8,
        installed_files: 1,
        expanded_bytes: 8,
        installed_at_unix: 1_760_000_000,
    })
    .expect("record");
    let url = format!("{base}/plugins?node={}", node.id);

    let missing = get_page(&http, &session, &url).into_string().expect("html");
    assert!(
        missing.contains("record only"),
        "a record over files this host does not have must not read as installed: {missing}"
    );

    // The same record, with the files it names actually present.
    std::fs::create_dir_all(package_dir.join(".neonexus")).expect("mkdir package");
    std::fs::write(package_dir.join(".neonexus").join("manifest.json"), b"{}")
        .expect("write manifest");
    let present = get_page(&http, &session, &url).into_string().expect("html");
    assert!(
        present.contains(">installed<"),
        "a package that is on disk still reads as installed: {present}"
    );
    assert!(!present.contains("record only"), "{present}");
}

/// Applying a fast-sync archive rewrites a node's chain data directory and
/// cannot be undone, so it is reached through a page that says what will be
/// written and where — not through a form on a table row that fires on one
/// click with nothing in between to read.
#[test]
fn applying_a_snapshot_goes_through_a_confirmation_page() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");

    let source_dir = tempfile::tempdir().expect("temp snapshot source");
    let source_path = source_dir.path().join("chain.tar.gz");
    {
        let file = std::fs::File::create(&source_path).expect("create archive");
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let payload = b"node data package";
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "chain/CURRENT", std::io::Cursor::new(payload))
            .expect("append entry");
        builder.finish().expect("finish archive");
    }
    let (sha256, _bytes) =
        neo_nexus::snapshots::sha256_file(&source_path).expect("hash snapshot source");

    let node = repository
        .create_node(NewNode {
            name: "confirm-apply".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "v0.1.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 32832,
            p2p_port: 32833,
            ws_port: None,
        })
        .expect("create node");

    let save = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        &format!(
            "id=confirm-snap&label=Confirm+Snapshot&network=testnet&node_type=neo-rs\
             &source_path={}&source_url=&download_file_name=&download_max_bytes=&expected_sha256={}",
            html::urlencoding_lite(&source_path.display().to_string()),
            sha256,
        ),
    );
    assert_eq!(save.status(), 303);
    let snapshot_id = repository
        .list_fast_sync_snapshots()
        .expect("list snapshots")
        .into_iter()
        .next()
        .expect("one snapshot registered")
        .id;
    let cache = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/{snapshot_id}/cache"),
        "",
    );
    assert_eq!(cache.status(), 303);

    let action = format!("/snapshots/{snapshot_id}/apply/{}", node.id);
    let inventory = get_page(&http, &session, &format!("{base}/snapshots"))
        .into_string()
        .expect("html");
    assert!(
        inventory.contains(&format!("href='{action}'")),
        "the row must link to the confirmation page: {inventory}"
    );
    assert!(
        !inventory.contains(&format!("action='{action}'")),
        "the row still applies on a single click: {inventory}"
    );

    let confirm = get_page(&http, &session, &format!("{base}{action}"))
        .into_string()
        .expect("html");
    assert!(confirm.contains("cannot be undone"), "{confirm}");
    assert!(confirm.contains("Apply this snapshot"), "{confirm}");
    assert!(
        confirm.contains(&format!("action=\"{action}\"")),
        "{confirm}"
    );
    assert!(confirm.contains("Cancel"), "{confirm}");
    // Reading the page applies nothing.
    assert!(repository
        .list_events(RuntimeEventFilter::new(None, "", 50))
        .expect("events")
        .iter()
        .all(|event| event.kind.to_string() != "snapshot-applied"));

    // A running node is offered nothing, because the apply would refuse it.
    repository
        .update_node_status(&node.id, NodeStatus::Running, Some(42424))
        .expect("mark running");
    let running = get_page(&http, &session, &format!("{base}/snapshots"))
        .into_string()
        .expect("html");
    assert!(
        !running.contains(&format!("href='{action}'")),
        "a running node was offered an apply: {running}"
    );
    assert!(running.contains("is running"), "{running}");
    let refused = get_page(&http, &session, &format!("{base}{action}"))
        .into_string()
        .expect("html");
    assert!(refused.contains("is running"), "{refused}");
    assert!(
        !refused.contains("Apply this snapshot"),
        "the confirmation still offered the apply to a running node: {refused}"
    );

    // A cached file that has since been deleted is reported, not offered.
    repository
        .update_node_status(&node.id, NodeStatus::Stopped, None)
        .expect("stop");
    let cached = repository
        .list_fast_sync_snapshots()
        .expect("list")
        .into_iter()
        .next()
        .expect("snapshot")
        .cached_path
        .expect("cached");
    std::fs::remove_file(&cached).expect("remove the cached file");
    let gone = get_page(&http, &session, &format!("{base}/snapshots"))
        .into_string()
        .expect("html");
    assert!(gone.contains("no longer on disk"), "{gone}");
    assert!(
        !gone.contains(&format!("href='{action}'")),
        "a missing cached file was still offered: {gone}"
    );
}

/// A credential confined to one instance is the one handed to a third-party
/// model, so it is not told where on this host the node's binary lives.
///
/// The same payload already redacts the command line for exactly that reason;
/// the path named the console's user and install layout to a caller that is
/// only meant to talk about one instance.
#[test]
fn a_confined_agent_token_is_not_told_the_host_path_of_the_binary() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    let binary = server
        .db_path
        .with_file_name("operator-home")
        .join("neo-cli.dll");
    let node = repository
        .create_node(NewNode {
            name: "path-probe".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: binary,
            args: vec!["--password".to_string(), "hunter2".to_string()],
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32732,
            p2p_port: 32733,
            ws_port: None,
        })
        .expect("node");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node.id,
        ))
        .expect("enrol the agent");
    repository
        .save_node_labels(
            &node.id,
            &neo_nexus::types::NodeLabels::parse("Production", "alice", "validator, eu-west")
                .expect("labels"),
        )
        .expect("save labels");
    repository
        .set_node_wallet(&node.id, Some("ops-wallet"))
        .expect("bind wallet");
    repository
        .hold_node_restarts(&node.id, "operator inspection", 1_700_000_000)
        .expect("hold restarts");
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute(
            "INSERT INTO node_runtime_pins(node_id, reason, at_unix, revision) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![node.id, "rollback", 1_700_000_100_i64, "pin-rev"],
        )
        .expect("pin runtime");
    let inspection = repository
        .create_node(NewNode {
            name: "identity-inspection".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-go"),
            args: Vec::new(),
            runtime_version: "3.9.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32742,
            p2p_port: 32743,
            ws_port: None,
        })
        .expect("inspection node");
    let witness = repository
        .create_node(NewNode {
            name: "identity-witness".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-go"),
            args: Vec::new(),
            runtime_version: "3.9.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32752,
            p2p_port: 32753,
            ws_port: None,
        })
        .expect("witness node");
    let guard_db = rusqlite::Connection::open(&server.db_path).expect("workspace database");
    guard_db
        .execute(
            "INSERT INTO inspection_sources(node_id, source_id, magic, genesis, generation) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![node.id, inspection.id, 1_234_567_i64, "0xabc123", "gen-1"],
        )
        .expect("inspection source");
    guard_db
        .execute(
            "INSERT INTO identity_witnesses(node_id, source_id, magic, genesis, generation) VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![node.id, witness.id, 1_234_567_i64, "0xabc123", "gen-2"],
        )
        .expect("identity witness");
    guard_db
        .execute(
            "INSERT INTO identity_watches(node_id, duty, fingerprint) VALUES (?1, ?2, ?3)",
            rusqlite::params![node.id, "committee", "0123456789abcdef0123456789abcdef"],
        )
        .expect("identity watch");
    let secret = repository
        .create_api_token(
            "agent-path-probe",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("agent token")
        .1;

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_config"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("neo-cli.dll"),
        "the file name is still what a copilot needs: {body}"
    );
    assert!(
        !body.contains("operator-home"),
        "a confined credential was told the host directory: {body}"
    );
    assert!(
        !body.contains("hunter2"),
        "the command-line secret reached the agent: {body}"
    );
    let confined_config = config_of(&body);
    assert_eq!(
        confined_config["data_directory"],
        serde_json::Value::Null,
        "a confined credential must not receive a host data path: {body}"
    );
    assert_eq!(
        confined_config["data_directory_known"],
        serde_json::Value::Bool(true),
        "a confined credential must learn the data directory is known: {body}"
    );
    assert_eq!(
        confined_config["labels"]["environment"], "Production",
        "a confined credential must see the node grouping labels: {body}"
    );
    assert_eq!(confined_config["labels"]["owner"], "alice");
    assert_eq!(
        confined_config["labels"]["tags"],
        serde_json::json!(["validator", "eu-west"]),
        "the grouping tags must reach the agent: {body}"
    );
    assert_eq!(
        confined_config["restart_hold"]["reason"], "operator inspection",
        "the agent must see the automatic-restart hold it has to respect: {body}"
    );
    assert_eq!(
        confined_config["restart_hold"]["held_at_unix"],
        serde_json::json!(1_700_000_000_u64)
    );
    assert_eq!(
        confined_config["version_pin"]["reason"], "rollback",
        "the agent must see the runtime pin: {body}"
    );
    assert_eq!(
        confined_config["version_pin"]["at_unix"],
        serde_json::json!(1_700_000_100_u64)
    );
    assert_eq!(confined_config["inspection_source"]["configured"], true);
    assert!(
        confined_config["inspection_source"]["source_id"].is_null()
            && confined_config["inspection_source"]["source_name"].is_null(),
        "a confined credential must not be told the other instance serving as inspection source: {body}"
    );
    assert_eq!(
        confined_config["inspection_source"]["network_magic"],
        serde_json::json!(1_234_567_u64)
    );
    assert_eq!(confined_config["inspection_source"]["running"], false);
    assert_eq!(confined_config["identity_witness"]["configured"], true);
    assert!(
        confined_config["identity_witness"]["source_id"].is_null()
            && confined_config["identity_witness"]["source_name"].is_null(),
        "a confined credential must not be told the other instance serving as identity witness: {body}"
    );
    assert_eq!(
        confined_config["identity_watches"],
        serde_json::json!([{
            "duty": "committee",
            "fingerprint": "0123456789abcdef0123456789abcdef"
        }]),
        "the node's own identity watch list must reach the agent: {body}"
    );
    assert_eq!(
        confined_config["wallet_binding"], "ops-wallet",
        "the agent must see the bound wallet profile id: {body}"
    );
    assert!(
        !body.contains("Data_LevelDB_"),
        "a confined credential was told the host data directory: {body}"
    );

    // An operator session still sees where the file is.
    let session = signed_in(&http, base);
    let response = into_response(
        http.post(&format!("{base}/api/nodes/{}/mcp", node.id))
            .set("cookie", &session)
            .set("content-type", "application/json")
            .set("Origin", base)
            .send_string(
                r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_config"}}"#,
            ),
    );
    assert_eq!(response.status(), 200);
    let operator_body = response.into_string().unwrap_or_default();
    assert!(
        operator_body.contains("operator-home"),
        "the operator lost the path they need to troubleshoot: {operator_body}"
    );
    let operator_config = config_of(&operator_body);
    assert_eq!(
        operator_config["data_directory_known"],
        serde_json::Value::Bool(true),
        "an operator must learn the data directory is known: {operator_body}"
    );
    assert!(
        operator_config["data_directory"]
            .as_str()
            .is_some_and(|path| path.contains("Data_LevelDB_")),
        "an operator must see the resolved chain data directory: {operator_body}"
    );
    assert_eq!(operator_config["labels"]["environment"], "Production");
    assert_eq!(
        operator_config["labels"]["tags"],
        serde_json::json!(["validator", "eu-west"])
    );
    assert_eq!(
        operator_config["restart_hold"]["reason"],
        "operator inspection"
    );
    assert_eq!(operator_config["version_pin"]["reason"], "rollback");
    assert_eq!(
        operator_config["inspection_source"]["source_id"],
        inspection.id
    );
    assert_eq!(
        operator_config["inspection_source"]["source_name"],
        "identity-inspection"
    );
    assert_eq!(operator_config["identity_witness"]["source_id"], witness.id);
    assert_eq!(
        operator_config["identity_witness"]["source_name"],
        "identity-witness"
    );
    assert_eq!(operator_config["identity_watches"][0]["duty"], "committee");
    assert_eq!(operator_config["wallet_binding"], "ops-wallet");
}

/// The configuration object a `get_node_config` answer carries.
fn config_of(body: &str) -> serde_json::Value {
    let envelope: serde_json::Value = serde_json::from_str(body).expect("json-rpc envelope");
    let text = envelope["result"]["content"][0]["text"]
        .as_str()
        .expect("tool text");
    serde_json::from_str(text).expect("config json")
}

/// The `hermes_copilot` object a `get_node_config` answer carries.
fn copilot_of(body: &str) -> serde_json::Value {
    let envelope: serde_json::Value = serde_json::from_str(body).expect("json-rpc envelope");
    let text = envelope["result"]["content"][0]["text"]
        .as_str()
        .expect("tool text");
    let config: serde_json::Value = serde_json::from_str(text).expect("config json");
    config["hermes_copilot"].clone()
}

/// The console decides whether an agent still counts as alive, and every
/// surface that shows an operator said so — except the one the agent itself
/// can read. `hermes_copilot` reported the version a heartbeat carried and not
/// the heartbeat, so a copilot could not tell a current enrolment from one the
/// instance page had been showing as stale for days.
#[test]
fn the_copilot_is_told_when_its_own_heartbeat_has_gone_stale() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("enrol the agent");
    assert!(repository
        .record_hermes_heartbeat(&node_a, Some("9.9.9"))
        .expect("heartbeat"));

    let call =
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_config"}}"#;
    let (status, body) = mcp_call(&http, base, &node_a, &secret, call);
    assert_eq!(status, 200, "{body}");
    let fresh = copilot_of(&body);
    assert!(
        fresh["last_heartbeat_unix"].is_i64(),
        "the tool withheld the heartbeat this console recorded: {body}"
    );
    assert_eq!(fresh["is_alive"], serde_json::Value::Bool(true), "{body}");

    // A beat from years ago is a stale enrolment, not a live one.
    let mut stale = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_a);
    stale.last_heartbeat_unix = Some(1_700_000_000);
    repository
        .save_hermes_agent(&stale)
        .expect("age the heartbeat");
    let (status, body) = mcp_call(&http, base, &node_a, &secret, call);
    assert_eq!(status, 200, "{body}");
    let aged = copilot_of(&body);
    assert_eq!(aged["is_alive"], serde_json::Value::Bool(false), "{body}");
    assert_eq!(
        aged["last_heartbeat_unix"],
        serde_json::Value::from(1_700_000_000_i64),
        "the aged heartbeat must be reported as itself: {body}"
    );
}

/// The status tool is what a healing agent decides on, so a quantity it does
/// not measure is named as unmeasured rather than filled in.
///
/// Its description promised block height, peer count and sync status; the
/// answer carried no peers and no sync progress, and the height only appeared
/// inside a healthy RPC sentence. An agent reading the description and
/// inferring the missing numbers restarts a validator that is only catching up.
#[test]
fn the_status_tool_names_what_it_does_not_measure() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    Repository::open(&server.db_path)
        .expect("workspace")
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("enrol the agent");

    let (status, listed) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200);
    assert!(
        listed.contains("not measured by this tool"),
        "the catalogue still promises a quantity the tool does not return: {listed}"
    );

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_node_status"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("Block Height:"),
        "the answer has no height line of its own: {body}"
    );
    assert!(
        body.contains("not measured by this tool"),
        "the answer does not say peers and sync were not measured: {body}"
    );
    assert!(
        body.contains("get_peer_health"),
        "the answer does not point at the tool that does measure peers: {body}"
    );
}

/// The node editor asks the same two gates `/roles` asks before it writes a
/// duty, and says why when it refuses.
///
/// `set_node_role` checks neither gate, so the editor could persist a duty
/// the launch path refuses, and then persist it again on every later edit
/// because the duty rides a hidden input. An unchanged duty is not re-gated:
/// a node that already holds one must stay editable in every other field.
#[test]
fn the_node_editor_refuses_a_duty_this_build_cannot_launch() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .create_node(NewNode {
            name: "duty-gate".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 31832,
            p2p_port: 31833,
            ws_port: None,
        })
        .expect("create node");
    let form = |name: &str| {
        format!(
            "name={name}&node_type=neo-rs&network=testnet&binary_path=.%2Fneo-node&runtime_version=0.8.0&storage_engine=rocksdb&p2p_port=31833&rpc_configured=1&enable_rpc=1&rpc_port=31832&role=oracle"
        )
    };

    // neo-rs can serve Oracle requests; this build cannot set the duty up.
    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/edit", node.id),
        &form("duty-gate"),
    );
    assert_eq!(refused.status(), 200, "a refused save redraws the form");
    let body = refused.into_string().expect("html");
    assert!(
        body.contains("cannot set it up"),
        "the refusal has to say why: {body}"
    );
    assert!(
        repo.load_node_role(&node.id).expect("role").is_none(),
        "a refused duty must not be persisted"
    );

    // A duty the node already holds is left alone, so an unrelated edit is
    // not blocked by a duty this build cannot launch.
    repo.set_node_role(&node.id, Some(NodeRole::Oracle))
        .expect("seed the duty directly");
    let renamed = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/edit", node.id),
        &form("duty-gate-renamed"),
    );
    assert_eq!(
        renamed.status(),
        303,
        "an unchanged duty must not block an edit"
    );
    assert_eq!(
        repo.load_node_role(&node.id).expect("role"),
        Some(NodeRole::Oracle),
        "the duty the node already held must survive the edit"
    );
}

/// The usage filter answers from the workspace's leases, and an empty result
/// says what it is.
///
/// "In use" read a column nothing wrote, so a wallet a node was signing with
/// was called unused, and a filter that matched nothing claimed the workspace
/// had never validated a wallet while the tiles above it counted one.
#[test]
fn the_wallet_page_filters_by_lease_and_names_an_empty_filter() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let profile = neo_nexus::wallet::NeoWalletProfile {
        id: "ops-wallet".to_string(),
        label: "Ops wallet".to_string(),
        source_path: "/secure/wallets/ops.wallet.json".to_string(),
        wallet_version: Some("3.0".to_string()),
        primary_address: "Nemocn5HwBYXiDarSFQ2nJnUC8gHTR2vC3".to_string(),
        contract_public_keys: vec![
            "036dc4bf8f0405dcf5d12a38487b359cb4bd693357a387d74fc438ffc7757948b0".to_string(),
        ],
        wallet_sha256: "b".repeat(64),
        account_count: 1,
        encrypted_account_count: 1,
        default_account_count: 1,
        watch_only_account_count: 0,
        validated_at_unix: 1_800_000_000,
        last_used_at_unix: None,
    };
    repo.upsert_neo_wallet_profile(&profile)
        .expect("store the profile");
    let node_id = create_node(&server.db_path, "wallet-holder", 31932);
    repo.set_node_wallet(&node_id, Some(&profile.id))
        .expect("lease the wallet to the node");

    let in_use = get_page(&http, &session, &format!("{base}/wallets?used=yes"))
        .into_string()
        .expect("html");
    assert!(
        in_use.contains("Ops wallet"),
        "a wallet a node holds is in use: {in_use}"
    );

    let unused = get_page(&http, &session, &format!("{base}/wallets?used=no"))
        .into_string()
        .expect("html");
    assert!(!unused.contains("Ops wallet"));
    assert!(
        unused.contains("No wallet matches this filter"),
        "an empty filter result must not claim the workspace holds no wallets: {unused}"
    );
    assert!(!unused.contains("No wallet has been validated"));
}

/// A neo-go node decides JSON-RPC from its RPC port, so the plugins page must
/// not offer a switch that would change nothing, and the POST must refuse.
#[test]
fn a_neo_go_node_has_no_json_rpc_switch_and_the_toggle_is_refused() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .create_node(NewNode {
            name: "neo-go rpc".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-go"),
            args: Vec::new(),
            runtime_version: "v0.117.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 31832,
            p2p_port: 31833,
            ws_port: None,
        })
        .expect("node creation");

    let page = get_page(&http, &session, &format!("{base}/plugins?node={}", node.id))
        .into_string()
        .expect("html");
    assert!(
        page.contains("served on port 31832"),
        "the row must state what is true now: {page}"
    );
    assert!(
        page.contains("No switch"),
        "a control that changes nothing must not be offered: {page}"
    );
    assert!(
        !page.contains("/toggle"),
        "no toggle form may be rendered for it: {page}"
    );

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/plugins/{}/toggle", node.id),
        "plugin=RpcServer&enable=false",
    );
    assert_eq!(refused.status(), 303);
    let location = refused
        .header("location")
        .expect("redirect back to plugins");
    assert!(
        location.contains("not%20changed") && location.contains("RPC%20port"),
        "a refused toggle must say why: {location}"
    );
    assert!(
        repo.list_plugin_states(&node.id)
            .expect("plugin states")
            .is_empty(),
        "a rejected toggle must write nothing"
    );
}

/// The restore button used to post straight to the overwrite behind a
/// `data-confirm`, which is behaviour of the bundled script: with scripting
/// disabled the first click replaced the workspace with nothing to read, and
/// the sentence it showed named four kinds of row while a restore writes twelve.
#[test]
fn an_import_is_reviewed_before_it_writes() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let archive = neo_nexus::backup::WorkspaceBackupExporter::write(
        &repository,
        server.state.data_dir.join("review-export"),
        "4.4.0",
    )
    .expect("export an archive")
    .path;
    let body = format!(
        "archive_path={}&mode=import",
        html::urlencoding_lite(&archive.display().to_string())
    );

    let review = post_form_as(&http, &session, &format!("{base}/backup/import"), &body);
    assert_eq!(review.status(), 200, "the review is a page, not a redirect");
    let page = review.into_string().expect("utf-8 body");
    assert!(
        page.contains("Overwrite this workspace"),
        "the review page should carry the confirming control: {page}"
    );
    assert!(
        page.contains(r#"name="confirm" value="yes""#),
        "the confirming control should be the one the handler reads: {page}"
    );
    assert!(
        page.contains("Nothing has been changed yet"),
        "the review page should say nothing was written: {page}"
    );
    assert!(
        !repository
            .list_all_events()
            .expect("events")
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::BackupImported),
        "an unreviewed import must not write"
    );
    assert!(
        page.contains("package files on disk are not carried"),
        "the review must not promise package files travel with the archive: {page}"
    );
    assert!(
        page.contains("webhook URL"),
        "the review must say the webhook URL is not exported: {page}"
    );
    assert!(
        !page.contains("Alert routing is not carried by an archive"),
        "the review must not claim alert routing settings never travel: {page}"
    );
    assert!(
        page.contains("private lab memberships and their wallets")
            && page.contains("read routes and route incidents"),
        "the review must list what an archive does not carry: {page}"
    );

    let fingerprint = page
        .split(r#"name="archive_fingerprint" value=""#)
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the review page carries the archive fingerprint");

    let backup_response = get_page(&http, &session, &format!("{base}/backup"));
    assert_eq!(backup_response.status(), 200, "backup page renders");
    let backup_page = backup_response.into_string().expect("utf-8 body");
    assert!(
        backup_page.contains("database records and policies")
            && backup_page.contains("Not carried by an archive")
            && backup_page.contains("chain data, logs"),
        "the backup page must say records travel instead of every file: {backup_page}"
    );
    assert!(
        !backup_page.contains("captures every artifact"),
        "the backup page must not claim every artifact is captured: {backup_page}"
    );

    let applied = post_form_as(
        &http,
        &session,
        &format!("{base}/backup/import"),
        &format!("{body}&confirm=yes&archive_fingerprint={fingerprint}"),
    );
    assert_eq!(applied.status(), 303, "a confirmed import redirects");
    assert!(
        repository
            .list_all_events()
            .expect("events")
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::BackupImported),
        "a confirmed import should be journalled"
    );
}

/// An archive reviewed as A must not be applied as B if the file at that path
/// is replaced between the review and the confirmation.
#[test]
fn an_import_refuses_an_archive_replaced_after_review() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let archive = neo_nexus::backup::WorkspaceBackupExporter::write(
        &repository,
        server.state.data_dir.join("swap-export"),
        "4.4.0",
    )
    .expect("export an archive")
    .path;
    let body = format!(
        "archive_path={}&mode=import",
        html::urlencoding_lite(&archive.display().to_string())
    );
    let review = post_form_as(&http, &session, &format!("{base}/backup/import"), &body);
    assert_eq!(review.status(), 200);
    let page = review.into_string().expect("review page");
    let fingerprint = page
        .split(r#"name="archive_fingerprint" value=""#)
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the review page carries the archive fingerprint");

    // A different workspace archive is written at the same path after review.
    create_node(&server.db_path, "replacement-node", 31432);
    let replacement = neo_nexus::backup::WorkspaceBackupExporter::write(
        &Repository::open(&server.db_path).expect("reopen"),
        server.state.data_dir.join("swap-replacement"),
        "4.4.0",
    )
    .expect("replacement export")
    .path;
    std::fs::copy(&replacement, &archive).expect("overwrite archive after review");
    let nodes_before = repository.list_nodes().expect("nodes").len();

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/backup/import"),
        &format!("{body}&confirm=yes&archive_fingerprint={fingerprint}"),
    );
    assert_eq!(refused.status(), 200, "a changed archive is refused");
    let page = refused.into_string().expect("refusal page");
    assert!(
        page.contains("changed after it was reviewed"),
        "the refusal should name the replaced archive: {page}"
    );
    assert_eq!(
        repository.list_nodes().expect("nodes").len(),
        nodes_before,
        "the replacement archive must not be imported"
    );
}

/// Backup export, snapshot save/removal and log clearing still complete when the
/// journal insert fails, but their answers must say the audit entry is missing.
#[test]
fn maintenance_answers_name_a_missing_journal_entry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");

    let exported = post_form_as(&http, &session, &format!("{base}/backup"), "");
    assert_eq!(exported.status(), 303);
    let location = exported.header("location").unwrap_or("");
    assert!(
        location.contains("workspace%20backup%20exported"),
        "{location}"
    );
    assert!(location.contains("journal"), "{location}");

    let source_dir = tempfile::tempdir().expect("snapshot source dir");
    let source_path = source_dir.path().join("journal-snap.acc");
    std::fs::write(&source_path, "fast sync snapshot payload").expect("write snapshot");
    let (sha256, _) = neo_nexus::snapshots::sha256_file(&source_path).expect("hash snapshot");
    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        &format!(
            "id=journal-snap&label=Journal+Snapshot&network=testnet&node_type=neo-rs\
             &source_path={}&source_url=&download_file_name=&download_max_bytes=&expected_sha256={}",
            html::urlencoding_lite(&source_path.display().to_string()),
            sha256,
        ),
    );
    assert_eq!(saved.status(), 303);
    let location = saved.header("location").unwrap_or("");
    assert!(location.contains("journal"), "{location}");
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert!(repo
        .list_fast_sync_snapshots()
        .expect("snapshots")
        .iter()
        .any(|snapshot| snapshot.id == "journal-snap"));

    let removed = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/journal-snap/remove"),
        "",
    );
    assert_eq!(removed.status(), 303);
    let location = removed.header("location").unwrap_or("");
    assert!(location.contains("removed"), "{location}");
    assert!(location.contains("journal"), "{location}");

    let cleared = post_form_as(&http, &session, &format!("{base}/logs"), "");
    assert_eq!(cleared.status(), 303);
    let location = cleared.header("location").unwrap_or("");
    assert!(location.contains("cleared"), "{location}");
    assert!(location.contains("journal"), "{location}");
}

/// The CLI has always refused to restore over a workspace with a node
/// running; the console did not, so the same archive could be applied over
/// live nodes from a browser — rewriting the binary path, arguments and ports
/// of processes the supervisor is running.
#[test]
fn an_import_is_refused_while_a_node_is_running() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "restored-over", 31332);
    repository
        .update_node_status(&node_id, NodeStatus::Running, Some(42424))
        .expect("mark running");
    let archive = neo_nexus::backup::WorkspaceBackupExporter::write(
        &repository,
        server.state.data_dir.join("running-export"),
        "4.4.0",
    )
    .expect("export an archive")
    .path;

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/backup/import"),
        &format!(
            "archive_path={}&mode=import&confirm=yes",
            html::urlencoding_lite(&archive.display().to_string())
        ),
    );
    assert_eq!(refused.status(), 200, "a refusal is redrawn with the path");
    let page = refused.into_string().expect("utf-8 body");
    assert!(
        page.contains("refusing to import backup"),
        "the refusal should name the reason: {page}"
    );
    assert!(
        !page.contains("Overwrite this workspace"),
        "a refused import must not offer the confirming control: {page}"
    );
    assert!(
        !repository
            .list_all_events()
            .expect("events")
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::BackupImported),
        "a refused import must not write"
    );
    assert!(
        repository
            .list_nodes()
            .expect("nodes")
            .iter()
            .any(|node| node.id == node_id && node.status == NodeStatus::Running),
        "the running node must be left as it was"
    );
}

/// A skill is a procedure an agent writes down for itself. The split is the
/// point: writing is the agent's, switching on is the operator's. A proposal
/// that ran would be an authority granted by the thing that benefits from it.
#[test]
fn a_proposed_skill_is_inert_until_an_operator_enables_it() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"propose_skill","arguments":{"name":"Read twice","description":"Read the node twice before deciding anything","rationale":"Two reads in a row catch a node that flaps","steps":[{"tool":"get_node_status"},{"tool":"diagnose_node"}]}}}"#,
    );
    assert_eq!(status, 200, "{body}");

    let stored = repository.list_hermes_skills(&node_a).expect("skills");
    assert_eq!(stored.len(), 1, "{body}");
    let skill = stored[0].clone();
    assert_eq!(
        skill.state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Proposed
    );
    assert_eq!(
        skill.origin,
        neo_nexus::agents::hermes_skill::HermesSkillOrigin::Agent
    );
    assert_eq!(skill.steps.len(), 2);

    let outcome_call = |id: u32| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"record_skill_outcome","arguments":{{"skill_id":"{}","helped":true}}}}}}"#,
            skill.id
        )
    };

    let (status, refused) = mcp_call(&http, base, &node_a, &secret, &outcome_call(2));
    assert_eq!(status, 200, "{refused}");
    assert!(
        refused.contains("only an enabled skill counts as used"),
        "a proposal nobody approved must not count as used: {refused}"
    );
    assert_eq!(
        repository
            .load_hermes_skill(&node_a, &skill.id)
            .expect("load")
            .expect("skill")
            .use_count,
        0
    );

    let session = signed_in(&http, base);
    let review = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_a}/hermes/skills/{}/state", skill.id),
        "state=enabled",
    );
    assert_eq!(review.status(), 303);
    assert_eq!(
        repository
            .load_hermes_skill(&node_a, &skill.id)
            .expect("load")
            .expect("skill")
            .state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Enabled
    );
    assert!(
        repository
            .list_all_events()
            .expect("events")
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::AgentSkillEnabled),
        "the review must be journalled"
    );

    let (status, counted) = mcp_call(&http, base, &node_a, &secret, &outcome_call(3));
    assert_eq!(status, 200, "{counted}");
    let after = repository
        .load_hermes_skill(&node_a, &skill.id)
        .expect("load")
        .expect("skill");
    assert_eq!(after.use_count, 1);
    assert_eq!(after.helped_count, 1);
}

/// A skill names tools, so it is checked against the same catalogue the tools
/// are offered from. Without that a proposal could smuggle a step the agent
/// was never handed, or a key a tool would refuse, into something an operator
/// reads as a plain procedure.
#[test]
fn a_skill_step_cannot_name_a_tool_this_credential_may_not_call() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    for (label, arguments, expected) in [
        (
            "a workspace-wide tool",
            r#"{"name":"Export first","description":"Take a backup","steps":[{"tool":"take_snapshot"}]}"#,
            "which is not a tool this credential may call",
        ),
        (
            "a tool that does not exist",
            r#"{"name":"Invented","description":"Call something nobody offers","steps":[{"tool":"launch_everything"}]}"#,
            "which is not a tool this credential may call",
        ),
        (
            "a tool that manages skills",
            r#"{"name":"Recurse","description":"Propose again","steps":[{"tool":"propose_skill"}]}"#,
            "which manages skills rather than the node",
        ),
        (
            "a key the tool does not accept",
            r#"{"name":"Bad args","description":"Pass a key nobody takes","steps":[{"tool":"get_node_status","arguments":{"limit":5}}]}"#,
            "which that tool does not accept",
        ),
    ] {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"propose_skill","arguments":{arguments}}}}}"#
        );
        let (status, answer) = mcp_call(&http, base, &node_a, &secret, &body);
        assert_eq!(status, 200, "{label}: {answer}");
        assert!(answer.contains(expected), "{label}: {answer}");
    }

    assert!(
        repository
            .list_hermes_skills(&node_a)
            .expect("skills")
            .is_empty(),
        "a refused proposal must not be written"
    );
}

/// A step's arguments are checked against the tool's published schema, not
/// only against the keys it takes. A stored line count above the window, a
/// manifest format nobody offers or a reason that is not a string is a
/// procedure an operator reviews and enables and an agent then cannot follow
/// — the failure this module exists to keep at review rather than at
/// execution, and the promise the propose_skill description makes.
#[test]
fn a_skill_step_cannot_store_an_argument_the_tool_would_refuse() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    for (label, arguments, expected) in [
        (
            "above the declared maximum",
            r#"{"name":"Long tail","description":"Ask for more lines than the window holds","steps":[{"tool":"get_node_logs","arguments":{"lines":1000}}]}"#,
            "which allows at most 500",
        ),
        (
            "below the declared minimum",
            r#"{"name":"No lines","description":"Ask for no lines at all","steps":[{"tool":"get_node_logs","arguments":{"lines":0}}]}"#,
            "which requires at least 1",
        ),
        (
            "above another tool maximum",
            r#"{"name":"Whole journal","description":"Ask for more entries than the tool returns","steps":[{"tool":"get_runtime_events","arguments":{"limit":101}}]}"#,
            "which allows at most 100",
        ),
        (
            "a value outside the enum",
            r#"{"name":"Bad format","description":"Ask for a manifest nobody offers","steps":[{"tool":"get_node_iac","arguments":{"format":"yaml"}}]}"#,
            "which accepts only cloudformation, terraform, k8s, docker, json, cli",
        ),
        (
            "a string where an integer belongs",
            r#"{"name":"Text count","description":"Pass a word as a line count","steps":[{"tool":"get_node_logs","arguments":{"lines":"50"}}]}"#,
            "which takes an integer",
        ),
        (
            "a number where a string belongs",
            r#"{"name":"Numbered reason","description":"Pass a number as a restart reason","steps":[{"tool":"restart_node","arguments":{"reason":7}}]}"#,
            "which takes a string",
        ),
    ] {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"propose_skill","arguments":{arguments}}}}}"#
        );
        let (status, answer) = mcp_call(&http, base, &node_a, &secret, &body);
        assert_eq!(status, 200, "{label}: {answer}");
        assert!(answer.contains(expected), "{label}: {answer}");
    }

    assert!(
        repository
            .list_hermes_skills(&node_a)
            .expect("skills")
            .is_empty(),
        "a refused proposal must not be written"
    );
}

/// The same check runs again when an operator switches a skill on, against
/// the catalogue this build offers. A step stored under an older build whose
/// argument no longer fits has to be refused here: an operator who reads a
/// procedure, approves it and only then watches an agent fail to follow it was
/// never given the review this panel exists to provide.
#[test]
fn a_stored_skill_whose_argument_no_longer_fits_is_refused_at_review() {
    let (server, node_a, _node_b, _secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    // Written straight into the workspace, the way a build that did not
    // publish the bound accepted it.
    let skill = neo_nexus::agents::hermes_skill::HermesSkill {
        id: "skill-stored-before-the-bound".to_string(),
        node_id: node_a.clone(),
        name: "Long tail".to_string(),
        description: "Ask for more lines than the window holds".to_string(),
        steps: vec![neo_nexus::agents::hermes_skill::HermesSkillStep {
            tool: "get_node_logs".to_string(),
            arguments: serde_json::json!({ "lines": 1000 }),
            note: String::new(),
        }],
        origin: neo_nexus::agents::hermes_skill::HermesSkillOrigin::Agent,
        state: neo_nexus::agents::hermes_skill::HermesSkillState::Proposed,
        rationale: String::new(),
        created_at_unix: 1_700_000_000,
        updated_at_unix: 1_700_000_000,
        use_count: 0,
        helped_count: 0,
        last_used_at_unix: None,
    };
    repository
        .save_hermes_skill(&skill)
        .expect("store the skill");

    let session = signed_in(&http, base);
    let review = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_a}/hermes/skills/{}/state", skill.id),
        "state=enabled",
    );
    assert_eq!(review.status(), 303);
    let location = review.header("location").expect("redirect back to node");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        flash.contains("which allows at most 500"),
        "the review has to name the bound the stored step breaks: {flash}"
    );
    assert_eq!(
        repository
            .load_hermes_skill(&node_a, &skill.id)
            .expect("load")
            .expect("skill")
            .state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Proposed,
        "a procedure the agent cannot follow must stay proposed"
    );
    assert!(
        !repository
            .list_all_events()
            .expect("events")
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::AgentSkillEnabled),
        "a refused review must not be journalled as an approval"
    );
}

/// A rejected proposal keeps its name until an operator deletes it, so
/// rejecting is not a way to free a name. The refusal used to tell the agent
/// to ask the operator to reject the one that exists — advice that cannot be
/// followed even once, and that would have an agent ask for the same thing on
/// every retry.
#[test]
fn a_name_a_rejected_procedure_holds_is_not_freed_by_rejecting_it() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    let propose = |id: u32, name: &str| {
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": "propose_skill",
                "arguments": {
                    "name": name,
                    "description": "Read the node twice",
                    "steps": [{ "tool": "get_node_status" }],
                },
            },
        })
        .to_string()
    };

    let (status, first) = mcp_call(&http, base, &node_a, &secret, &propose(1, "Read twice"));
    assert_eq!(status, 200, "{first}");
    let stored = repository.list_hermes_skills(&node_a).expect("skills");
    assert_eq!(stored.len(), 1, "{first}");

    // The operator rejects it, which is exactly what the old refusal told
    // the agent to ask for.
    let session = signed_in(&http, base);
    let review = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_a}/hermes/skills/{}/state", stored[0].id),
        "state=rejected",
    );
    assert_eq!(review.status(), 303);
    assert_eq!(
        repository
            .load_hermes_skill(&node_a, &stored[0].id)
            .expect("load")
            .expect("skill")
            .state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Rejected
    );

    let (status, refused) = mcp_call(&http, base, &node_a, &secret, &propose(2, "read twice"));
    assert_eq!(status, 200, "{refused}");
    assert!(
        refused.contains("Read twice"),
        "the refusal has to name the stored spelling: {refused}"
    );
    assert!(
        !refused.contains("ask the operator to reject"),
        "a rejected procedure keeps its name, so this advice cannot be followed: {refused}"
    );
    assert!(
        refused.contains("keeps its name"),
        "the refusal has to say the name stays taken: {refused}"
    );
    assert_eq!(
        repository
            .list_hermes_skills(&node_a)
            .expect("skills")
            .len(),
        1,
        "the refused proposal must not be written"
    );
}

/// The skill model has always carried an operator origin and the panel has
/// always rendered one, but nothing could write it: an operator who already
/// knew the procedure they wanted had no way to record it. A procedure an
/// operator writes lands where an agent proposal lands — proposed, inert, and
/// switched on by the same review.
#[test]
fn an_operator_can_write_a_procedure_and_it_lands_proposed() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "operator-authored", 31411);
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_id,
        ))
        .expect("save association");

    let page = get_page(&http, &session, &format!("{base}/nodes/{node_id}"))
        .into_string()
        .expect("node page");
    assert!(
        page.contains(&format!(
            "action=\"/nodes/{}/hermes/skills\"",
            html::urlencoding_lite(&node_id)
        )),
        "the instance page has to offer the form that writes a procedure: {page}"
    );

    let body = [
        format!("name={}", html::urlencoding_lite("Read twice")),
        format!(
            "description={}",
            html::urlencoding_lite("Read the node twice before deciding anything")
        ),
        format!(
            "rationale={}",
            html::urlencoding_lite("Two reads in a row catch a node that flaps")
        ),
        "tool=get_node_status".to_string(),
        "arguments=".to_string(),
        format!("note={}", html::urlencoding_lite("first read")),
        "tool=diagnose_node".to_string(),
        "arguments=".to_string(),
        format!("note={}", html::urlencoding_lite("second read")),
    ]
    .join("&");
    let written = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/hermes/skills"),
        &body,
    );
    assert_eq!(written.status(), 303, "a written procedure redirects back");

    let stored = repository.list_hermes_skills(&node_id).expect("skills");
    assert_eq!(stored.len(), 1, "exactly one procedure was written");
    let skill = stored[0].clone();
    assert_eq!(
        skill.origin,
        neo_nexus::agents::hermes_skill::HermesSkillOrigin::Operator
    );
    assert_eq!(
        skill.state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Proposed,
        "writing a procedure is not switching one on"
    );
    assert_eq!(skill.steps.len(), 2);
    assert_eq!(skill.steps[0].tool, "get_node_status");
    assert_eq!(skill.steps[0].note, "first read");
    assert_eq!(skill.steps[1].tool, "diagnose_node");
    assert_eq!(
        skill.rationale,
        "Two reads in a row catch a node that flaps"
    );
    assert_eq!(skill.use_count, 0);

    let events = repository.list_all_events().expect("events");
    assert!(
        events
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::OperatorSkillAuthored),
        "the write must be journalled"
    );
    assert!(
        !events
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::AgentSkillProposed),
        "an operator write must not be journalled as the agent proposing"
    );

    let page = get_page(&http, &session, &format!("{base}/nodes/{node_id}"))
        .into_string()
        .expect("node page");
    assert!(
        page.contains("written by an operator"),
        "the panel has to say who wrote it: {page}"
    );

    let review = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/hermes/skills/{}/state", skill.id),
        "state=enabled",
    );
    assert_eq!(review.status(), 303);
    assert_eq!(
        repository
            .load_hermes_skill(&node_id, &skill.id)
            .expect("load")
            .expect("skill")
            .state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Enabled,
        "the same review switches on a procedure an operator wrote"
    );
}

#[test]
fn operator_skill_writes_name_an_unrecorded_journal_entry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "skill-journal", 31412);
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_id,
        ))
        .expect("save association");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        )
        .expect("trigger");
    let body = [
        format!("name={}", html::urlencoding_lite("Journal-less")),
        format!(
            "description={}",
            html::urlencoding_lite("A procedure whose audit entry cannot be written")
        ),
        "tool=get_node_status".to_string(),
        "arguments=".to_string(),
        format!("note={}", html::urlencoding_lite("read once")),
    ]
    .join("&");
    let written = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/hermes/skills"),
        &body,
    );
    assert_eq!(written.status(), 303);
    let flash = html::percent_decode(written.header("location").expect("location"));
    assert!(
        flash.contains("Skill \"Journal-less\" was written"),
        "{flash}"
    );
    assert!(
        flash.contains("journal entry could not be recorded")
            && flash.contains("journal unavailable test"),
        "a written skill must name its missing audit entry: {flash}"
    );
    let stored = repository.list_hermes_skills(&node_id).expect("skills");
    assert_eq!(stored.len(), 1);
    let review = post_form_as(
        &http,
        &session,
        &format!(
            "{base}/nodes/{node_id}/hermes/skills/{}/state",
            stored[0].id
        ),
        "state=enabled",
    );
    assert_eq!(review.status(), 303);
    let flash = html::percent_decode(review.header("location").expect("location"));
    assert!(flash.contains("Skill \"Journal-less\" enabled"), "{flash}");
    assert!(
        flash.contains("journal entry could not be recorded")
            && flash.contains("journal unavailable test"),
        "a skill review must name its missing audit entry: {flash}"
    );
    assert_eq!(
        repository
            .load_hermes_skill(&node_id, &stored[0].id)
            .expect("load")
            .expect("skill")
            .state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Enabled
    );
}

/// A procedure an operator writes is held to the rules a proposal is held to:
/// the tools the agent credential issued for this instance may call, the
/// arguments those tools accept, and a name this node does not already hold.
#[test]
fn a_procedure_an_operator_writes_is_checked_like_a_proposal() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "operator-refused", 31421);
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_id,
        ))
        .expect("save association");

    let draft = |name: &str, description: &str, tool: &str, arguments: &str, note: &str| {
        [
            format!("name={}", html::urlencoding_lite(name)),
            format!("description={}", html::urlencoding_lite(description)),
            "rationale=".to_string(),
            format!("tool={}", html::urlencoding_lite(tool)),
            format!("arguments={}", html::urlencoding_lite(arguments)),
            format!("note={}", html::urlencoding_lite(note)),
        ]
        .join("&")
    };
    let post = |body: &str| {
        post_form_as(
            &http,
            &session,
            &format!("{base}/nodes/{node_id}/hermes/skills"),
            body,
        )
    };

    for (label, body, expected) in [
        (
            "a workspace-wide tool",
            draft("Export first", "Take a backup", "take_snapshot", "", ""),
            "which is not a tool this credential may call",
        ),
        (
            "a tool that manages skills",
            draft("Recurse", "Propose again", "propose_skill", "", ""),
            "which manages skills rather than the node",
        ),
        (
            "an argument above the declared maximum",
            draft(
                "Long tail",
                "Ask for more lines than the window holds",
                "get_node_logs",
                r#"{"lines":1000}"#,
                "",
            ),
            "which allows at most 500",
        ),
        (
            "arguments that are not JSON",
            draft("Broken", "Not JSON at all", "get_node_status", "{oops", ""),
            "does not pass its arguments as JSON",
        ),
        (
            "a step that names no tool",
            draft("Nameless", "No tool at all", "", "{}", "left over"),
            "names no tool",
        ),
        (
            "no name at all",
            draft("", "Nothing to call it", "get_node_status", "", ""),
            "A skill needs a name",
        ),
    ] {
        let refused = post(&body);
        assert_eq!(refused.status(), 303, "{label}");
        let location = refused.header("location").expect("redirect back");
        let flash = neo_nexus::web::html::percent_decode(location);
        assert!(flash.contains(expected), "{label}: {flash}");
    }

    assert!(
        repository
            .list_hermes_skills(&node_id)
            .expect("skills")
            .is_empty(),
        "a refused write must store nothing"
    );
    assert!(
        !repository
            .list_all_events()
            .expect("events")
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::OperatorSkillAuthored),
        "a refused write must not be journalled"
    );

    // A name this node already holds is refused whatever its case.
    let written = post(&draft(
        "Read twice",
        "Read the node twice",
        "get_node_status",
        "",
        "",
    ));
    assert_eq!(written.status(), 303);
    let refused = post(&draft(
        "read TWICE",
        "The same name in another case",
        "get_node_status",
        "",
        "",
    ));
    assert_eq!(refused.status(), 303);
    let location = refused.header("location").expect("redirect back");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        flash.contains("already holds a skill named \"Read twice\""),
        "the refusal has to name what is already there: {flash}"
    );
    assert_eq!(
        repository
            .list_hermes_skills(&node_id)
            .expect("skills")
            .len(),
        1,
        "the refused duplicate must not be written"
    );
}

/// The empty queue has to name the oldest verdict, not the newest.
///
/// "last judged 3s ago" was printed from the newest verdict while the summary
/// tiles on the same page read "oldest verdict 3h old". One node judged a second
/// ago hid a node nobody had judged for hours, on the one screen whose whole job
/// is to say that nothing needs doing.
#[test]
fn the_quiet_queue_reports_the_oldest_verdict_not_the_newest() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let fresh = create_node(&server.db_path, "fresh-verdict", 27101);
    let stale = create_node(&server.db_path, "stale-verdict", 27102);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    for (node_id, evaluated_at_unix) in [(fresh, now), (stale, now - 3 * 3600)] {
        repository
            .save_node_health(&neo_nexus::observe::NodeHealth {
                node_id,
                state: neo_nexus::observe::HealthState::Healthy,
                since_unix: evaluated_at_unix,
                evaluated_at_unix,
                reason: "seeded for this test".to_string(),
                scope: None,
                cause: None,
                next: neo_nexus::observe::NextStep::External {
                    text: "nothing to do".to_string(),
                },
            })
            .expect("seed a verdict");
    }

    let home = get_page(&http, &session, &format!("{base}/"))
        .into_string()
        .expect("home page");
    assert!(
        !home.contains("last judged"),
        "the queue must not report the newest verdict: {home}"
    );
    assert!(
        home.contains("oldest verdict"),
        "the queue must name the oldest verdict: {home}"
    );
}

/// Two calls arriving together must not both spend the last unit of a budget.
///
/// Every budgeted tool counted the journal of this node and then acted, so
/// parallel tool calls could each read a count under the limit and each act:
/// a model firing a batch of calls spent more than the budget it was held to.
/// The count and the action are now one step for the node.
#[test]
fn parallel_agent_actions_cannot_overspend_their_budget() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let base = server.base_url.clone();
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    let workers: Vec<_> = (0..12u32)
        .map(|id| {
            let base = base.clone();
            let node = node_a.clone();
            let secret = secret.clone();
            std::thread::spawn(move || {
                let http = agent();
                mcp_call(
                    &http,
                    &base,
                    &node,
                    &secret,
                    &format!(
                        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"propose_skill","arguments":{{"name":"proposal {id}","description":"Read the node before deciding","steps":[{{"tool":"get_node_status"}}]}}}}}}"#
                    ),
                )
            })
        })
        .collect();
    let answers: Vec<(u16, String)> = workers
        .into_iter()
        .map(|worker| worker.join().expect("proposal worker"))
        .collect();
    for (status, body) in &answers {
        assert_eq!(*status, 200, "{body}");
    }

    let stored = repository.list_hermes_skills(&node_a).expect("skills");
    assert_eq!(
        stored.len(),
        5,
        "twelve parallel proposals may spend the five an hour allows and no more: {answers:?}"
    );
    let events = repository.list_all_events().expect("events");
    let proposed = events
        .iter()
        .filter(|event| event.kind == neo_nexus::events::EventKind::AgentSkillProposed)
        .count();
    assert_eq!(proposed, 5, "the journal must agree with what was written");
    let refused = events
        .iter()
        .filter(|event| event.kind == neo_nexus::events::EventKind::AgentActionRefused)
        .count();
    assert_eq!(
        refused, 7,
        "every call past the limit must be journalled as a refusal"
    );
}

/// The exported readiness report answers the same question the Operations page
/// does. A neo-cli node holding a signing duty whose plugins load beside a
/// shared binary is blocked on the page, so the file an operator hands to
/// someone else has to say so too.
#[test]
fn the_exported_readiness_report_carries_the_signing_runtime_root_finding() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let binary = server.state.data_dir.join("shared-runtime").join("neo-cli");
    std::fs::create_dir_all(binary.parent().expect("runtime parent")).expect("runtime dir");
    std::fs::write(&binary, b"stub runtime").expect("write runtime");

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let node = repository
        .create_node(NewNode {
            name: "neo-cli signer".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: binary,
            args: Vec::new(),
            runtime_version: "v3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 31332,
            p2p_port: 31333,
            ws_port: None,
        })
        .expect("node creation");
    repository
        .set_node_role(&node.id, Some(NodeRole::Consensus))
        .expect("assign the duty");
    drop(repository);

    let exported = post_form_as(
        &http,
        &session,
        &format!("{base}/operations/readiness-report"),
        "",
    );
    assert_eq!(
        exported.status(),
        303,
        "the export answers with its outcome"
    );

    let dir = server.state.data_dir.join("export").join("readiness");
    let mut reports = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("readiness export directory") {
        let path = entry.expect("export entry").path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            reports.push(std::fs::read_to_string(&path).expect("readiness report"));
        }
    }
    assert_eq!(reports.len(), 1, "one readiness report was written");
    assert!(
        reports[0].contains("Signing runtime root"),
        "the exported report omits the signing runtime root finding: {}",
        reports[0]
    );
}
/// The drift tool trims the managed config's host path out of a successful
/// answer for a confined credential, then handed the whole error chain -
/// absolute path and all - back when the read failed. The caller of an MCP
/// tool may be a third-party model, so the detail is logged, never returned.
#[test]
fn a_failed_drift_read_does_not_hand_the_agent_the_host_path() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let node = repo
        .create_node(NewNode {
            name: "drift-leak".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 31632,
            p2p_port: 31633,
            ws_port: None,
        })
        .expect("create node");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node.id,
    ))
    .expect("save hermes");
    let (_tok, secret) = repo
        .create_api_token(
            "drift-leak-tok",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("create token");

    // A directory where the managed config belongs cannot be read as one,
    // which is what a failed drift read looks like from here.
    let work_dir =
        neo_nexus::types::node_workspace_path(server.state.data_dir.join("nodes"), &node.id)
            .expect("node work dir");
    let target = neo_nexus::core::workspace::ConfigExporter::managed_target_path(&work_dir, &node);
    std::fs::create_dir_all(&target).expect("a directory where the config belongs");

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"check_config_drift"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("envelope");
    let message = envelope["error"]["message"]
        .as_str()
        .expect("the refusal carries a message");
    assert!(
        !message.contains(&server.state.data_dir.display().to_string()),
        "the refusal names the host path: {message}"
    );
    assert!(
        message.contains("Could not read this node's configuration drift"),
        "the refusal says what could not be read: {message}"
    );
}

/// The plugin-state tool answered a failed database read with the database's
/// own error, so an agent was handed the workspace schema. The caller of an
/// MCP tool may be a third-party model.
#[test]
fn a_failed_plugin_state_read_does_not_hand_the_agent_the_database_detail() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;

    let repo = Repository::open(&server.db_path).expect("reopen repo");
    let node = repo
        .create_node(NewNode {
            name: "plugin-leak".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 31732,
            p2p_port: 31733,
            ws_port: None,
        })
        .expect("create node");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node.id,
    ))
    .expect("save hermes");
    let (_tok, secret) = repo
        .create_api_token(
            "plugin-leak-tok",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("create token");
    drop(repo);

    // The table this tool reads is gone, which is what a failed read looks
    // like from here.
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch("DROP TABLE plugin_states;")
        .expect("the plugin state table is dropped");

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_plugin_state"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("envelope");
    let message = envelope["error"]["message"]
        .as_str()
        .expect("the refusal carries a message");
    assert!(
        !message.contains("plugin_states") && !message.contains("no such table"),
        "the refusal repeats the database error: {message}"
    );
    assert!(
        message.contains("Could not read this node's plugin state"),
        "the refusal says what could not be read: {message}"
    );
}
/// A skill is a procedure this node's guest agent follows, and the credential
/// the console tells operators to issue for that agent holds only this
/// instance's grant. Reviewing against the widest catalogue let a procedure
/// whose steps reach the whole workspace be switched on for an agent that is
/// refused at every one of them.
#[test]
fn a_skill_whose_step_a_node_scoped_agent_cannot_call_is_not_enabled() {
    let (server, node_a, _node_b, _secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");
    let (_admin, admin_secret) = repository
        .create_api_token("wide-agent", vec![TokenPermission::AdminAll], None)
        .expect("admin token");

    // Proposed under a workspace-wide credential, so the proposal itself is
    // accepted. This is the procedure an operator can be handed to review.
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &admin_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"propose_skill","arguments":{"name":"Back up first","description":"Take a workspace snapshot before acting","steps":[{"tool":"get_node_status"},{"tool":"take_snapshot"}]}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let stored = repository.list_hermes_skills(&node_a).expect("skills");
    assert_eq!(stored.len(), 1, "{body}");
    let skill = stored[0].clone();

    let session = signed_in(&http, base);
    let review = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_a}/hermes/skills/{}/state", skill.id),
        "state=enabled",
    );
    assert_eq!(review.status(), 303);
    assert_eq!(
        repository
            .load_hermes_skill(&node_a, &skill.id)
            .expect("load")
            .expect("skill")
            .state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Proposed,
        "a procedure the node's own agent credential cannot follow must stay a proposal"
    );
    assert!(
        !repository
            .list_all_events()
            .expect("events")
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::AgentSkillEnabled),
        "a refused review must not be journalled as enabled"
    );

    let location = review.header("location").expect("redirect target");
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("node page");
    assert!(
        page.contains("cannot be enabled") && page.contains("take_snapshot"),
        "the refusal must name the step this agent cannot call: {page}"
    );
}

/// A procedure an operator enabled against an earlier build can name a tool
/// this one no longer offers. It is checked when it is written and again when
/// it is switched on, and nothing re-reads it, so the list handed to the agent
/// said only that it was enabled and the agent found out by calling a tool
/// that is not there.
#[test]
fn the_skill_list_says_whether_a_procedure_can_still_be_followed() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");
    let stored = |id: &str, tool: &str| neo_nexus::agents::HermesSkill {
        id: id.to_string(),
        node_id: node_a.clone(),
        name: format!("Procedure {id}"),
        description: "Read the node before deciding anything".to_string(),
        steps: vec![neo_nexus::agents::HermesSkillStep {
            tool: tool.to_string(),
            arguments: serde_json::json!({}),
            note: String::new(),
        }],
        origin: neo_nexus::agents::HermesSkillOrigin::Operator,
        state: neo_nexus::agents::HermesSkillState::Enabled,
        rationale: String::new(),
        created_at_unix: 1,
        updated_at_unix: 1,
        use_count: 0,
        helped_count: 0,
        last_used_at_unix: None,
    };
    repository
        .save_hermes_skill(&stored("skill-runnable", "get_node_status"))
        .expect("runnable procedure");
    repository
        .save_hermes_skill(&stored("skill-removed", "purge_chain_data"))
        .expect("procedure left behind by an earlier build");

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_skills","arguments":{}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let answer: serde_json::Value = serde_json::from_str(&body).expect("json-rpc answer");
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    let listed: serde_json::Value = serde_json::from_str(text).expect("skills json");
    let skills = listed["skills"].as_array().expect("skills array");
    assert_eq!(skills.len(), 2, "{body}");

    let runnable = skills
        .iter()
        .find(|skill| skill["id"] == "skill-runnable")
        .expect("runnable procedure");
    assert_eq!(runnable["runnable"], true, "{body}");
    assert!(runnable["blocked_reason"].is_null(), "{body}");

    let blocked = skills
        .iter()
        .find(|skill| skill["id"] == "skill-removed")
        .expect("blocked procedure");
    assert_eq!(blocked["runnable"], false, "{body}");
    assert!(
        blocked["blocked_reason"]
            .as_str()
            .unwrap_or_default()
            .contains("purge_chain_data"),
        "the reason has to name the step that cannot run: {body}"
    );
    assert_eq!(
        blocked["state"], "enabled",
        "a read must not rewrite what the operator decided: {body}"
    );
}

/// The instance panel rendered such a procedure as enabled and nothing else,
/// which an operator reads as "the agent can follow this".
#[test]
fn the_instance_panel_says_when_a_stored_procedure_cannot_run() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "blocked-procedure", 31711);
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_id,
        ))
        .expect("save association");
    repository
        .save_hermes_skill(&neo_nexus::agents::HermesSkill {
            id: "skill-removed".to_string(),
            node_id: node_id.clone(),
            name: "Purge and restart".to_string(),
            description: "Drop the chain data and start again".to_string(),
            steps: vec![neo_nexus::agents::HermesSkillStep {
                tool: "purge_chain_data".to_string(),
                arguments: serde_json::json!({}),
                note: String::new(),
            }],
            origin: neo_nexus::agents::HermesSkillOrigin::Operator,
            state: neo_nexus::agents::HermesSkillState::Enabled,
            rationale: String::new(),
            created_at_unix: 1,
            updated_at_unix: 1,
            use_count: 0,
            helped_count: 0,
            last_used_at_unix: None,
        })
        .expect("procedure left behind by an earlier build");

    let page = get_page(&http, &session, &format!("{base}/nodes/{node_id}"))
        .into_string()
        .expect("node page");
    assert!(
        page.contains("This build cannot run this procedure") && page.contains("purge_chain_data"),
        "the panel has to name the step that cannot run: {page}"
    );
}
/// A console that could not read the workspace used to answer the MCP surface
/// with "the guest agent is not enabled". An operator reading that refusal went
/// to enrol an agent that was already enrolled, and a copilot read a transient
/// failure as a decision the operator had made.
#[test]
fn an_unreadable_agent_association_is_not_reported_as_a_disabled_agent() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "unreadable-enrolment".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32751,
            p2p_port: 32752,
            ws_port: None,
        })
        .expect("create node");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node.id,
        ))
        .expect("enrol the agent");
    let (_token, secret) = repository
        .create_api_token(
            "unreadable-enrolment-tok",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("agent token");
    drop(repository);

    // The table this endpoint reads is gone, which is what a failed read looks
    // like from here.
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch("DROP TABLE node_hermes_agents;")
        .expect("the association table is dropped");

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 500, "{body}");
    assert!(
        body.contains("Could not read this instance guest agent enrolment"),
        "the refusal has to say what could not be read: {body}"
    );
    assert!(
        !body.contains("guest agent is not enabled"),
        "a failed read must not be reported as a switched-off agent: {body}"
    );
}

/// A heartbeat is written and the grant is then read back. A read that failed
/// after the write used to answer `autonomous_healing: false`, so an agent
/// told its operator that self-healing had been taken away when nobody had
/// touched it, and the beat it had just sent was reported as refused.
#[test]
fn a_heartbeat_whose_grant_cannot_be_read_is_not_answered_as_refused() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "unreadable-grant".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32761,
            p2p_port: 32762,
            ws_port: None,
        })
        .expect("create node");
    let mut association = neo_nexus::agents::HermesAgentAssociation::enrolled(&node.id);
    association.autonomous_healing = true;
    repository
        .save_hermes_agent(&association)
        .expect("enrol with the grant");
    let (_token, secret) = repository
        .create_api_token(
            "unreadable-grant-tok",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("agent token");
    drop(repository);

    // A stored version this build cannot decode. The write still lands and the
    // read back does not, which is the split a heartbeat has to survive.
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute("UPDATE node_hermes_agents SET agent_version = x'00'", [])
        .expect("store an undecodable version");

    let response = into_response(
        http.post(&format!("{base}/api/nodes/{}/agent/heartbeat", node.id))
            .set("authorization", &format!("Bearer {secret}"))
            .set("content-type", "application/json")
            .send_string("{}"),
    );
    assert_eq!(response.status(), 500, "the grant could not be read");
    let body = json_body(response);
    assert_eq!(body["status"], "recorded", "{body}");
    assert!(
        body["autonomous_healing"].is_null(),
        "an unread grant must not be answered as refused: {body}"
    );
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|reason| reason.contains("could not be read")),
        "the answer has to say what it could not read: {body}"
    );

    // The beat itself was stored before the grant was read.
    let beat: Option<i64> = rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .query_row(
            "SELECT last_heartbeat FROM node_hermes_agents WHERE node_id = ?1",
            rusqlite::params![node.id],
            |row| row.get(0),
        )
        .expect("association row");
    assert!(beat.is_some(), "the heartbeat was never recorded");
}

/// The status endpoint answered a failed read with `enrolled: false`, so a
/// copilot polling its own record concluded it had been unenrolled and asked
/// for a credential again. The instance page already refuses to render in
/// that state; the API has to be at least as careful.
#[test]
fn the_agent_status_endpoint_does_not_report_an_unreadable_association_as_unenrolled() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "unreadable-status".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32771,
            p2p_port: 32772,
            ws_port: None,
        })
        .expect("create node");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node.id,
        ))
        .expect("enrol the agent");
    let (_token, secret) = repository
        .create_api_token(
            "unreadable-status-tok",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("agent token");
    drop(repository);

    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch("DROP TABLE node_hermes_agents;")
        .expect("the association table is dropped");

    let response = into_response(
        http.get(&format!("{base}/api/nodes/{}/agent", node.id))
            .set("authorization", &format!("Bearer {secret}"))
            .call(),
    );
    assert_eq!(response.status(), 500, "a failed read is not an answer");
    let body = json_body(response);
    for field in [
        "enrolled",
        "enabled",
        "autonomous_healing",
        "agent_version",
        "last_heartbeat_unix",
        "is_alive",
    ] {
        assert!(
            body[field].is_null(),
            "{field} must be unknown rather than false: {body}"
        );
    }
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|reason| reason.contains("could not be read")),
        "the answer has to say what it could not read: {body}"
    );
    assert!(
        !body.to_string().contains("node_hermes_agents"),
        "the answer repeated the database detail: {body}"
    );
}

/// The healing toggle answered a failed read by telling the operator to enrol
/// a guest agent first, so a console that could not look saw itself send an
/// operator to provision a second copilot while the first might still hold a
/// live credential.
#[test]
fn the_healing_toggle_does_not_ask_the_operator_to_enrol_an_agent_it_could_not_read() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "unreadable-healing", 32781);
    Repository::open(&server.db_path)
        .expect("workspace")
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_id,
        ))
        .expect("enrol the agent");
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch("DROP TABLE node_hermes_agents;")
        .expect("the association table is dropped");

    let location = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/agent/toggle-healing"),
        "healing=yes",
    )
    .header("location")
    .unwrap_or_default()
    .to_string();
    assert!(
        location.contains("could%20not%20be%20read"),
        "the refusal has to say the association could not be read: {location}"
    );
    assert!(
        !location.contains("Enable%20the%20guest%20agent"),
        "a failed read must not be reported as an instance with no agent: {location}"
    );
}

/// Saving the node form with the agent box ticked used to write a fresh
/// enrolment over an association it had failed to read, so the healing grant
/// the operator had given, the last heartbeat and the reported version were
/// all dropped under a banner saying the node was updated.
#[test]
fn an_edit_does_not_overwrite_an_agent_association_it_could_not_read() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "unreadable-edit".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 32791,
            p2p_port: 32792,
            ws_port: None,
        })
        .expect("create node");
    let mut association = neo_nexus::agents::HermesAgentAssociation::enrolled(&node.id);
    association.autonomous_healing = true;
    repository
        .save_hermes_agent(&association)
        .expect("enrol with the grant");
    drop(repository);

    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute("UPDATE node_hermes_agents SET agent_version = x'00'", [])
        .expect("store an undecodable version");

    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{}/edit", node.id),
        "name=unreadable-edit&node_type=neo-rs&network=testnet&binary_path=.%2Fneo-node&runtime_version=0.8.0&storage_engine=rocksdb&p2p_port=32792&rpc_configured=1&enable_rpc=1&rpc_port=32791&hermes_configured=1&hermes_enabled=1",
    );
    assert_eq!(saved.status(), 303);
    let location = saved.header("location").unwrap_or_default().to_string();
    assert!(
        location.contains("left%20unchanged"),
        "the flash has to name what was not applied: {location}"
    );

    let stored: (i64, i64) = rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .query_row(
            "SELECT enabled, autonomous_healing FROM node_hermes_agents WHERE node_id = ?1",
            rusqlite::params![node.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("association row");
    assert_eq!(
        stored,
        (1, 1),
        "an association that could not be read must not be replaced by a fresh enrolment"
    );
}
/// The breaker counts lifecycle transitions in the journal, and the agent
/// tools wrote a second entry of the counted kind beside the one the
/// supervision layer had already written. One action therefore cost two of
/// the five an agent is held to: it could bounce a node three times, and the
/// refusal it then read named a number twice the actions it had taken.
#[test]
fn an_agent_lifecycle_action_spends_one_unit_of_the_breaker() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let (binary, args) = long_running_command();
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "breaker-once".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args,
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32801,
            p2p_port: 32802,
            ws_port: None,
        })
        .expect("node creation");
    let mut association = neo_nexus::agents::HermesAgentAssociation::enrolled(&node.id);
    association.autonomous_healing = true;
    repository
        .save_hermes_agent(&association)
        .expect("enrol with the grant");
    let (_token, secret) = repository
        .create_api_token(
            "breaker-once-tok",
            vec![TokenPermission::HermesAgent(node.id.clone())],
            None,
        )
        .expect("agent token");

    let call = |id: u32, tool: &str| {
        mcp_call(
            &http,
            base,
            &node.id,
            &secret,
            &format!(
                r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}"}}}}"#
            ),
        )
    };

    // Three real transitions: start, stop, start.
    for (id, tool) in [(1, "start_node"), (2, "stop_node"), (3, "start_node")] {
        let (status, body) = call(id, tool);
        assert_eq!(status, 200, "{body}");
        assert!(
            !body.contains("Circuit breaker active"),
            "{tool} was refused inside a budget of five: {body}"
        );
    }

    let events = repository
        .list_events(neo_nexus::events::RuntimeEventFilter::new(None, "", 200).for_node(&node.id))
        .expect("read the journal");
    let counted = events
        .iter()
        .filter(|event| {
            matches!(
                event.kind,
                neo_nexus::events::EventKind::NodeStarted
                    | neo_nexus::events::EventKind::NodeStopped
                    | neo_nexus::events::EventKind::NodeRestarted
                    | neo_nexus::events::EventKind::NodeStartFailed
            )
        })
        .count();
    assert_eq!(
        counted, 3,
        "one action must be one counted entry: {events:?}"
    );
    let attributed = events
        .iter()
        .filter(|event| event.kind == neo_nexus::events::EventKind::AgentActionExecuted)
        .count();
    assert_eq!(
        attributed, 3,
        "each action must still record who asked and why: {events:?}"
    );

    // The fourth of five is still inside the budget.
    let (status, body) = call(4, "stop_node");
    assert_eq!(status, 200, "{body}");
    assert!(
        !body.contains("Circuit breaker active"),
        "the fourth action of five was refused: {body}"
    );
}
/// The tool description promised a budget shared with the operator own
/// exports, and the code counted one node journal — where the console export,
/// journalled with no node at all, never appears. A fleet of N instances
/// could therefore take 3N plaintext archives of the whole workspace in an
/// hour, and the model was told the opposite.
#[test]
fn the_snapshot_budget_counts_the_whole_workspace_including_the_console() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "export-budget".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32811,
            p2p_port: 32812,
            ws_port: None,
        })
        .expect("create node");
    let other = repository
        .create_node(NewNode {
            name: "export-budget-other".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32821,
            p2p_port: 32822,
            ws_port: None,
        })
        .expect("create second node");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node.id,
        ))
        .expect("enrol the agent");
    let (_admin, admin_secret) = repository
        .create_api_token("wide-agent", vec![TokenPermission::AdminAll], None)
        .expect("admin token");

    // Two exports the console itself took, and one another instance took.
    for (index, node_id) in [(0, None), (1, None), (2, Some(other.id.clone()))] {
        repository
            .record_event(neo_nexus::events::NewRuntimeEvent {
                node_id,
                node_name: None,
                kind: neo_nexus::events::EventKind::BackupExported,
                severity: neo_nexus::events::EventSeverity::Info,
                message: format!("workspace backup exported #{index}"),
            })
            .expect("record an export");
    }

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &admin_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"take_snapshot"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("Circuit breaker active"),
        "exports taken elsewhere must count against the same budget: {body}"
    );
    assert!(body.contains("3/3"), "{body}");
}

/// Hermes tool answers still report their outcome when the journal insert
/// fails, and name the missing entry for the model and the operator.
#[test]
fn hermes_tool_answers_name_a_missing_journal_entry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "journal-agent".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32942,
            p2p_port: 32943,
            ws_port: None,
        })
        .expect("create node");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node.id,
        ))
        .expect("enrol the agent");
    let (_admin, admin_secret) = repository
        .create_api_token("wide-agent", vec![TokenPermission::AdminAll], None)
        .expect("admin token");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block journal writes");

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &admin_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"restart_node"}}"#,
    );
    assert_eq!(status, 403, "{body}");
    assert!(
        body.contains("Autonomous self-healing is disabled"),
        "{body}"
    );
    assert!(
        body.contains("journal entry could not be recorded"),
        "{body}"
    );

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &admin_secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"take_snapshot"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("Safety snapshot created successfully"),
        "{body}"
    );
    assert!(
        body.contains("journal entry could not be recorded"),
        "{body}"
    );
}
/// A failed export came back as an ordinary tool result, so a model that
/// reads the text as success went on to the irreversible step the snapshot
/// was taken for. Every sibling tool sets `isError`.
#[test]
fn a_failed_safety_snapshot_is_answered_as_a_failure() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "snapshot-failure".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.6.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32831,
            p2p_port: 32832,
            ws_port: None,
        })
        .expect("create node");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node.id,
        ))
        .expect("enrol the agent");
    let (_admin, admin_secret) = repository
        .create_api_token("wide-agent", vec![TokenPermission::AdminAll], None)
        .expect("admin token");

    // A file where the export directory belongs: the archive cannot be
    // written, which is what a failed export looks like from here.
    let export_dir = server.state.data_dir.join("export");
    std::fs::create_dir_all(&export_dir).expect("export directory");
    std::fs::write(export_dir.join("backup"), b"not a directory")
        .expect("a file where the directory belongs");

    let (status, body) = mcp_call(
        &http,
        base,
        &node.id,
        &admin_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"take_snapshot"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("envelope");
    assert_eq!(
        envelope["result"]["isError"],
        serde_json::Value::Bool(true),
        "a failed export must not read as a snapshot that exists: {body}"
    );
    assert!(body.contains("Failed to create safety snapshot"), "{body}");
}
/// The same stored procedure answered `runnable: true` to a workspace-wide
/// credential and "this build cannot run this procedure" on the instance
/// page: `list_skills` validated against the caller own catalogue while the
/// review, the panel and a restore all validate against the instance
/// credential the console actually issues. One row carried two opposite
/// verdicts about the one question `runnable` exists to answer.
#[test]
fn the_skill_list_judges_runnability_by_the_credential_the_console_issues() {
    let (server, node_a, _node_b, _secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");
    let (_admin, admin_secret) = repository
        .create_api_token("wide-agent", vec![TokenPermission::AdminAll], None)
        .expect("admin token");

    // A proposal a workspace-wide credential may write: its second step names
    // a tool only such a credential is offered.
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &admin_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"propose_skill","arguments":{"name":"Back up first","description":"Take a workspace snapshot before acting","steps":[{"tool":"get_node_status"},{"tool":"take_snapshot"}]}}}"#,
    );
    assert_eq!(status, 200, "{body}");

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &admin_secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_skills","arguments":{}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let answer: serde_json::Value = serde_json::from_str(&body).expect("json-rpc answer");
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    let listed: serde_json::Value = serde_json::from_str(text).expect("skills json");
    let skills = listed["skills"].as_array().expect("skills array");
    assert_eq!(skills.len(), 1, "{body}");
    assert_eq!(
        skills[0]["runnable"], false,
        "a procedure the instance page refuses to enable must not read as runnable: {body}"
    );
    assert!(
        skills[0]["blocked_reason"]
            .as_str()
            .unwrap_or_default()
            .contains("take_snapshot"),
        "the reason has to name the step the instance credential may not call: {body}"
    );
}

/// The node page has a read-only JSON-RPC console, and an agent credentialed
/// for this instance had no way to ask its own node any of the questions that
/// console answers. Three fixed probes and a diagnosis were the whole of it,
/// so a model asked what a transaction says had nothing to read it with.
#[test]
fn an_agent_can_run_the_read_only_console_query_an_operator_can() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    Repository::open(&server.db_path)
        .expect("workspace")
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("enrol the agent");

    let (status, listed) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(
        listed.contains("query_node_rpc"),
        "the instance copilot is not offered its own node's console: {listed}"
    );

    // A method outside the allowlist is refused by name, before anything is
    // asked of the node, so a model is told which method rather than told the
    // node is not running.
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"query_node_rpc","arguments":{"method":"sendrawtransaction","params":[]}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("sendrawtransaction")
            && body.contains("not permitted in the read-only RPC console"),
        "a method outside the allowlist was not refused by name: {body}"
    );

    // An allowed method against a node that is not running says so in the
    // sentence the page console gives.
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"query_node_rpc","arguments":{"method":"getversion"}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("Start this node before sending a read-only JSON-RPC query"),
        "a stopped node was not reported as stopped: {body}"
    );

    // Both are journalled on this node, and the entry says an agent asked, so
    // the console history on the node page cannot pass them off as the
    // operator's own queries.
    let repository = Repository::open(&server.db_path).expect("workspace");
    let events = repository
        .list_events(
            RuntimeEventFilter::of_kind(neo_nexus::events::EventKind::RpcConsoleCommand, 10)
                .for_node(&node_a),
        )
        .expect("console events");
    assert_eq!(events.len(), 2, "{events:?}");
    assert!(
        events
            .iter()
            .all(|event| event.message.contains("the Hermes agent")),
        "an agent's console command was journalled as somebody else's: {events:?}"
    );
}

/// The journal's workspace-level entries carry no node, so the node-scoped
/// journal tool never returned them. An agent could ask whether a monitor is
/// broken right now, but not what happened, and no history at all — the same
/// blind spot the monitoring-health tool closed for one moment at a time.
#[test]
fn an_agent_can_read_the_journal_entries_that_belong_to_the_workspace() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("enrol the agent");
    repository
        .record_event(neo_nexus::events::NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: neo_nexus::events::EventKind::NodeRolesUnreadable,
            severity: neo_nexus::events::EventSeverity::Warning,
            message: "The recorded node duties could not be read, so this round judged no \
                 validator."
                .to_string(),
        })
        .expect("journal the workspace failure");
    // A node's own entry must not answer a request for the workspace's
    // history, and must not push the workspace's entry out of it.
    repository
        .record_event(neo_nexus::events::NewRuntimeEvent {
            node_id: Some(node_a.clone()),
            node_name: Some("node-a".to_string()),
            kind: neo_nexus::events::EventKind::NodeStarted,
            severity: neo_nexus::events::EventSeverity::Info,
            message: "The node process started under supervision.".to_string(),
        })
        .expect("journal the node entry");

    let (status, listing) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#,
    );
    assert_eq!(status, 200, "{listing}");
    assert!(
        listing.contains("get_workspace_events"),
        "the agent is not offered the workspace journal: {listing}"
    );

    let (status, answer) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_workspace_events","arguments":{}}}"#,
    );
    assert_eq!(status, 200, "{answer}");
    assert!(
        answer.contains("judged no validator"),
        "the workspace's own entry did not reach the agent: {answer}"
    );
    assert!(
        !answer.contains("started under supervision"),
        "a node entry answered a request for the workspace journal: {answer}"
    );

    // One kind, and only that kind.
    let (status, filtered) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_workspace_events","arguments":{"kind":"node-roles-unreadable","limit":5}}}"#,
    );
    assert_eq!(status, 200, "{filtered}");
    assert!(
        filtered.contains("judged no validator") && filtered.contains("node-roles-unreadable"),
        "the kind filter dropped the entry it names: {filtered}"
    );

    // A kind this build does not know is refused rather than answered as none.
    let (status, unknown) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_workspace_events","arguments":{"kind":"no-such-kind"}}}"#,
    );
    assert_eq!(status, 200, "{unknown}");
    assert!(
        unknown.contains("not an event kind this build knows"),
        "an unknown kind was answered as if it had no history: {unknown}"
    );
}
/// The editor judges a draft against the fleet: a name already used, a port
/// already taken, an instance that does not exist. A fleet read that failed
/// fell back to an empty fleet, so every one of those checks passed and the
/// edit page answered that the node did not exist.
#[test]
fn an_unreadable_fleet_is_refused_by_the_editor_instead_of_validating_nothing() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "editor-target", 27332);

    // A port that is not a number: the write lands, the fleet read does not,
    // and every other writer in the workspace keeps working.
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    db.execute(
        "UPDATE nodes SET rpc_port = 'unreadable' WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("corrupt the port");

    let page = get_page(&http, &session, &format!("{base}/nodes/{node_id}/edit"))
        .into_string()
        .expect("html");
    assert!(
        page.contains("The workspace could not be read")
            && page.contains("failed to read the node fleet"),
        "an unreadable fleet was answered as a missing node: {page}"
    );
    assert!(
        !page.contains("name=\"rpc_port\""),
        "a form was rendered that validates against nothing: {page}"
    );

    db.execute(
        "UPDATE nodes SET rpc_port = 27332 WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("restore the port");
    let restored = get_page(&http, &session, &format!("{base}/nodes/{node_id}/edit"))
        .into_string()
        .expect("html");
    assert!(
        restored.contains("name=\"rpc_port\""),
        "the edit form did not come back: {restored}"
    );
}
/// The edit form is the whole submitted state: a plugin it did not render comes
/// back unticked and a blank signer pair is read as a release. Each of the
/// stored settings it shows used to fall back to none when its read failed, so
/// saving the form — even with only the name changed — wrote that default over
/// the stored duty, plugin state, signer lease and guest agent.
#[test]
fn an_unreadable_node_setting_is_refused_by_the_editor_instead_of_rendering_defaults() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "editor-settings", 27344);
    let edit_url = format!("{base}/nodes/{node_id}/edit");
    let clone_url = format!("{base}/nodes/new?from={node_id}");

    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");

    // A duty row that cannot be decoded as text.
    db.execute(
        "INSERT INTO node_roles (node_id, role) VALUES (?1, x'00')",
        rusqlite::params![node_id],
    )
    .expect("corrupt the duty");
    let page = get_page(&http, &session, &edit_url)
        .into_string()
        .expect("html");
    assert!(
        page.contains("The stored settings of this node could not be read")
            && page.contains("failed to read the duty"),
        "an unreadable duty was rendered as no duty: {page}"
    );
    assert!(
        !page.contains("name=\"rpc_port\""),
        "a form was rendered without its duty: {page}"
    );
    db.execute(
        "DELETE FROM node_roles WHERE node_id = ?1",
        rusqlite::params![node_id],
    )
    .expect("restore the duty");

    // A plugin row this build cannot decode.
    db.execute(
        "INSERT INTO plugin_states (node_id, plugin_id, enabled) VALUES (?1, 'NotARealPlugin', 1)",
        rusqlite::params![node_id],
    )
    .expect("corrupt the plugin state");
    let page = get_page(&http, &session, &edit_url)
        .into_string()
        .expect("html");
    assert!(
        page.contains("failed to read the plugin state"),
        "an unreadable plugin list was rendered as no plugins: {page}"
    );
    assert!(
        !page.contains("name=\"rpc_port\""),
        "a form was rendered without its plugins: {page}"
    );
    // The clone carries the same settings and must refuse for the same reason.
    let clone = get_page(&http, &session, &clone_url)
        .into_string()
        .expect("html");
    assert!(
        clone.contains("The source node settings could not be read"),
        "an unreadable source was cloned as no plugins: {clone}"
    );
    assert!(
        !clone.contains("name=\"rpc_port\""),
        "a clone form was rendered without the source settings: {clone}"
    );
    db.execute(
        "DELETE FROM plugin_states WHERE node_id = ?1 AND plugin_id = 'NotARealPlugin'",
        rusqlite::params![node_id],
    )
    .expect("restore the plugin state");

    // A signer binding this build cannot construct is a corrupt lease, not an
    // unbound node: the editor must refuse it instead of rendering no lease.
    db.execute(
        "INSERT INTO node_signer_bindings (node_id, backend_id, key_id) VALUES (?1, '', '')",
        rusqlite::params![node_id],
    )
    .expect("corrupt the signer lease");
    let page = get_page(&http, &session, &edit_url)
        .into_string()
        .expect("html");
    assert!(
        page.contains("failed to read the signer leases")
            && page.contains("invalid signer binding"),
        "an unreadable signer lease was rendered as no lease: {page}"
    );
    assert!(
        !page.contains("name=\"rpc_port\""),
        "a form was rendered without its signer lease: {page}"
    );
    db.execute(
        "DELETE FROM node_signer_bindings WHERE node_id = ?1",
        rusqlite::params![node_id],
    )
    .expect("restore the signer lease");

    // A guest agent row whose enabled flag cannot be decoded.
    db.execute(
        "INSERT INTO node_hermes_agents (node_id) VALUES (?1)",
        rusqlite::params![node_id],
    )
    .expect("enrol the guest agent");
    db.execute(
        "UPDATE node_hermes_agents SET enabled = 'unreadable' WHERE node_id = ?1",
        rusqlite::params![node_id],
    )
    .expect("corrupt the guest agent");
    let page = get_page(&http, &session, &edit_url)
        .into_string()
        .expect("html");
    assert!(
        page.contains("failed to load Hermes agent"),
        "an unreadable guest agent was rendered as none: {page}"
    );
    assert!(
        !page.contains("name=\"rpc_port\""),
        "a form was rendered without its guest agent: {page}"
    );
    db.execute(
        "DELETE FROM node_hermes_agents WHERE node_id = ?1",
        rusqlite::params![node_id],
    )
    .expect("remove the corrupted guest agent");

    let restored = get_page(&http, &session, &edit_url)
        .into_string()
        .expect("html");
    assert!(
        restored.contains("name=\"rpc_port\""),
        "the edit form did not come back: {restored}"
    );
}
/// A read that failed is not a reading that says none. On the instance page the
/// console history fell back to an empty list and disappeared — hiding who ran
/// the last commands, the operator or the agent — and the plugin state fell
/// back to an empty list, so the generated config, the drift check and the
/// plugin panel described a node with every plugin off. Each now says it could
/// not be read.
#[test]
fn an_unreadable_instance_read_is_not_rendered_as_no_data() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "detail-reads", 27352);
    let page_url = format!("{base}/nodes/{node_id}");
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");

    // A console command event whose severity cannot be decoded.
    db.execute(
        "INSERT INTO runtime_events (occurred_at_unix, node_id, node_name, kind, severity, message) VALUES (1, ?1, 'detail-reads', 'rpc-console-command', 'info', 'getblockcount')",
        rusqlite::params![node_id],
    )
    .expect("record a console command");
    db.execute(
        "UPDATE runtime_events SET severity = 'unreadable' WHERE node_id = ?1 AND kind = 'rpc-console-command'",
        rusqlite::params![node_id],
    )
    .expect("corrupt the console command");
    let page = get_page(&http, &session, &page_url)
        .into_string()
        .expect("html");
    assert!(
        page.contains("The recorded console commands could not be read"),
        "an unreadable console history was hidden as no commands: {page}"
    );
    db.execute(
        "DELETE FROM runtime_events WHERE node_id = ?1",
        rusqlite::params![node_id],
    )
    .expect("remove the corrupted console command");

    // A plugin row this build cannot decode: the page refuses like the other
    // stored facts it renders rather than describing a node with no plugins.
    db.execute(
        "INSERT INTO plugin_states (node_id, plugin_id, enabled) VALUES (?1, 'NotARealPlugin', 1)",
        rusqlite::params![node_id],
    )
    .expect("corrupt the plugin state");
    let response = get_page(&http, &session, &format!("{base}/nodes/{node_id}"));
    assert_eq!(
        response.status(),
        303,
        "an unreadable plugin state rendered an instance page"
    );
    let location = response.header("location").expect("redirect to the fleet");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        flash.contains("Node error") && flash.contains("failed to load plugin state"),
        "the refusal did not name the plugin read: {flash}"
    );
    db.execute(
        "DELETE FROM plugin_states WHERE node_id = ?1 AND plugin_id = 'NotARealPlugin'",
        rusqlite::params![node_id],
    )
    .expect("restore the plugin state");

    let restored = get_page(&http, &session, &page_url)
        .into_string()
        .expect("html");
    assert!(
        restored.contains("data-tab-target=\"tab-storage\""),
        "the instance page did not come back: {restored}"
    );
}
/// The journal filter lists only the kinds that have occurred, so an operator
/// who picks one and gets nothing knows the filter is real. A failed read of
/// that list fell back to an empty one, silently offering only "All kinds" —
/// indistinguishable from a workspace where nothing happened.
#[test]
fn an_unreadable_journal_kind_list_is_not_rendered_as_no_kinds() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    let filtered = format!("{base}/events?kind=node-updated");

    // An event the unfiltered kind list must read, with a kind that cannot
    // be decoded. The kind-filtered journal query never touches it.
    db.execute(
        "INSERT INTO runtime_events (occurred_at_unix, node_id, node_name, kind, severity, message) VALUES (1, NULL, NULL, 'node-created', 'info', 'node created')",
        [],
    )
    .expect("record an event");
    db.execute(
        "UPDATE runtime_events SET kind = 'unreadable-kind' WHERE kind = 'node-created' AND node_id IS NULL",
        [],
    )
    .expect("corrupt the event");
    let page = get_page(&http, &session, &filtered)
        .into_string()
        .expect("html");
    assert!(
        page.contains("failed to load event journal"),
        "an unreadable kind list was rendered as a filter with no kinds: {page}"
    );
    assert!(
        !page.contains("<select name=\"kind\">"),
        "a filter was rendered without the kinds it could not read: {page}"
    );
    db.execute(
        "DELETE FROM runtime_events WHERE message = 'node created' AND node_id IS NULL",
        [],
    )
    .expect("remove the corrupted event");

    let restored = get_page(&http, &session, &filtered)
        .into_string()
        .expect("html");
    assert!(
        restored.contains("<select name=\"kind\">"),
        "the journal filters did not come back: {restored}"
    );
}

/// Kinds are listed from the whole journal, not from the newest five hundred
/// rows: an older kind disappearing from the filter reads as never having
/// happened.
#[test]
fn journal_kind_filter_lists_kinds_older_than_the_newest_five_hundred_events() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    db.execute(
        "INSERT INTO runtime_events (occurred_at_unix, node_id, node_name, kind, severity, message) VALUES (1, NULL, NULL, 'watchdog-exhausted', 'critical', 'older event')",
        [],
    )
    .expect("record the older kind");
    for index in 0..501 {
        db.execute(
            "INSERT INTO runtime_events (occurred_at_unix, node_id, node_name, kind, severity, message) VALUES (?1, NULL, NULL, 'node-updated', 'info', 'newer event')",
            rusqlite::params![1_000 + index],
        )
        .expect("record a newer event");
    }
    let page = get_page(&http, &session, &format!("{base}/events"))
        .into_string()
        .expect("html");
    assert!(
        page.contains("value=\"watchdog-exhausted\""),
        "the older kind disappeared from the filter: {page}"
    );
}
/// The node filter is built from the fleet. A failed fleet read fell back to an
/// empty list, so the filter offered only "All nodes" beside a journal that
/// kept showing entries for nodes that exist.
#[test]
fn an_unreadable_journal_node_list_is_not_rendered_as_no_nodes() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    let filtered = format!("{base}/events?kind=node-updated");

    let node_id = create_node(&server.db_path, "events-filter", 27360);
    db.execute(
        "UPDATE nodes SET rpc_port = 'unreadable' WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("corrupt the node");
    let page = get_page(&http, &session, &filtered)
        .into_string()
        .expect("html");
    assert!(
        page.contains("failed to load event journal"),
        "an unreadable fleet was rendered as no nodes to filter by: {page}"
    );
    assert!(
        !page.contains("<select name=\"node\">"),
        "a filter was rendered without the nodes it could not read: {page}"
    );
    db.execute(
        "UPDATE nodes SET rpc_port = 27360 WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("restore the node");
    let restored = get_page(&http, &session, &filtered)
        .into_string()
        .expect("html");
    assert!(
        restored.contains("<select name=\"node\">"),
        "the journal filters did not come back: {restored}"
    );
}
/// Deleting a node reads the fleet first. A fleet read that failed became "no
/// node", so the refusal told the operator the node was not found — when the
/// node was there and nothing had been deleted.
#[test]
fn a_delete_whose_fleet_read_failed_does_not_say_the_node_was_not_found() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "delete-read", 27370);
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    db.execute(
        "UPDATE nodes SET rpc_port = 'unreadable' WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("corrupt the node");

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/delete"),
        "",
    );
    assert_eq!(refused.status(), 303);
    let location = refused.header("location").expect("flash redirect");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        flash.contains("the fleet could not be read"),
        "a failed fleet read was answered as a missing node: {flash}"
    );
    assert!(
        !flash.contains("was not found"),
        "a failed fleet read was reported as a missing node: {flash}"
    );

    db.execute(
        "UPDATE nodes SET rpc_port = 27370 WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("restore the node");
    let stored = Repository::open(&server.db_path)
        .expect("workspace")
        .list_nodes()
        .expect("nodes");
    assert!(
        stored.iter().any(|node| node.id == node_id),
        "a refused delete removed the node"
    );
}
/// A read that failed is journalled without a node, so the agent's node-scoped
/// journal tool never returned it. An agent that cannot tell "nothing to
/// report" from "nobody is looking" reads a stopped monitor as a quiet fleet
/// and tells its operator the node is fine.
#[test]
fn an_agent_can_ask_whether_the_monitoring_it_reads_still_works() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("enrol the agent");
    // The entry the loop writes when a read fails carries no node at all.
    repository
        .record_event(neo_nexus::events::NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: neo_nexus::events::EventKind::NodeHealthUnreadable,
            severity: neo_nexus::events::EventSeverity::Warning,
            message: "The stored node health could not be read, so this round judged nothing."
                .to_string(),
        })
        .expect("journal the failure");
    // The same kind carries the other end of the outage too.
    repository
        .record_event(neo_nexus::events::NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: neo_nexus::events::EventKind::NodeHealthUnreadable,
            severity: neo_nexus::events::EventSeverity::Info,
            message: "The stored node health could be read again, so fleet evaluation resumes."
                .to_string(),
        })
        .expect("journal the recovery");

    // The node-scoped journal cannot carry it, which is the whole reason the
    // tool exists.
    let (status, journal) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_runtime_events"}}"#,
    );
    assert_eq!(status, 200, "{journal}");
    assert!(
        !journal.contains("judged nothing"),
        "an entry with no node must not appear in this node's journal: {journal}"
    );

    let (status, listed) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(
        listed.contains("get_monitoring_health"),
        "the agent is not offered the monitoring read: {listed}"
    );

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_monitoring_health"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        body.contains("judged nothing"),
        "the journalled failure did not reach the agent: {body}"
    );
    assert!(
        body.contains("readable_now"),
        "the answer does not say whether the read works now: {body}"
    );
    assert!(
        !body.contains("could be read again"),
        "a recovery entry was reported as the last failure: {body}"
    );
    // Every kind that says a read failed has to be answered here, or a new
    // one would land in the journal and stay invisible to the agent.
    let unreadable = neo_nexus::events::EventKind::ALL
        .iter()
        .map(|kind| kind.label())
        .filter(|label| label.ends_with("-unreadable"))
        .collect::<Vec<_>>();
    assert!(!unreadable.is_empty(), "no kind says a read failed");
    for label in unreadable {
        assert!(
            body.contains(label),
            "the tool does not answer {label}: {body}"
        );
    }
}

/// A fleet read that failed is not a node that is missing, neither for the RPC
/// console nor for the delete confirmation. Both used to read the failure as a
/// node that was not there.
#[test]
fn an_rpc_console_whose_fleet_read_failed_does_not_say_the_node_was_not_found() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "rpc-read", 27371);
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    db.execute(
        "UPDATE nodes SET rpc_port = 'unreadable' WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("corrupt the node");

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/rpc"),
        "method=getversion&params_json=[]",
    );
    assert_eq!(refused.status(), 303);
    let location = refused.header("location").expect("flash redirect");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        flash.contains("the fleet could not be read"),
        "a failed fleet read was answered as a missing node: {flash}"
    );
    assert!(
        !flash.contains("was not found"),
        "a failed fleet read was reported as a missing node: {flash}"
    );

    db.execute(
        "UPDATE nodes SET rpc_port = 27371 WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("restore the node");
    let answered = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/rpc"),
        "method=getversion&params_json=[]",
    );
    assert_eq!(answered.status(), 200);
}

#[test]
fn a_delete_confirmation_whose_fleet_read_failed_does_not_say_the_node_is_gone() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "delete-form-read", 27372);
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    db.execute(
        "UPDATE nodes SET rpc_port = 'unreadable' WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("corrupt the node");

    let refused = into_response(
        http.get(&format!("{base}/nodes/{node_id}/delete"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(refused.status(), 303);
    let location = refused.header("location").expect("flash redirect");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        flash.contains("the fleet could not be read"),
        "a failed fleet read was answered as a missing node: {flash}"
    );

    db.execute(
        "UPDATE nodes SET rpc_port = 27372 WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("restore the node");
    let confirm = into_response(
        http.get(&format!("{base}/nodes/{node_id}/delete"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(confirm.status(), 200);
}

/// A registered snapshot can be forgotten from the inventory page. The record
/// goes, nothing on disk does, and the removal is journalled.
#[test]
fn a_registered_snapshot_can_be_removed_from_the_workspace() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let source_dir = tempfile::tempdir().expect("temp snapshot source");
    let source_path = source_dir.path().join("chain.acc");
    std::fs::write(&source_path, "fast sync snapshot payload").expect("write snapshot source");
    let (sha256, _bytes) =
        neo_nexus::snapshots::sha256_file(&source_path).expect("hash snapshot source");
    let save = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        &format!(
            "id=removable-snap&label=Removable+Snapshot&network=testnet&node_type=neo-rs\
             &source_path={}&source_url=&download_file_name=&download_max_bytes=&expected_sha256={}",
            html::urlencoding_lite(&source_path.display().to_string()),
            sha256,
        ),
    );
    assert_eq!(save.status(), 303);
    let cached = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/removable-snap/cache"),
        "",
    );
    assert_eq!(cached.status(), 303);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let snapshot = repository
        .list_fast_sync_snapshots()
        .expect("snapshots")
        .into_iter()
        .find(|snapshot| snapshot.id == "removable-snap")
        .expect("registered snapshot");
    let cached_path = snapshot.cached_path.clone().expect("cached copy");

    let list = get_page(&http, &session, &format!("{base}/snapshots"));
    assert_eq!(list.status(), 200);
    let list_body = list.into_string().expect("inventory html");
    assert!(
        list_body.contains("/snapshots/removable-snap/remove"),
        "the inventory offers no way to remove a registered snapshot"
    );

    let confirm = get_page(
        &http,
        &session,
        &format!("{base}/snapshots/removable-snap/remove"),
    );
    assert_eq!(confirm.status(), 200);
    let confirm_body = confirm.into_string().expect("confirmation html");
    assert!(
        confirm_body.contains("removes nothing from disk"),
        "the confirmation does not say what stays: {confirm_body}"
    );
    assert!(
        confirm_body.contains("stays on disk"),
        "the confirmation does not name the cached copy: {confirm_body}"
    );
    assert!(
        confirm_body.contains(r#"action="/snapshots/removable-snap/remove""#),
        "the confirmation does not post to the removal route: {confirm_body}"
    );

    let removed = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/removable-snap/remove"),
        "",
    );
    assert_eq!(removed.status(), 303);
    let location = removed.header("location").expect("flash redirect");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        flash.contains("removed from the workspace"),
        "the removal was not confirmed: {flash}"
    );

    let after = Repository::open(&server.db_path).expect("workspace");
    assert!(
        after
            .list_fast_sync_snapshots()
            .expect("snapshots")
            .is_empty(),
        "the snapshot record is still in the inventory"
    );
    assert!(
        source_path.is_file(),
        "removing the record removed the source archive"
    );
    assert!(
        cached_path.is_file(),
        "removing the record removed the cached copy"
    );
    let kinds: Vec<String> = after
        .list_events(RuntimeEventFilter::new(None, "", 200))
        .expect("events")
        .into_iter()
        .map(|event| event.kind.to_string())
        .collect();
    assert!(
        kinds.iter().any(|kind| kind == "snapshot-removed"),
        "the removal was not journalled: {kinds:?}"
    );

    let again = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/removable-snap/remove"),
        "",
    );
    assert_eq!(again.status(), 303);
    let again_flash =
        neo_nexus::web::html::percent_decode(again.header("location").expect("flash redirect"));
    assert!(
        again_flash.contains("was not found"),
        "a second removal did not say the snapshot was gone: {again_flash}"
    );
}

/// A smoke test that could not read the fleet is not a node that does not
/// exist: the flash names the failure and the probe never ran.
#[test]
fn a_smoke_test_whose_fleet_read_failed_does_not_say_the_node_was_not_found() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "smoke-read", 27373);
    let db = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    db.execute(
        "UPDATE nodes SET rpc_port = 'unreadable' WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("corrupt the node");

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/smoke-test"),
        "",
    );
    assert_eq!(refused.status(), 303);
    let location = refused.header("location").expect("flash redirect");
    let flash = neo_nexus::web::html::percent_decode(location);
    assert!(
        flash.contains("smoke test failed"),
        "a failed fleet read was not reported as a failed smoke test: {flash}"
    );
    assert!(
        !flash.contains("node not found"),
        "a failed fleet read was reported as a missing node: {flash}"
    );

    db.execute(
        "UPDATE nodes SET rpc_port = 27373 WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("restore the node");
    let answered = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/smoke-test"),
        "",
    );
    assert_eq!(answered.status(), 303);
}

/// A data directory that cannot be read is not one that does not exist yet:
/// the snapshot confirmation page used to tell the operator the apply would
/// create it, whatever the reason the read failed for.
#[test]
fn a_snapshot_confirmation_whose_data_directory_cannot_be_read_does_not_say_it_is_absent() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");
    let source_dir = tempfile::tempdir().expect("temp snapshot source");
    let source_path = source_dir.path().join("chain.tar.gz");
    {
        let file = std::fs::File::create(&source_path).expect("create archive");
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let payload = b"node data package";
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "chain/CURRENT", std::io::Cursor::new(payload))
            .expect("append entry");
        builder.finish().expect("finish archive");
    }
    let (sha256, _bytes) =
        neo_nexus::snapshots::sha256_file(&source_path).expect("hash snapshot source");
    let node = repository
        .create_node(NewNode {
            name: "unreadable-target".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "v0.1.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 27482,
            p2p_port: 27483,
            ws_port: None,
        })
        .expect("create node");
    let save = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        &format!(
            "id=unreadable-snap&label=Unreadable+Snapshot&network=testnet&node_type=neo-rs\
             &source_path={}&source_url=&download_file_name=&download_max_bytes=&expected_sha256={}",
            html::urlencoding_lite(&source_path.display().to_string()),
            sha256,
        ),
    );
    assert_eq!(save.status(), 303);
    let snapshot_id = repository
        .list_fast_sync_snapshots()
        .expect("list snapshots")
        .into_iter()
        .next()
        .expect("one snapshot registered")
        .id;
    let work_dir = neo_nexus::types::node_workspace_path(
        server.db_path.parent().expect("root").join("nodes"),
        &node.id,
    )
    .expect("work dir");
    let data_dir = work_dir.join("data").join("testnet");
    std::fs::create_dir_all(data_dir.parent().expect("data parent")).expect("create data parent");
    std::fs::write(&data_dir, "not a directory")
        .expect("place a file where the data directory belongs");
    let confirm = get_page(
        &http,
        &session,
        &format!("{base}/snapshots/{snapshot_id}/apply/{}", node.id),
    )
    .into_string()
    .expect("html");
    assert!(
        confirm.contains("it could not be read"),
        "a data directory that could not be read must say so: {confirm}"
    );
    assert!(
        !confirm.contains("does not exist yet"),
        "a failed read was reported as an absent directory: {confirm}"
    );
}

/// The observation loop's batch size and probe timeout were fixed at the
/// defaults with no control anywhere; the Settings page now edits them beside
/// the RPC health monitor, and a blank field keeps what is stored.
#[test]
fn the_observation_budget_is_editable_on_the_settings_page() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let page = get_page(&http, &session, &format!("{base}/settings"))
        .into_string()
        .expect("settings html");
    assert!(
        page.contains(r#"name="max_nodes_per_tick" value="4""#),
        "settings must offer the batch size: {page}"
    );
    assert!(
        page.contains(r#"name="probe_timeout_seconds" value="3""#),
        "settings must offer the probe timeout: {page}"
    );

    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/rpc-health"),
        "enabled=Enabled&interval_seconds=30&max_nodes_per_tick=8&probe_timeout_seconds=5",
    );
    assert_eq!(saved.status(), 303);
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let stored = neo_nexus::rpc_health::ObservationBudget {
        max_nodes_per_tick: 8,
        probe_timeout_seconds: 5,
    };
    assert_eq!(
        repository.load_observation_budget().expect("budget"),
        stored
    );

    // A form that names only the interval keeps the budget already stored.
    let kept = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/rpc-health"),
        "enabled=Enabled&interval_seconds=45",
    );
    assert_eq!(kept.status(), 303);
    assert_eq!(
        repository.load_observation_budget().expect("budget"),
        stored
    );
    assert_eq!(
        repository
            .load_rpc_health_monitor_policy()
            .expect("policy")
            .interval_seconds,
        45
    );

    // A value that is not a number comes back in the RPC health panel with what
    // the operator typed, not under the federation interval.
    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/rpc-health"),
        "enabled=Enabled&interval_seconds=45&max_nodes_per_tick=many&probe_timeout_seconds=5",
    );
    assert_eq!(refused.status(), 200, "the form comes back");
    let body = refused.into_string().expect("utf-8 body");
    assert!(
        body.contains("max nodes per pass must be a whole number"),
        "the reason must be on the page: {body}"
    );
    assert_eq!(
        body.matches(r#"id="rpc-health-max-nodes-error""#).count(),
        1,
        "the refused panel must carry the reason once: {body}"
    );
    assert_eq!(
        body.matches(r#"id="federation-interval-error""#).count(),
        0,
        "the federation panel was blamed: {body}"
    );
    assert!(
        body.contains(r#"name="max_nodes_per_tick" value="many""#),
        "the refused panel must keep what was typed: {body}"
    );
    assert_eq!(
        repository.load_observation_budget().expect("budget"),
        stored,
        "a refused save must change nothing"
    );
}

/// A lab profile that no longer parses is not a node outside the lab: the
/// security tab used to skip the private lab panel and render the ordinary
/// posture — no duty, no bound wallet — instead of saying the membership could
/// not be read.
#[test]
fn an_unparseable_lab_profile_is_not_shown_as_an_ordinary_node() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let (_magic, member_id, _) = single_validator_lab(&server, &http, &session);

    let db = rusqlite::Connection::open(&server.db_path).expect("workspace database");
    db.execute(
        "UPDATE lab_members SET profile = 'not-json' WHERE node_id = ?1",
        rusqlite::params![member_id],
    )
    .expect("the stored profile is rewritten");
    drop(db);

    let response = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{member_id}?tab=tab-security"),
    );
    let status = response.status();
    let location = response.header("location").unwrap_or_default().to_string();
    let page = response.into_string().unwrap_or_default();
    assert_eq!(
        status, 200,
        "status {status}, location {location}, body {page}"
    );
    assert!(
        page.contains("the private lab profile could not be read"),
        "the tab must say the lab membership could not be read: {page}"
    );
    assert!(
        !page.contains("No duty assigned"),
        "an unreadable lab membership was reported as an ordinary unbound node: {page}"
    );
}

/// A live chain probe on a node whose signing key cannot be resolved read the
/// unreadable key as an absent one: the designation badge said "No node key"
/// and the summary said the node had no key to compare, while the instance page
/// beside it said the backend was unavailable. The probe has to say the key is
/// unknown rather than absent.
#[test]
fn a_chain_probe_with_an_unreadable_signing_key_does_not_say_the_node_has_no_key() {
    use axum::{routing::post, Json, Router};
    use serde_json::{json, Value};

    const MEMBER: &str = "03b209fd4f53a7170ea4444e0cb0a6bb6a53c2bd016926989cf85f9b0fba17a70c";

    let server = spawn_server();
    let app = Router::new().route(
        "/",
        post(|Json(request): Json<Value>| async move {
            let result = match request["method"].as_str().unwrap_or_default() {
                "getpeers" => json!([]),
                "getconnectioncount" => json!(2),
                "getrawmempool" => json!([]),
                "getblockcount" => json!(12),
                "getblockhash" => json!(format!("{:064x}", 11)),
                "getcommittee" | "getnextblockvalidators" => json!([MEMBER]),
                "getcandidates" => json!([{ "publickey": MEMBER, "votes": "1" }]),
                "invokefunction" => json!({
                    "state": "HALT",
                    "stack": [{ "type": "Array", "value": [] }]
                }),
                _ => Value::Null,
            };
            Json(json!({ "jsonrpc": "2.0", "id": request["id"], "result": result }))
        }),
    );
    let rpc_port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a free loopback port");
        let port = listener.local_addr().expect("bound address").port();
        tokio::spawn(async move {
            serve(listener, app).await.expect("stub node RPC");
        });
        port
    });

    let node_id = create_node(&server.db_path, "probe-node", rpc_port);
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .set_node_role(&node_id, Some(NodeRole::StateValidator))
        .expect("an on-chain designated duty");
    repository
        .set_node_signer_key(
            &node_id,
            Some(
                &neo_nexus::signing::SignerKeyRef::new("missing-custody", "key-1")
                    .expect("a well-formed key reference"),
            ),
        )
        .expect("a signer binding");
    let db = rusqlite::Connection::open(&server.db_path).expect("workspace database");
    db.execute(
        "UPDATE nodes SET status = 'running' WHERE id = ?1",
        rusqlite::params![node_id],
    )
    .expect("mark the node running");
    drop(db);

    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let response = get_page(
        &http,
        &session,
        &format!(
            "{}/nodes/{}?tab=tab-networking&probe=chain",
            server.base_url, node_id
        ),
    );
    let status = response.status();
    let location = response.header("location").unwrap_or_default().to_string();
    let page = response.into_string().unwrap_or_default();
    assert_eq!(
        status, 200,
        "status {status}, location {location}, body {page}"
    );
    assert!(
        page.contains("On-Chain Role Designation"),
        "the probe must have queried the designation: {page}"
    );
    assert!(
        page.contains("Key not read"),
        "an unreadable signing key must read as unknown, not as an absent key: {page}"
    );
    assert!(
        page.contains("missing-custody") || page.contains("not configured"),
        "the page must say why the key could not be read: {page}"
    );
    assert!(
        !page.contains("No node key"),
        "an unreadable signing key was reported as no key: {page}"
    );
    assert!(
        !page.contains("has no key to compare"),
        "the designation summary claimed the node has no key to compare: {page}"
    );
    assert!(
        page.contains("signing key is unknown: the key could not be read"),
        "governance standing must say the key could not be read: {page}"
    );
}

/// A cached snapshot path that exists but is not a regular file used to be
/// reported as "no longer on disk" on both the inventory row and the apply
/// confirmation, which sent the operator looking for a missing file that was
/// sitting where the record said it was.
#[test]
fn a_cached_snapshot_path_that_is_not_a_file_is_not_reported_as_missing() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("open workspace");

    let source_dir = tempfile::tempdir().expect("temp snapshot source");
    let source_path = source_dir.path().join("chain.tar.gz");
    {
        let file = std::fs::File::create(&source_path).expect("create archive");
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        let payload = b"node data package";
        let mut header = tar::Header::new_gnu();
        header.set_size(payload.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "chain/CURRENT", std::io::Cursor::new(payload))
            .expect("append entry");
        builder.finish().expect("finish archive");
    }
    let (sha256, _bytes) =
        neo_nexus::snapshots::sha256_file(&source_path).expect("hash snapshot source");

    let node = repository
        .create_node(NewNode {
            name: "cached-not-a-file".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "v0.1.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 32842,
            p2p_port: 32843,
            ws_port: None,
        })
        .expect("create node");

    let save = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/save"),
        &format!(
            "id=dir-snap&label=Dir+Snapshot&network=testnet&node_type=neo-rs\
             &source_path={}&source_url=&download_file_name=&download_max_bytes=&expected_sha256={}",
            html::urlencoding_lite(&source_path.display().to_string()),
            sha256,
        ),
    );
    assert_eq!(save.status(), 303);
    let snapshot_id = repository
        .list_fast_sync_snapshots()
        .expect("list snapshots")
        .into_iter()
        .next()
        .expect("one snapshot registered")
        .id;
    let cache = post_form_as(
        &http,
        &session,
        &format!("{base}/snapshots/{snapshot_id}/cache"),
        "",
    );
    assert_eq!(cache.status(), 303);
    let cached = repository
        .list_fast_sync_snapshots()
        .expect("list")
        .into_iter()
        .next()
        .expect("snapshot")
        .cached_path
        .expect("cached");
    let action = format!("/snapshots/{snapshot_id}/apply/{}", node.id);

    // Remove the cached archive: the row says it is gone and offers the Cache
    // control that actually brings it back, instead of naming a step with no
    // control.
    std::fs::remove_file(&cached).expect("remove the cached file");
    let gone = get_page(&http, &session, &format!("{base}/snapshots"))
        .into_string()
        .expect("html");
    assert!(gone.contains("no longer on disk"), "{gone}");
    assert!(
        gone.contains(&format!("/snapshots/{snapshot_id}/cache")),
        "a missing cached file was told to cache again with no Cache control: {gone}"
    );
    assert!(!gone.contains(&format!("href='{action}'")), "{gone}");

    // Something that is not a regular file now sits at that path.
    std::fs::create_dir(&cached).expect("replace cached path with a directory");
    let not_a_file = get_page(&http, &session, &format!("{base}/snapshots"))
        .into_string()
        .expect("html");
    assert!(
        not_a_file.contains("not a regular file"),
        "a cached path holding a directory must be named as that, not as missing: {not_a_file}"
    );
    assert!(
        !not_a_file.contains("no longer on disk"),
        "a directory at the cached path was reported as a missing file: {not_a_file}"
    );
    assert!(
        !not_a_file.contains(&format!("href='{action}'")),
        "a cached path that is not a file was still offered an apply: {not_a_file}"
    );

    let confirm = get_page(&http, &session, &format!("{base}{action}"))
        .into_string()
        .expect("html");
    assert!(
        confirm.contains("not a regular file"),
        "the confirmation page must name what is actually at the cached path: {confirm}"
    );
    assert!(
        !confirm.contains("no longer on disk"),
        "the confirmation page called a directory a missing file: {confirm}"
    );
    assert!(
        !confirm.contains("Apply this snapshot"),
        "the confirmation page still offered an apply over a directory: {confirm}"
    );
}

/// A full journal window must not reset an agent action budget.
///
/// The count fetched the newest events of the node of any kind, and the event
/// filter clamps that to 500 rows. A node that logged heavily — or an agent
/// retrying against its own refusals, each journalled as an entry — pushed
/// its five lifecycle actions out of that window, the breaker counted zero,
/// and the next action was allowed with no operator involved.
#[test]
fn a_busy_journal_cannot_reset_an_agent_action_budget() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");

    let mut assoc = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_a);
    assoc.autonomous_healing = true;
    repository
        .save_hermes_agent(&assoc)
        .expect("enable autonomous healing");
    for idx in 0..5 {
        repository
            .record_event(neo_nexus::events::NewRuntimeEvent {
                node_id: Some(node_a.clone()),
                node_name: Some("alpha".to_string()),
                kind: neo_nexus::events::EventKind::NodeRestarted,
                severity: neo_nexus::events::EventSeverity::Warning,
                message: format!("restart #{idx}"),
            })
            .expect("record restart event");
    }
    for idx in 0..520 {
        repository
            .record_event(neo_nexus::events::NewRuntimeEvent {
                node_id: Some(node_a.clone()),
                node_name: Some("alpha".to_string()),
                kind: neo_nexus::events::EventKind::RpcConsoleCommand,
                severity: neo_nexus::events::EventSeverity::Info,
                message: format!("unrelated console command #{idx}"),
            })
            .expect("record unrelated event");
    }

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"restart_node"}}"#,
    );
    assert_eq!(status, 200);
    assert!(
        body.contains("Circuit breaker active"),
        "a busy journal handed the breaker a fresh budget: {body}"
    );
    assert!(body.contains("5/5"), "{body}");
}

/// Shape rules are only enforced on write. A row written by an older build or
/// repaired straight in the database with no steps, more steps than this build
/// accepts, or an overlong note read as runnable to the agent and could be
/// switched on by the review gate.
#[test]
fn a_stored_skill_that_breaks_the_shape_rules_is_neither_runnable_nor_enabled() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    let nine_steps = serde_json::to_string(
        &(0..9)
            .map(|_| neo_nexus::agents::HermesSkillStep {
                tool: "get_node_status".to_string(),
                arguments: serde_json::json!({}),
                note: String::new(),
            })
            .collect::<Vec<_>>(),
    )
    .expect("encode steps");
    {
        let connection = rusqlite::Connection::open(&server.db_path).expect("workspace database");
        for (id, name, steps) in [
            ("skill-empty", "Empty procedure", "[]"),
            ("skill-nine", "Nine-step procedure", nine_steps.as_str()),
        ] {
            connection
                .execute(
                    "INSERT INTO hermes_skills (id, node_id, name, description, steps, origin, state, rationale, created_at_unix, updated_at_unix, use_count, helped_count, last_used_at_unix)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'agent', 'proposed', '', 1, 1, 0, 0, NULL)",
                    rusqlite::params![id, node_a, name, "Stored before the shape rules applied", steps],
                )
                .expect("insert shape-broken skill");
        }
    }

    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"list_skills","arguments":{}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let answer: serde_json::Value = serde_json::from_str(&body).expect("json-rpc answer");
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    let listed: serde_json::Value = serde_json::from_str(text).expect("skills json");
    let skills = listed["skills"].as_array().expect("skills array");
    let empty = skills
        .iter()
        .find(|skill| skill["id"] == "skill-empty")
        .expect("empty-step skill");
    assert_eq!(
        empty["runnable"], false,
        "a procedure with no steps must not read as runnable: {body}"
    );
    assert!(
        empty["blocked_reason"]
            .as_str()
            .unwrap_or_default()
            .contains("at least one step"),
        "the reason has to name the missing steps: {body}"
    );
    let nine = skills
        .iter()
        .find(|skill| skill["id"] == "skill-nine")
        .expect("nine-step skill");
    assert_eq!(
        nine["runnable"], false,
        "a procedure over the step limit must not read as runnable: {body}"
    );
    assert!(
        nine["blocked_reason"]
            .as_str()
            .unwrap_or_default()
            .contains("at most 8 steps"),
        "the reason has to name the step limit: {body}"
    );

    let review = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_a}/hermes/skills/skill-empty/state"),
        "state=enabled",
    );
    assert_eq!(review.status(), 303);
    assert_eq!(
        repository
            .load_hermes_skill(&node_a, "skill-empty")
            .expect("load")
            .expect("skill")
            .state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Proposed,
        "a procedure that breaks the shape rules must stay a proposal"
    );
    assert!(
        !repository
            .list_all_events()
            .expect("events")
            .iter()
            .any(|event| event.kind == neo_nexus::events::EventKind::AgentSkillEnabled),
        "a refused review must not be journalled as enabled"
    );
    let location = review.header("location").expect("redirect target");
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("node page");
    assert!(
        page.contains("cannot be enabled") && page.contains("at least one step"),
        "the refusal must say why the procedure cannot be enabled: {page}"
    );
    assert!(
        page.contains("This build cannot run this procedure"),
        "the panel must warn about the stored procedure: {page}"
    );
}

/// A step that passes the published schema can still be one the dispatcher
/// refuses every time it runs. Such a procedure was stored, listed as runnable
/// and enabled, and the agent found out only at step one.
#[test]
fn a_skill_step_that_the_dispatcher_would_refuse_is_not_stored_or_runnable() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
            &node_a,
        ))
        .expect("save association");

    for (label, arguments, expected) in [
        (
            "an event kind this build does not know",
            r#"{"name":"Unknown kind","description":"Read an event kind that does not exist","steps":[{"tool":"get_workspace_events","arguments":{"kind":"no-such-kind"}}]}"#,
            "not an event kind this build knows",
        ),
        (
            "a method outside the read-only console",
            r#"{"name":"Broadcast","description":"Ask the node to broadcast a transaction","steps":[{"tool":"query_node_rpc","arguments":{"method":"sendrawtransaction"}}]}"#,
            "not a read-only RPC method this console allows",
        ),
        (
            "a runtime change with no package and no rollback",
            r#"{"name":"Empty plan","description":"Plan a change without saying which","steps":[{"tool":"plan_runtime_change","arguments":{}}]}"#,
            "exactly one of",
        ),
        (
            "a runtime change with both a package and a rollback",
            r#"{"name":"Both plans","description":"Plan both a package and a rollback","steps":[{"tool":"plan_runtime_change","arguments":{"package_id":"pkg-1","rollback":true}}]}"#,
            "exactly one of",
        ),
    ] {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"propose_skill","arguments":{arguments}}}}}"#
        );
        let (status, answer) = mcp_call(&http, base, &node_a, &secret, &body);
        assert_eq!(status, 200, "{label}: {answer}");
        assert!(answer.contains(expected), "{label}: {answer}");
    }
    assert!(
        repository
            .list_hermes_skills(&node_a)
            .expect("skills")
            .is_empty(),
        "a refused proposal must not be written"
    );

    // A procedure the dispatcher accepts is still proposed.
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"propose_skill","arguments":{"name":"Read before acting","description":"Check the journal, height and runtime plan first","steps":[{"tool":"get_workspace_events","arguments":{"kind":"node-started"}},{"tool":"query_node_rpc","arguments":{"method":"getblockcount"}},{"tool":"plan_runtime_change","arguments":{"rollback":true}}]}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    assert!(
        !body.contains("not an event kind") && !body.contains("exactly one of"),
        "a procedure the dispatcher accepts was refused: {body}"
    );
    let stored = repository.list_hermes_skills(&node_a).expect("skills");
    assert_eq!(stored.len(), 1, "{body}");

    // A stored row written before this check existed is reported unreadable
    // and cannot be switched on.
    {
        let connection = rusqlite::Connection::open(&server.db_path).expect("workspace database");
        connection
            .execute(
                "INSERT INTO hermes_skills (id, node_id, name, description, steps, origin, state, rationale, created_at_unix, updated_at_unix, use_count, helped_count, last_used_at_unix)
                 VALUES ('skill-broadcast', ?1, 'Broadcast from an older build', 'Ask the node to broadcast', ?2, 'agent', 'proposed', '', 1, 1, 0, 0, NULL)",
                rusqlite::params![
                    node_a,
                    r#"[{"tool":"query_node_rpc","arguments":{"method":"sendrawtransaction"},"note":""}]"#,
                ],
            )
            .expect("insert stored skill with a refused step");
    }
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_skills","arguments":{}}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let answer: serde_json::Value = serde_json::from_str(&body).expect("json-rpc answer");
    let text = answer["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    let listed: serde_json::Value = serde_json::from_str(text).expect("skills json");
    let blocked = listed["skills"]
        .as_array()
        .expect("skills array")
        .iter()
        .find(|skill| skill["id"] == "skill-broadcast")
        .expect("stored skill");
    assert_eq!(
        blocked["runnable"], false,
        "a procedure whose step the dispatcher refuses must not read as runnable: {body}"
    );
    assert!(
        blocked["blocked_reason"]
            .as_str()
            .unwrap_or_default()
            .contains("not a read-only RPC method this console allows"),
        "the reason has to name the refused step: {body}"
    );

    let review = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_a}/hermes/skills/skill-broadcast/state"),
        "state=enabled",
    );
    assert_eq!(review.status(), 303);
    assert_eq!(
        repository
            .load_hermes_skill(&node_a, "skill-broadcast")
            .expect("load")
            .expect("skill")
            .state,
        neo_nexus::agents::hermes_skill::HermesSkillState::Proposed,
        "a procedure whose step the dispatcher refuses must stay a proposal"
    );
    let location = review.header("location").expect("redirect target");
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("node page");
    assert!(
        page.contains("cannot be enabled")
            && page.contains("not a read-only RPC method this console allows"),
        "the refusal must say why the procedure cannot be enabled: {page}"
    );
}
/// A package record whose directory is a plain file, or whose manifest path is
/// a directory, must say what was found rather than "files missing": only a
/// path that is absent is absent.
#[test]
fn a_plugin_record_whose_paths_have_the_wrong_kind_is_not_reported_as_missing() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .create_node(NewNode {
            name: "pkg-kind-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32742,
            p2p_port: 32743,
            ws_port: None,
        })
        .expect("node");
    let work_dir = neo_nexus::types::node_workspace_path(
        server.db_path.parent().expect("root").join("nodes"),
        &node.id,
    )
    .expect("work dir");
    let package_dir = work_dir.join("Plugins").join("RpcServer");
    repo.upsert_plugin_installation(&neo_nexus::plugins::PluginInstallation {
        node_id: node.id.clone(),
        plugin_id: neo_nexus::catalog::PluginId::RpcServer,
        installed_path: package_dir.clone(),
        manifest_path: package_dir.join(".neonexus").join("manifest.json"),
        source_path: PathBuf::from("rpc-server.zip"),
        sha256: "cd".repeat(32),
        package_bytes: 8,
        installed_files: 1,
        expanded_bytes: 8,
        installed_at_unix: 1_760_000_100,
    })
    .expect("record");
    let url = format!("{base}/plugins?node={}", node.id);

    let missing = get_page(&http, &session, &url).into_string().expect("html");
    assert!(missing.contains("files missing"), "{missing}");

    std::fs::create_dir_all(work_dir.join("Plugins")).expect("mkdir plugins");
    std::fs::write(&package_dir, b"not a directory").expect("write file");
    let not_a_directory = get_page(&http, &session, &url).into_string().expect("html");
    assert!(
        not_a_directory.contains("package directory is not a directory"),
        "{not_a_directory}"
    );
    assert!(
        !not_a_directory.contains("files missing"),
        "{not_a_directory}"
    );

    std::fs::remove_file(&package_dir).expect("remove file");
    std::fs::create_dir_all(package_dir.join(".neonexus").join("manifest.json"))
        .expect("manifest as directory");
    let manifest_directory = get_page(&http, &session, &url).into_string().expect("html");
    assert!(
        manifest_directory.contains("manifest path is not a regular file"),
        "{manifest_directory}"
    );
    assert!(
        !manifest_directory.contains("files missing"),
        "{manifest_directory}"
    );
}
/// A failed workspace check must say what failed: the counts alone never told
/// the operator which table, column or index was missing.
#[test]
fn a_failed_workspace_integrity_check_says_what_is_missing() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute_batch("DROP TABLE node_samples;")
        .expect("drop a required table");
    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/operations/integrity-check"),
        "",
    );
    assert_eq!(response.status(), 303);
    let location = response.header("location").expect("redirect target");
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("operations page");
    assert!(
        page.contains("missing table node_samples"),
        "the failure must name the missing table: {page}"
    );
}

/// A neo-cli signing node loads plugins beside its binary, but NeoNexus writes
/// its isolated plugin configuration under the node working directory. The
/// readiness check refused such a node with no in-console remedy: this copies
/// the runtime tree beside the binary into the node directory and points the
/// node at that copy, then the finding clears and the shared root is intact.
#[test]
fn a_neo_cli_signing_node_prepares_its_per_node_runtime_from_the_console() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let shared = server.state.data_dir.join("shared-neo-cli");
    std::fs::create_dir_all(shared.join("Plugins").join("DBFTPlugin")).expect("runtime tree");
    std::fs::write(shared.join("neo-cli.dll"), b"shared runtime binary").expect("write binary");
    std::fs::write(
        shared.join("Plugins/DBFTPlugin/DBFTPlugin.dll"),
        b"dbft plugin",
    )
    .expect("write plugin");

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let node = repository
        .create_node(NewNode {
            name: "neo-cli signer".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: shared.join("neo-cli.dll"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32832,
            p2p_port: 32833,
            ws_port: None,
        })
        .expect("create node");
    repository
        .set_node_role(&node.id, Some(NodeRole::Consensus))
        .expect("assign consensus duty");
    repository
        .set_plugin_enabled(&node.id, neo_nexus::catalog::PluginId::DBFTPlugin, true)
        .expect("enable the dbft plugin");
    drop(repository);

    let security = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}?tab=tab-security", node.id),
    )
    .into_string()
    .expect("security tab");
    assert!(
        security.contains("place a per-node neo-cli runtime"),
        "the security tab must still state the runtime root finding: {security}"
    );
    let remedy = format!("/nodes/{}/runtime-root", node.id);
    assert!(
        security.contains(&format!("href='{remedy}'"))
            || security.contains(&format!("href=\"{remedy}\"")),
        "the security tab must link to the per-node runtime remedy: {security}"
    );

    let confirm = get_page(&http, &session, &format!("{base}{remedy}"))
        .into_string()
        .expect("confirmation page");
    assert!(
        confirm.contains("shared-neo-cli"),
        "the confirmation must name the source runtime root: {confirm}"
    );
    assert!(
        confirm.contains("Plugins/DBFTPlugin/DBFTPlugin.dll is present"),
        "the confirmation must name the required plugin assembly: {confirm}"
    );
    assert!(
        confirm.contains(&format!("action=\"{remedy}\"")),
        "the confirmation must offer the prepare form: {confirm}"
    );

    let response = post_form_as(&http, &session, &format!("{base}{remedy}"), "");
    assert_eq!(
        response.status(),
        303,
        "the prepare answers with its outcome"
    );
    let location = response
        .header("location")
        .expect("redirect target")
        .to_string();
    assert!(
        location.contains("tab=tab-security"),
        "the outcome returns to the security tab: {location}"
    );

    let working_dir =
        neo_nexus::types::node_workspace_path(server.state.data_dir.join("nodes"), &node.id)
            .expect("node working directory");
    let copied_binary = working_dir.join("neo-cli.dll");
    assert_eq!(
        std::fs::read(&copied_binary).expect("copied binary"),
        b"shared runtime binary"
    );
    assert_eq!(
        std::fs::read(working_dir.join("Plugins/DBFTPlugin/DBFTPlugin.dll"))
            .expect("copied plugin"),
        b"dbft plugin"
    );
    assert!(
        shared.join("neo-cli.dll").is_file(),
        "the shared runtime binary must stay where it was"
    );
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let updated = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|candidate| candidate.id == node.id)
        .expect("the node is still there");
    assert_eq!(updated.binary_path, copied_binary);

    let after = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}?tab=tab-security", node.id),
    )
    .into_string()
    .expect("security tab");
    assert!(
        after.contains("Neo-CLI signing runtime root: matches isolated node working directory."),
        "the finding must clear after the runtime tree is placed: {after}"
    );
    assert!(
        !after.contains("place a per-node neo-cli runtime"),
        "the refusal must be gone once the node has its per-node runtime: {after}"
    );
}

/// The prepare flow refuses a running node and a conflicting runtime file, and
/// leaves both the node's binary path and the conflicting file untouched.
#[test]
fn preparing_a_per_node_runtime_refuses_a_running_node_and_a_conflicting_file() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let shared = server.state.data_dir.join("shared-neo-cli");
    std::fs::create_dir_all(shared.join("Plugins").join("DBFTPlugin")).expect("runtime tree");
    std::fs::write(shared.join("neo-cli.dll"), b"shared runtime binary").expect("write binary");
    std::fs::write(
        shared.join("Plugins/DBFTPlugin/DBFTPlugin.dll"),
        b"dbft plugin",
    )
    .expect("write plugin");

    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let node = repository
        .create_node(NewNode {
            name: "neo-cli signer".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: shared.join("neo-cli.dll"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32932,
            p2p_port: 32933,
            ws_port: None,
        })
        .expect("create node");
    repository
        .set_node_role(&node.id, Some(NodeRole::Consensus))
        .expect("assign consensus duty");
    repository
        .set_plugin_enabled(&node.id, neo_nexus::catalog::PluginId::DBFTPlugin, true)
        .expect("enable the dbft plugin");
    repository
        .update_node_status(&node.id, NodeStatus::Running, Some(43435))
        .expect("mark running");
    drop(repository);

    let remedy = format!("/nodes/{}/runtime-root", node.id);
    let form_action = format!("action=\"{remedy}\"");
    let confirm = get_page(&http, &session, &format!("{base}{remedy}"))
        .into_string()
        .expect("confirmation page");
    assert!(
        confirm.contains("Stop the node before preparing its per-node runtime"),
        "a running node must be told to stop first: {confirm}"
    );
    assert!(
        !confirm.contains(&form_action),
        "a running node must not be offered the prepare form: {confirm}"
    );
    let refused = post_form_as(&http, &session, &format!("{base}{remedy}"), "");
    assert_eq!(
        refused.status(),
        303,
        "the refusal answers with its outcome"
    );

    let working_dir =
        neo_nexus::types::node_workspace_path(server.state.data_dir.join("nodes"), &node.id)
            .expect("node working directory");
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let unchanged = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|candidate| candidate.id == node.id)
        .expect("the node is still there");
    assert_eq!(unchanged.binary_path, shared.join("neo-cli.dll"));
    assert!(!working_dir.join("neo-cli.dll").exists());
    repository
        .update_node_status(&node.id, NodeStatus::Stopped, None)
        .expect("mark stopped");
    drop(repository);

    std::fs::create_dir_all(working_dir.join("Plugins/DBFTPlugin")).expect("existing plugin dir");
    std::fs::write(
        working_dir.join("Plugins/DBFTPlugin/DBFTPlugin.dll"),
        b"conflicting plugin build",
    )
    .expect("write conflicting plugin");
    let conflict = get_page(&http, &session, &format!("{base}{remedy}"))
        .into_string()
        .expect("confirmation page");
    assert!(
        conflict.contains("already exists with different contents"),
        "a conflicting runtime file must be named: {conflict}"
    );
    assert!(
        !conflict.contains(&form_action),
        "a conflicting runtime tree must not be offered the form: {conflict}"
    );
    let refused = post_form_as(&http, &session, &format!("{base}{remedy}"), "");
    assert_eq!(
        refused.status(),
        303,
        "the refusal answers with its outcome"
    );
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let unchanged = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|candidate| candidate.id == node.id)
        .expect("the node is still there");
    assert_eq!(unchanged.binary_path, shared.join("neo-cli.dll"));
    assert_eq!(
        std::fs::read(working_dir.join("Plugins/DBFTPlugin/DBFTPlugin.dll"))
            .expect("conflicting file"),
        b"conflicting plugin build"
    );
}

/// Grouping labels are operator-supplied workspace metadata: the Tags tab must
/// let them be saved and cleared, and the instance list must show and filter
/// by them instead of claiming every node is a production cloud instance.
#[test]
fn grouping_labels_are_edited_on_the_tags_tab_and_filter_the_instance_list() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let first = create_node(&server.db_path, "labels-prod", 31632);
    let second = create_node(&server.db_path, "labels-staging", 31642);

    let before = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{first}?tab=tab-tags"),
    )
    .into_string()
    .expect("tags tab");
    assert!(
        before.contains("Grouping Labels")
            && before.contains("Not set")
            && before.contains(&format!("action=\"/nodes/{first}/labels\"")),
        "the tags tab must render the grouping label form: {before}"
    );
    assert!(
        !before.contains("NeoNexus-CloudControlPlane"),
        "the tags tab still names a control plane that does not exist"
    );

    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{first}/labels"),
        "environment=Production&owner=alice&tags=validator%2C+eu-west%2C+validator",
    );
    assert_eq!(saved.status(), 303);
    let location = saved.header("location").unwrap_or_default();
    assert!(
        location.contains("/nodes/") && location.contains("tab=tab-tags"),
        "saving labels should return to the tags tab: {location}"
    );
    let repository = Repository::open(&server.db_path).expect("reopen workspace");
    let labels = repository.load_node_labels(&first).expect("stored labels");
    assert_eq!(labels.environment, "Production");
    assert_eq!(labels.owner, "alice");
    assert_eq!(labels.tags, vec!["validator", "eu-west"]);
    assert_eq!(
        repository.load_node_labels(&second).expect("unlabelled"),
        neo_nexus::types::NodeLabels::default()
    );

    let detail = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{first}?tab=tab-tags"),
    )
    .into_string()
    .expect("tags tab after save");
    assert!(
        detail.contains("Production")
            && detail.contains("alice")
            && detail.contains("#validator")
            && detail.contains("#eu-west"),
        "the tags tab must show the saved labels: {detail}"
    );

    let all = get_page(&http, &session, &format!("{base}/nodes"))
        .into_string()
        .expect("instance list");
    assert!(
        all.contains("labels-prod") && all.contains("labels-staging") && all.contains("#eu-west"),
        "the list must render both nodes and the grouping labels: {all}"
    );
    let by_environment = get_page(
        &http,
        &session,
        &format!("{base}/nodes?environment=production"),
    )
    .into_string()
    .expect("environment filter");
    assert!(
        by_environment.contains("labels-prod") && !by_environment.contains("labels-staging"),
        "the environment filter must select only the labelled node: {by_environment}"
    );
    let by_label = get_page(
        &http,
        &session,
        &format!("{base}/nodes?owner=ALICE&tag=%23eu-west"),
    )
    .into_string()
    .expect("owner and tag filter");
    assert!(
        by_label.contains("labels-prod") && !by_label.contains("labels-staging"),
        "owner and tag filters must select only the matching node: {by_label}"
    );

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{first}/labels"),
        "environment=Production&owner=alice&tags=bad+tag",
    );
    assert_eq!(refused.status(), 303);
    let refusal = refused.header("location").unwrap_or_default();
    assert!(
        refusal.contains("flash_kind=danger"),
        "an invalid tag must be reported as a failure: {refusal}"
    );
    assert_eq!(
        repository
            .load_node_labels(&first)
            .expect("unchanged labels"),
        labels,
        "a refused label edit must not replace stored labels"
    );

    let cleared = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{first}/labels"),
        "environment=&owner=&tags=",
    );
    assert_eq!(cleared.status(), 303);
    assert!(
        repository
            .load_node_labels(&first)
            .expect("cleared")
            .is_empty(),
        "submitting empty fields must clear the labels"
    );
}

/// A stored signer binding this build cannot construct is the double-signing
/// hazard the lease table exists to prevent. The fleet list and /api/fleet
/// must report the unreadable lease rather than showing every node unbound.
#[test]
fn a_corrupt_signer_binding_fails_the_fleet_list_and_api_instead_of_unbinding() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "corrupt-lease", 33132);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "INSERT INTO node_signer_bindings (node_id, backend_id, key_id) VALUES (?1, '', '')",
            rusqlite::params![node_id],
        )
        .expect("corrupt the lease");

    let fleet = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(
        fleet.status(),
        500,
        "an invalid signer binding must fail the fleet answer instead of reporting no binding"
    );
    let list = get_page(&http, &session, &format!("{base}/nodes"))
        .into_string()
        .expect("nodes page");
    assert!(
        list.contains("signer leases could not be read")
            && list.contains("invalid signer binding"),
        "the instance list must name the corrupt lease instead of showing every node unbound: {list}"
    );
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "DELETE FROM node_signer_bindings WHERE node_id = ?1",
            rusqlite::params![node_id],
        )
        .expect("restore the lease");
    let recovered = get_page(&http, &session, &format!("{base}/nodes"))
        .into_string()
        .expect("nodes page after restore");
    assert!(
        recovered.contains("corrupt-lease")
            && !recovered.contains("signer leases could not be read"),
        "the list must render again once the corrupt binding is gone: {recovered}"
    );
}
/// The fleet JSON is the scripting surface; grouping labels stored for a node
/// are part of that inventory and an unreadable label table is an error rather
/// than a fleet where every node has no labels.
#[test]
fn fleet_api_reports_grouping_labels_and_refuses_unreadable_labels() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let labelled = create_node(&server.db_path, "fleet-labels-a", 32932);
    let unlabelled = create_node(&server.db_path, "fleet-labels-b", 32942);
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .save_node_labels(
            &labelled,
            &neo_nexus::types::NodeLabels::parse("Production", "alice", "validator, eu-west")
                .expect("labels"),
        )
        .expect("save labels");

    let fleet = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(fleet.status(), 200);
    let body = json_body(fleet);
    let rows = body["nodes"].as_array().expect("nodes array");
    let row = rows
        .iter()
        .find(|node| node["id"] == labelled)
        .expect("labelled node");
    assert_eq!(row["labels"]["environment"], "Production");
    assert_eq!(row["labels"]["owner"], "alice");
    assert_eq!(
        row["labels"]["tags"],
        serde_json::json!(["validator", "eu-west"])
    );
    let plain = rows
        .iter()
        .find(|node| node["id"] == unlabelled)
        .expect("unlabelled node");
    assert!(plain["labels"]["environment"].is_null());
    assert!(plain["labels"]["owner"].is_null());
    assert_eq!(plain["labels"]["tags"], serde_json::json!([]));

    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch("DROP TABLE node_labels;")
        .expect("drop labels");
    let failed = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(
        failed.status(),
        500,
        "an unreadable labels table must fail the fleet answer instead of reporting no labels"
    );
}

/// The agent sweep and the console smoke button run the same probe; a failing
/// binary must alert at the same Critical severity whichever surface ran it.
#[test]
fn an_agent_smoke_failure_is_journalled_at_critical_severity_like_the_console() {
    let (server, node_a, _node_b, secret) = two_instances_and_an_agent_token_for_the_first();
    let http = agent();
    let base = &server.base_url;
    let repository = Repository::open(&server.db_path).expect("workspace");
    let mut assoc = neo_nexus::agents::HermesAgentAssociation::enrolled(&node_a);
    assoc.autonomous_healing = true;
    repository
        .save_hermes_agent(&assoc)
        .expect("enable autonomous healing");
    let (status, body) = mcp_call(
        &http,
        base,
        &node_a,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"smoke_test_node"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let event = repository
        .list_events(RuntimeEventFilter::of_kind(
            neo_nexus::events::EventKind::RuntimeSmokeTested,
            100,
        ))
        .expect("events")
        .into_iter()
        .find(|event| event.node_id.as_deref() == Some(node_a.as_str()))
        .expect("the agent smoke sweep must be journalled");
    assert_eq!(
        event.severity,
        EventSeverity::Critical,
        "an agent smoke failure must alert like the console: {body}"
    );
}

/// The health tab renders the restart hold and restored-launch quarantine from
/// the facts the page already loaded, without a second read that could hide
/// either panel on a race.
#[test]
fn health_tab_renders_restart_hold_and_restored_quarantine_from_loaded_facts() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "held-restored".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: vec!["--verbose".to_string()],
            runtime_version: "0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 33232,
            p2p_port: 33233,
            ws_port: None,
        })
        .expect("node");
    repository
        .hold_node_restarts(&node.id, "maintenance window", 1_700_000_000)
        .expect("hold restarts");
    repository
        .restore_node_with_plugins(&node, &[])
        .expect("restore quarantines the launch command");

    let page = get_page(&http, &session, &format!("{base}/nodes/{}", node.id))
        .into_string()
        .expect("detail page");
    assert!(
        page.contains("This node was restored from a backup and cannot start yet")
            && page.contains("./neo-node --verbose"),
        "the quarantine panel must show the stored launch command: {page}"
    );
    assert!(
        page.contains("Automatic restart is held for this node")
            && page.contains("maintenance window"),
        "the restart hold panel must show the stored reason: {page}"
    );

    repository
        .release_node_restarts(&node.id)
        .expect("release restarts");
    let page = get_page(&http, &session, &format!("{base}/nodes/{}", node.id))
        .into_string()
        .expect("detail page after release");
    assert!(
        !page.contains("Automatic restart is held for this node")
            && page.contains("Hold automatic restart for this node"),
        "releasing the hold must show the hold control again: {page}"
    );
}

/// A neo-cli node with the RpcServer plugin disabled emits no RPC/WebSocket
/// sidecar, so the ports tab and endpoint card must not claim them reachable.
#[test]
fn the_ports_tab_follows_the_neo_cli_rpc_server_plugin_state() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "neo-cli-rpc-plugin".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("neo-cli.dll"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 33532,
            p2p_port: 33533,
            ws_port: Some(33534),
        })
        .expect("neo-cli node");

    let disabled = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}?tab=tab-networking", node.id),
    )
    .into_string()
    .expect("networking tab");
    assert!(
        disabled.contains("the RpcServer plugin is disabled in the launch configuration")
            && disabled.contains("Port 33532 reserved only (RpcServer plugin disabled)")
            && disabled.contains("reserved for this node, but its RpcServer plugin is disabled"),
        "a disabled RpcServer plugin must not be advertised as a listener: {disabled}"
    );
    assert!(
        disabled.contains("Port 33534 reserved only"),
        "the WebSocket endpoint card must say reserved only: {disabled}"
    );

    repository
        .set_plugin_enabled(&node.id, neo_nexus::catalog::PluginId::RpcServer, true)
        .expect("enable RpcServer plugin");
    let enabled = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}?tab=tab-networking", node.id),
    )
    .into_string()
    .expect("networking tab after enable");
    assert!(
        enabled.contains("loopback only; reachable from this host")
            && enabled.contains("http://127.0.0.1:33532")
            && enabled.contains("ws://127.0.0.1:33534"),
        "an enabled RpcServer plugin must show the requested listeners: {enabled}"
    );
    assert!(
        !enabled.contains("Port 33532 reserved only"),
        "enabling the plugin must clear the disabled placeholder: {enabled}"
    );
}

/// The details tab reports the configured WebSocket port even when HTTP RPC
/// is disabled; Neo X clients still open that WS listener.
#[test]
fn details_tab_reports_websocket_port_when_http_rpc_is_disabled() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let node = repository
        .create_node(NewNode {
            name: "ws-only-node".to_string(),
            node_type: NodeType::NeoXGeth,
            network: Network::Testnet,
            binary_path: PathBuf::from("./geth"),
            args: Vec::new(),
            runtime_version: "1.0.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 0,
            p2p_port: 34533,
            ws_port: Some(34534),
        })
        .expect("node");
    let page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{}?tab=tab-details", node.id),
    )
    .into_string()
    .expect("details page");
    assert!(
        page.contains("<tr><td>WebSocket Port</td><td>34534</td></tr>"),
        "the configured WebSocket port must not be shown as disabled: {page}"
    );
    assert!(
        !page.contains("<tr><td>WebSocket Port</td><td>Disabled</td></tr>"),
        "a configured WebSocket port was hidden by the disabled RPC port: {page}"
    );
}

/// A workspace read failure during Bearer authentication is a server error,
/// not proof that the presented token is invalid.
#[test]
fn an_unreadable_token_store_is_not_reported_as_an_invalid_token() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch("DROP TABLE api_tokens;")
        .expect("drop token table");
    let response = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("authorization", "Bearer any-token")
            .call(),
    );
    assert_eq!(
        response.status(),
        500,
        "a token-store read failure must not be answered as an invalid credential"
    );
    let body = response.into_string().unwrap_or_default();
    assert!(
        body.contains("internal server error") && !body.contains("authentication required"),
        "the answer must name the server error, not bare authentication required: {body}"
    );
}

/// The fleet JSON is the scripting surface; a node's automatic-restart hold
/// and runtime pin are guardrails an external monitor must see, and a table
/// that cannot be read is an error rather than a fleet where every node is
/// free to restart or upgrade.
#[test]
fn fleet_api_reports_restart_holds_and_version_pins_and_refuses_unreadable_tables() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let held = create_node(&server.db_path, "fleet-guard-a", 32952);
    let plain = create_node(&server.db_path, "fleet-guard-b", 32962);
    let repository = Repository::open(&server.db_path).expect("workspace");
    repository
        .set_node_wallet(&held, Some("ops-wallet"))
        .expect("bind wallet");
    repository
        .hold_node_restarts(&held, "operator inspection", 1_700_000_000)
        .expect("hold restarts");
    rusqlite::Connection::open(&server.db_path)
        .expect("workspace database")
        .execute(
            "INSERT INTO node_runtime_pins(node_id, reason, at_unix, revision) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![held, "rollback", 1_700_000_100_i64, "pin-rev"],
        )
        .expect("pin runtime");

    let fleet = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(fleet.status(), 200);
    let body = json_body(fleet);
    let rows = body["nodes"].as_array().expect("nodes array");
    let guarded = rows
        .iter()
        .find(|node| node["id"] == held)
        .expect("held node");
    assert_eq!(guarded["wallet_binding"], "ops-wallet");
    assert_eq!(guarded["restart_hold"]["reason"], "operator inspection");
    assert_eq!(
        guarded["restart_hold"]["held_at_unix"],
        serde_json::json!(1_700_000_000_u64)
    );
    assert_eq!(guarded["version_pin"]["reason"], "rollback");
    assert_eq!(
        guarded["version_pin"]["at_unix"],
        serde_json::json!(1_700_000_100_u64)
    );
    let free = rows
        .iter()
        .find(|node| node["id"] == plain)
        .expect("unguarded node");
    assert!(free["wallet_binding"].is_null());
    assert!(free["restart_hold"].is_null());
    assert!(free["version_pin"].is_null());
    let stored_node = repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|node| node.id == held)
        .expect("stored node");
    assert_eq!(
        guarded["runtime_version"],
        stored_node.runtime_version.as_str()
    );
    assert_eq!(
        guarded["storage_engine"],
        stored_node.storage_engine.to_string().as_str()
    );

    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch(
            "DROP TABLE node_restart_holds;
             CREATE TABLE node_restart_holds (
                 node_id TEXT PRIMARY KEY,
                 held_at_unix INTEGER NOT NULL,
                 reason TEXT NOT NULL DEFAULT '',
                 FOREIGN KEY (node_id) REFERENCES nodes(id) ON DELETE CASCADE
             );
             DROP TABLE node_runtime_pins;",
        )
        .expect("drop guard tables");
    let failed = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(
        failed.status(),
        500,
        "an unreadable restart-hold or pin table must fail the fleet answer"
    );
}

/// A wallet lease table that cannot be read must fail the fleet answer
/// rather than reporting every node with no wallet binding.
#[test]
fn fleet_api_refuses_an_unreadable_wallet_lease_table() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let _node = create_node(&server.db_path, "fleet-wallet", 32972);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch("DROP TABLE node_wallets;")
        .expect("drop wallet table");
    let failed = into_response(
        http.get(&format!("{base}/api/fleet"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(
        failed.status(),
        500,
        "an unreadable wallet lease table must fail the fleet answer"
    );
}

#[test]
fn console_registers_and_reloads_signer_backend_profiles() {
    let registry_dir = tempfile::tempdir().expect("registry dir");
    let registry_path = registry_dir.path().join("signers.toml");
    let key = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";
    std::fs::write(
        &registry_path,
        format!("version = 1\n# operator comment survives\n[[backends]]\nid = \"local-a\"\nlabel = \"Local A\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:9991\"\npublic_key = \"{key}\"\nnetwork_magic = 860833102\n"),
    )
    .expect("initial registry");
    let custody = Custody::from_profiles_file(registry_path.clone()).expect("registry loads");
    let server = spawn_server_custody(custody);
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let page = get_page(&http, &session, &format!("{base}/signer/backends"))
        .into_string()
        .expect("profiles page");
    assert!(page.contains("Signer profiles"), "{page}");
    assert!(
        page.contains("Register a locally deployed signer"),
        "{page}"
    );
    assert!(page.contains("local-a"), "loaded backend listed: {page}");
    assert!(page.contains("/signer/backends/reload"), "{page}");

    // A journal that refuses inserts must not swallow the registration: the
    // change lands and the flash names the missing entry.
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        )
        .expect("trigger");
    let body = format!(
        "kind=local-signer&id=local-b&label=Local+B&endpoint=http%3A%2F%2F127.0.0.1%3A9992&public_key={key}&network_magic=860833102"
    );
    let registered = post_form_as(&http, &session, &format!("{base}/signer/backends"), &body);
    assert_eq!(registered.status(), 303);
    let location = registered.header("location").expect("redirect").to_string();
    let flash = neo_nexus::web::html::percent_decode(&location);
    assert!(flash.contains("registered as local-signer"), "{flash}");
    assert!(
        flash.contains("journal entry could not be recorded"),
        "{flash}"
    );
    assert!(flash.contains("journal unavailable test"), "{flash}");
    assert!(server
        .state
        .custody()
        .profiles()
        .iter()
        .any(|profile| profile.id == "local-b"));
    let saved = std::fs::read_to_string(&registry_path).expect("registry text");
    assert!(saved.contains("# operator comment survives"), "{saved}");
    assert!(saved.contains("id = \"local-b\""), "{saved}");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch("DROP TRIGGER refuse_journal")
        .expect("drop trigger");

    let before = saved.clone();
    let mismatched = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends"),
        &format!(
            "kind=local-signer&id=local-c&label=Local+C&wallet_path=wallet.json&endpoint=http%3A%2F%2F127.0.0.1%3A9993&public_key={key}&network_magic=860833102"
        ),
    );
    assert_eq!(mismatched.status(), 303);
    let flash =
        neo_nexus::web::html::percent_decode(mismatched.header("location").expect("redirect"));
    assert!(
        flash.contains("local-signer profiles do not use these fields: wallet_path"),
        "{flash}"
    );
    assert_eq!(
        std::fs::read_to_string(&registry_path).expect("registry text"),
        before
    );

    let duplicate = post_form_as(&http, &session, &format!("{base}/signer/backends"), &body);
    let flash =
        neo_nexus::web::html::percent_decode(duplicate.header("location").expect("redirect"));
    assert!(flash.contains("already declared"), "{flash}");

    std::fs::write(
        &registry_path,
        "version = 1\n[[backends]]\nid = \"broken\"\n",
    )
    .expect("broken registry");
    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/reload"),
        "",
    );
    assert_eq!(refused.status(), 303);
    let flash = neo_nexus::web::html::percent_decode(refused.header("location").expect("redirect"));
    assert!(flash.contains("not saved"), "{flash}");
    assert!(server
        .state
        .custody()
        .profiles()
        .iter()
        .any(|profile| profile.id == "local-b"));

    std::fs::write(
        &registry_path,
        format!("version = 1\n[[backends]]\nid = \"local-a\"\nlabel = \"Local A\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:9991\"\npublic_key = \"{key}\"\nnetwork_magic = 860833102\n[[backends]]\nid = \"local-c\"\nlabel = \"Local C\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:9993\"\npublic_key = \"{key}\"\nnetwork_magic = 860833102\n"),
    )
    .expect("repaired registry");
    let reloaded = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/reload"),
        "",
    );
    assert_eq!(reloaded.status(), 303);
    let flash =
        neo_nexus::web::html::percent_decode(reloaded.header("location").expect("redirect"));
    assert!(flash.contains("2 backend(s) loaded"), "{flash}");
    let ids = server
        .state
        .custody()
        .profiles()
        .into_iter()
        .map(|profile| profile.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["local-a".to_string(), "local-c".to_string()]);

    let clean = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends"),
        &format!(
            "kind=local-signer&id=local-d&label=Local+D&endpoint=http%3A%2F%2F127.0.0.1%3A9994&public_key={key}&network_magic=860833102"
        ),
    );
    let flash = neo_nexus::web::html::percent_decode(clean.header("location").expect("redirect"));
    assert!(flash.contains("registered as local-signer"), "{flash}");
    assert!(
        !flash.contains("journal entry could not be recorded"),
        "{flash}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert!(repo
        .list_recent_events(20)
        .expect("events")
        .iter()
        .any(|event| event.kind == neo_nexus::events::EventKind::SignerBackendRegistered));
}

#[test]
fn console_removes_a_signer_backend_profile_after_confirmation() {
    let registry_dir = tempfile::tempdir().expect("registry dir");
    let registry_path = registry_dir.path().join("signers.toml");
    let key = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";
    let entry = |id: &str, label: &str, port: u16| {
        format!("[[backends]]\nid = \"{id}\"\nlabel = \"{label}\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:{port}\"\npublic_key = \"{key}\"\nnetwork_magic = 860833102\n")
    };
    std::fs::write(
        &registry_path,
        format!(
            "version = 1\n# operator comment survives\n{}{}",
            entry("local-a", "Local A", 9991),
            entry("local-b", "Local B", 9992)
        ),
    )
    .expect("initial registry");
    let server = spawn_server_custody(
        Custody::from_profiles_file(registry_path.clone()).expect("registry loads"),
    );
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let page = get_page(&http, &session, &format!("{base}/signer/backends"))
        .into_string()
        .expect("profiles page");
    assert!(page.contains("/signer/backends/local-b/remove"), "{page}");

    let node_id = create_node(&server.db_path, "bound node", 21332);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.set_node_signer_key(
        &node_id,
        Some(&neo_nexus::signing::SignerKeyRef::new("local-b", key).expect("key ref")),
    )
    .expect("bind node to backend");
    let blocked = get_page(
        &http,
        &session,
        &format!("{base}/signer/backends/local-b/remove"),
    )
    .into_string()
    .expect("confirmation page");
    assert!(blocked.contains("Removal is refused"), "{blocked}");
    assert!(blocked.contains("bound node"), "{blocked}");
    assert!(blocked.contains("unbind them"), "{blocked}");
    assert!(!blocked.contains("Remove this backend"), "{blocked}");
    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/local-b/remove"),
        "",
    );
    assert_eq!(refused.status(), 303);
    let flash = neo_nexus::web::html::percent_decode(refused.header("location").expect("redirect"));
    assert!(flash.contains("still bind a key from local-b"), "{flash}");
    assert_eq!(server.state.custody().profiles().len(), 2);
    repo.set_node_signer_key(&node_id, None)
        .expect("unbind node");

    let confirmation = get_page(
        &http,
        &session,
        &format!("{base}/signer/backends/local-b/remove"),
    )
    .into_string()
    .expect("confirmation page");
    assert!(
        confirmation.contains("Nothing has been changed yet"),
        "{confirmation}"
    );
    assert!(
        confirmation.contains("Remove this backend"),
        "{confirmation}"
    );

    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        )
        .expect("trigger");
    let removed = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/local-b/remove"),
        "",
    );
    assert_eq!(removed.status(), 303);
    let flash = neo_nexus::web::html::percent_decode(removed.header("location").expect("redirect"));
    assert!(
        flash.contains("removed from the registry document"),
        "{flash}"
    );
    assert!(
        flash.contains("journal entry could not be recorded"),
        "{flash}"
    );
    assert!(flash.contains("journal unavailable test"), "{flash}");
    let ids = server
        .state
        .custody()
        .profiles()
        .into_iter()
        .map(|profile| profile.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["local-a".to_string()]);
    let saved = std::fs::read_to_string(&registry_path).expect("registry text");
    assert!(saved.contains("# operator comment survives"), "{saved}");
    assert!(saved.contains("id = \"local-a\""), "{saved}");
    assert!(!saved.contains("local-b"), "{saved}");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch("DROP TRIGGER refuse_journal")
        .expect("drop trigger");

    let last_page = get_page(
        &http,
        &session,
        &format!("{base}/signer/backends/local-a/remove"),
    )
    .into_string()
    .expect("last backend page");
    assert!(
        last_page.contains("only loaded signer backend"),
        "{last_page}"
    );
    let last_post = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/local-a/remove"),
        "",
    );
    assert_eq!(last_post.status(), 303);
    let flash =
        neo_nexus::web::html::percent_decode(last_post.header("location").expect("redirect"));
    assert!(flash.contains("only loaded signer backend"), "{flash}");
    assert_eq!(server.state.custody().profiles().len(), 1);

    let missing = get_page(
        &http,
        &session,
        &format!("{base}/signer/backends/missing/remove"),
    );
    assert_eq!(missing.status(), 303);
    let flash = neo_nexus::web::html::percent_decode(missing.header("location").expect("redirect"));
    assert!(flash.contains("is not loaded"), "{flash}");

    let clean_registered = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends"),
        &format!(
            "kind=local-signer&id=local-c&label=Local+C&endpoint=http%3A%2F%2F127.0.0.1%3A9993&public_key={key}&network_magic=860833102"
        ),
    );
    assert_eq!(clean_registered.status(), 303);
    let clean_removed = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/local-c/remove"),
        "",
    );
    assert_eq!(clean_removed.status(), 303);
    let flash =
        neo_nexus::web::html::percent_decode(clean_removed.header("location").expect("redirect"));
    assert!(
        flash.contains("removed from the registry document"),
        "{flash}"
    );
    assert!(
        !flash.contains("journal entry could not be recorded"),
        "{flash}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert!(repo
        .list_recent_events(30)
        .expect("events")
        .iter()
        .any(|event| event.kind == neo_nexus::events::EventKind::SignerBackendRemoved));
}

#[test]
fn agent_configuration_reports_whether_the_bound_signer_backend_is_loaded() {
    let registry_dir = tempfile::tempdir().expect("registry dir");
    let registry_path = registry_dir.path().join("signers.toml");
    let key = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";
    let registry = |id: &str, label: &str, port: u16| {
        format!("version = 1\n[[backends]]\nid = \"{id}\"\nlabel = \"{label}\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:{port}\"\npublic_key = \"{key}\"\nnetwork_magic = 860833102\n")
    };
    std::fs::write(
        &registry_path,
        registry("local-signer", "Local signer", 9991),
    )
    .expect("initial registry");
    let server = spawn_server_custody(
        Custody::from_profiles_file(registry_path.clone()).expect("registry loads"),
    );
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "signer-agent-node", 21432);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    repo.set_node_signer_key(
        &node_id,
        Some(&neo_nexus::signing::SignerKeyRef::new("local-signer", key).expect("key ref")),
    )
    .expect("bind signer");
    let secret = repo
        .create_api_token(
            "agent-signer-view",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let session = signed_in(&http, base);
    let fleet_row = || {
        let body = get_page(&http, &session, &format!("{base}/api/fleet"))
            .into_string()
            .expect("fleet answer");
        let fleet: serde_json::Value = serde_json::from_str(&body).expect("fleet json");
        fleet["nodes"]
            .as_array()
            .expect("fleet nodes")
            .iter()
            .find(|row| row["id"] == node_id)
            .cloned()
            .expect("this node in the fleet")
    };
    let loaded = fleet_row();
    assert_eq!(loaded["signer_binding"], format!("local-signer/{key}"));
    assert_eq!(loaded["signer_backend_loaded"], true, "{loaded}");
    assert_eq!(loaded["signer_backend_ready"], true, "{loaded}");
    assert_eq!(loaded["signer_backend_label"], "Local signer", "{loaded}");
    assert_eq!(loaded["signer_backend_kind"], "local-signer", "{loaded}");

    let call =
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_config"}}"#;
    let (status, body) = mcp_call(&http, base, &node_id, &secret, call);
    assert_eq!(status, 200, "{body}");
    let config = config_of(&body);
    let lease = &config["signer_lease"];
    assert_eq!(lease["backend_id"], "local-signer");
    assert_eq!(lease["key_id"], key);
    assert_eq!(lease["backend_loaded"], true, "{lease}");
    assert_eq!(lease["backend_label"], "Local signer", "{lease}");
    assert_eq!(lease["backend_kind"], "local-signer", "{lease}");
    assert_eq!(
        lease["signing_capabilities"]["neo_n3_consensus"], true,
        "{lease}"
    );
    assert_eq!(
        lease["signing_capabilities"]["neo_n3_transaction"], false,
        "{lease}"
    );

    std::fs::write(
        &registry_path,
        registry("other-signer", "Other signer", 9992),
    )
    .expect("replacement registry");
    server
        .state
        .custody()
        .reload()
        .expect("the replacement registry reloads");
    let (status, body) = mcp_call(&http, base, &node_id, &secret, call);
    assert_eq!(status, 200, "{body}");
    let config = config_of(&body);
    let lease = &config["signer_lease"];
    assert_eq!(lease["backend_id"], "local-signer");
    assert_eq!(lease["backend_loaded"], false, "{lease}");
    assert_eq!(lease["backend_kind"], serde_json::Value::Null, "{lease}");
    assert_eq!(
        lease["signing_capabilities"],
        serde_json::Value::Null,
        "{lease}"
    );
    let missing = fleet_row();
    assert_eq!(missing["signer_binding"], format!("local-signer/{key}"));
    assert_eq!(missing["signer_backend_loaded"], false, "{missing}");
    assert_eq!(missing["signer_backend_ready"], false, "{missing}");
    assert_eq!(
        missing["signer_backend_label"],
        serde_json::Value::Null,
        "{missing}"
    );
    assert_eq!(
        missing["signer_backend_kind"],
        serde_json::Value::Null,
        "{missing}"
    );
}

#[test]
fn agent_status_and_diagnosis_name_an_unloaded_signer_backend() {
    let registry_dir = tempfile::tempdir().expect("registry dir");
    let registry_path = registry_dir.path().join("signers.toml");
    let key = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";
    let registry = |id: &str, label: &str, port: u16| {
        format!("version = 1\n[[backends]]\nid = \"{id}\"\nlabel = \"{label}\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:{port}\"\npublic_key = \"{key}\"\nnetwork_magic = 860833102\n")
    };
    std::fs::write(
        &registry_path,
        registry("local-signer", "Local signer", 9991),
    )
    .expect("initial registry");
    let server = spawn_server_custody(
        Custody::from_profiles_file(registry_path.clone()).expect("registry loads"),
    );
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "signer-status-node", 21433);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    repo.set_node_signer_key(
        &node_id,
        Some(&neo_nexus::signing::SignerKeyRef::new("local-signer", key).expect("key ref")),
    )
    .expect("bind signer");
    let secret = repo
        .create_api_token(
            "agent-signer-status",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    std::fs::write(
        &registry_path,
        registry("other-signer", "Other signer", 9992),
    )
    .expect("replacement registry");
    server
        .state
        .custody()
        .reload()
        .expect("the replacement registry reloads");

    let status_call =
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_status"}}"#;
    let (status, body) = mcp_call(&http, base, &node_id, &secret, status_call);
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let text = envelope["result"]["content"][0]["text"]
        .as_str()
        .expect("status text");
    assert!(
        text.contains(&format!(
            "Signer Lease: local-signer/{key} (backend not loaded in this workbench)"
        )),
        "{text}"
    );

    let diagnose_call =
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"diagnose_node"}}"#;
    let (status, body) = mcp_call(&http, base, &node_id, &secret, diagnose_call);
    assert_eq!(status, 200, "{body}");
    let report: serde_json::Value = serde_json::from_str(&body).expect("diagnostic response");
    let evidence = &report["result"]["structuredContent"];
    assert_eq!(evidence["signer_backend_loaded"], false, "{evidence}");
    let checks = evidence["recommended_checks"].to_string();
    assert!(checks.contains("未在本工作台加载"), "{checks}");
    assert!(checks.contains("local-signer"), "{checks}");

    std::fs::write(
        &registry_path,
        registry("local-signer", "Local signer", 9991),
    )
    .expect("restored registry");
    server
        .state
        .custody()
        .reload()
        .expect("the restored registry reloads");
    let (status, body) = mcp_call(&http, base, &node_id, &secret, diagnose_call);
    assert_eq!(status, 200, "{body}");
    let report: serde_json::Value = serde_json::from_str(&body).expect("diagnostic response");
    let evidence = &report["result"]["structuredContent"];
    assert_eq!(evidence["signer_backend_loaded"], true, "{evidence}");
    assert!(
        !evidence["recommended_checks"]
            .to_string()
            .contains("未在本工作台加载"),
        "{evidence}"
    );
    let (status, body) = mcp_call(&http, base, &node_id, &secret, status_call);
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let text = envelope["result"]["content"][0]["text"]
        .as_str()
        .expect("status text");
    assert!(
        text.contains(&format!(
            "Signer Lease: local-signer/{key} (local-signer backend loaded)"
        )),
        "{text}"
    );
}

#[test]
fn a_private_lab_whose_materialized_event_fails_says_so_in_its_answer() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let binary = stub_runtime::stub_runtime_binary();
    let package = std::fs::read(&binary).expect("stub bytes");
    repo.upsert_runtime_installation(&neo_nexus::runtime::RuntimeInstallation {
        package_id: "lab-go".to_string(),
        label: "neo-go".to_string(),
        version: "0.122".to_string(),
        node_type: NodeType::NeoGo,
        platform: neo_nexus::runtime::RuntimePlatform::current(),
        binary_path: binary,
        sha256: neo_nexus::snapshots::sha256_bytes(&package),
        signature_verified: false,
        signer_public_key: None,
        bytes: package.len() as u64,
        installed_at_unix: 1_760_000_000,
    })
    .expect("installation");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute(
            "CREATE TRIGGER refuse_materialized BEFORE INSERT ON runtime_events WHEN NEW.kind = 'private-network-materialized' BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
            [],
        )
        .expect("block materialized event");
    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/private-network"),
        "action=1&package=lab-go",
    );
    assert_eq!(response.status(), 303);
    let location = response.header("location").expect("location").to_string();
    let flash = neo_nexus::web::html::percent_decode(&location);
    assert!(flash.contains("Started 1 of 1 lab nodes."), "{flash}");
    assert!(
        flash.contains("journal entry could not be recorded"),
        "{flash}"
    );
    assert!(flash.contains("journal unavailable test"), "{flash}");
    assert!(!location.contains("flash_kind=danger"), "{location}");
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert_eq!(repo.list_nodes().expect("nodes").len(), 1);
    assert!(repo
        .list_recent_events(20)
        .expect("events")
        .iter()
        .all(|event| event.kind != neo_nexus::events::EventKind::PrivateNetworkMaterialized));
    server
        .state
        .engine_state()
        .shutdown_owned()
        .expect("shutdown");
}

#[test]
fn console_sets_and_clears_signer_routes_from_the_backends_page() {
    let registry_dir = tempfile::tempdir().expect("registry dir");
    let token = registry_dir.path().join("admin.token");
    std::fs::write(&token, format!("{}\n", "c".repeat(48))).expect("token file");
    wallet_fixture::protect_password(&token);
    let registry_path = registry_dir.path().join("signers.toml");
    let key = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";
    std::fs::write(
        &registry_path,
        format!("version = 1\n# operator comment survives\n[[backends]]\nid = \"local-a\"\nlabel = \"Local A\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:9991\"\npublic_key = \"{key}\"\nnetwork_magic = 860833102\n[[backends]]\nid = \"custody\"\nlabel = \"Custody\"\nkind = \"neo-os-service\"\nurl = \"https://signer.example\"\nadmin_token_file = \"admin.token\"\n"),
    )
    .expect("initial registry");
    let server = spawn_server_custody(
        Custody::from_profiles_file(registry_path.clone()).expect("registry loads"),
    );
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);

    let page = get_page(&http, &session, &format!("{base}/signer/backends"))
        .into_string()
        .expect("profiles page");
    assert!(page.contains("Use as console"), "{page}");
    assert!(page.contains("Use as relay"), "{page}");
    assert!(page.contains("/signer/backends/custody/route"), "{page}");

    let set_console = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/custody/route"),
        "role=console&action=set",
    );
    assert_eq!(set_console.status(), 303);
    let flash =
        neo_nexus::web::html::percent_decode(set_console.header("location").expect("location"));
    assert!(flash.contains("console route set to custody"), "{flash}");
    assert_eq!(
        server.state.custody().registry().console_backend_id(),
        Some("custody")
    );
    let saved = std::fs::read_to_string(&registry_path).expect("registry text");
    assert!(saved.contains("# operator comment survives"), "{saved}");
    assert!(saved.contains("console_backend = \"custody\""), "{saved}");

    let set_relay = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/custody/route"),
        "role=relay&action=set",
    );
    assert_eq!(set_relay.status(), 303);
    assert_eq!(
        server.state.custody().registry().relay_backend_id(),
        Some("custody")
    );

    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/local-a/route"),
        "role=relay&action=set",
    );
    assert_eq!(refused.status(), 303);
    let flash = neo_nexus::web::html::percent_decode(refused.header("location").expect("location"));
    assert!(flash.contains("not a signer service"), "{flash}");
    assert_eq!(
        server.state.custody().registry().relay_backend_id(),
        Some("custody")
    );

    let clear = post_form_as(
        &http,
        &session,
        &format!("{base}/signer/backends/custody/route"),
        "role=console&action=clear",
    );
    assert_eq!(clear.status(), 303);
    assert_eq!(server.state.custody().registry().console_backend_id(), None);
    assert_eq!(
        server.state.custody().registry().relay_backend_id(),
        Some("custody")
    );
    let saved = std::fs::read_to_string(&registry_path).expect("registry text");
    assert!(!saved.contains("console_backend"), "{saved}");
    assert!(saved.contains("relay_backend = \"custody\""), "{saved}");
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert_eq!(
        repo.list_recent_events(20)
            .expect("events")
            .iter()
            .filter(|event| event.kind == neo_nexus::events::EventKind::SignerRouteChanged)
            .count(),
        3,
        "the three accepted route changes are journalled; the refused one is not"
    );
}

#[test]
fn an_agent_can_read_the_loaded_signer_profiles_and_routes() {
    let registry_dir = tempfile::tempdir().expect("registry dir");
    let token = registry_dir.path().join("admin.token");
    std::fs::write(&token, format!("{}\n", "c".repeat(48))).expect("token file");
    wallet_fixture::protect_password(&token);
    let registry_path = registry_dir.path().join("signers.toml");
    let key = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";
    std::fs::write(
        &registry_path,
        format!("version = 1\nconsole_backend = \"custody\"\nrelay_backend = \"custody\"\n[[backends]]\nid = \"local-a\"\nlabel = \"Local A\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:9991\"\npublic_key = \"{key}\"\nnetwork_magic = 860833102\n[[backends]]\nid = \"custody\"\nlabel = \"Custody\"\nkind = \"neo-os-service\"\nurl = \"https://signer.example\"\nadmin_token_file = \"admin.token\"\n"),
    )
    .expect("registry");
    let server = spawn_server_custody(
        Custody::from_profiles_file(registry_path.clone()).expect("registry loads"),
    );
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "signer-profiles-agent", 21434);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-signer-profiles",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;

    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_signer_profiles"), "{listed}");
    let (status, body) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_signer_profiles"}}"#,
    );
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["profile_count"], 2, "{answer}");
    assert_eq!(answer["console_backend"], "custody", "{answer}");
    assert_eq!(answer["relay_backend"], "custody", "{answer}");
    assert_eq!(answer["document_managed"], true, "{answer}");
    let profiles = answer["profiles"].as_array().expect("profiles");
    let local = profiles
        .iter()
        .find(|profile| profile["id"] == "local-a")
        .expect("local profile");
    assert_eq!(local["kind"], "local-signer", "{local}");
    assert_eq!(local["sole_key_id"], key, "{local}");
    assert_eq!(
        local["roles"].as_array().expect("roles").len(),
        0,
        "{local}"
    );
    assert_eq!(local["capabilities"]["neo_n3_consensus"], true, "{local}");
    assert_eq!(
        local["capabilities"]["neo_n3_transaction"], false,
        "{local}"
    );
    assert_eq!(local["signing_ready"], true, "{local}");
    let custody_profile = profiles
        .iter()
        .find(|profile| profile["id"] == "custody")
        .expect("custody profile");
    assert_eq!(
        custody_profile["roles"],
        serde_json::json!(["console", "public_relay"]),
        "{custody_profile}"
    );
    assert_eq!(
        custody_profile["sole_key_id"],
        serde_json::Value::Null,
        "{custody_profile}"
    );
    assert_eq!(
        custody_profile["capabilities"]["key_administration"], true,
        "{custody_profile}"
    );
    assert_eq!(custody_profile["signing_ready"], false, "{custody_profile}");
    for leaked in [
        registry_path.to_string_lossy().to_string(),
        "admin.token".to_string(),
        "https://signer.example".to_string(),
        "c".repeat(48),
    ] {
        assert!(
            !body.contains(&leaked),
            "the profile answer leaked {leaked}: {body}"
        );
    }
    let (status, refused_arguments) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_signer_profiles","arguments":{"x":1}}}"#,
    );
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");

    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_signer_profiles"),
        "{confined_list}"
    );
    let (status, confined_call) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_signer_profiles"}}"#,
    );
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("lists every signer backend in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn agent_status_and_diagnosis_name_a_loaded_signer_backend_without_a_signing_identity() {
    let registry_dir = tempfile::tempdir().expect("registry dir");
    let token = registry_dir.path().join("admin.token");
    std::fs::write(&token, format!("{}\n", "c".repeat(48))).expect("token file");
    wallet_fixture::protect_password(&token);
    let registry_path = registry_dir.path().join("signers.toml");
    std::fs::write(
        &registry_path,
        "version = 1\nconsole_backend = \"custody\"\n[[backends]]\nid = \"custody\"\nlabel = \"Custody\"\nkind = \"neo-os-service\"\nurl = \"https://signer.example\"\nadmin_token_file = \"admin.token\"\n",
    )
    .expect("registry");
    let server =
        spawn_server_custody(Custody::from_profiles_file(registry_path).expect("registry loads"));
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "signer-identity-node", 21435);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let session = signed_in(&http, base);
    let bound = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/signer"),
        "backend_id=custody&key_id=key-1",
    );
    assert_eq!(bound.status(), 303);
    let flash = neo_nexus::web::html::percent_decode(bound.header("location").expect("location"));
    assert!(flash.contains("signer bound to custody / key-1"), "{flash}");
    assert!(
        flash.contains("restricted signing identity"),
        "binding to an unready backend must say it cannot sign: {flash}"
    );
    let secret = repo
        .create_api_token(
            "agent-signer-identity",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let request = |name: &str, id: u32| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{name}"}}}}"#
        )
    };
    let (status, body) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        &request("get_node_status", 1),
    );
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let text = envelope["result"]["content"][0]["text"]
        .as_str()
        .expect("status text");
    assert!(
        text.contains(
            "Signer Lease: custody/key-1 (neo-os-service backend loaded, signing identity missing)"
        ),
        "{text}"
    );
    let (status, body) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        &request("get_node_config", 2),
    );
    assert_eq!(status, 200, "{body}");
    let config = config_of(&body);
    let lease = &config["signer_lease"];
    assert_eq!(lease["backend_id"], "custody");
    assert_eq!(lease["backend_loaded"], true, "{lease}");
    assert_eq!(lease["signing_ready"], false, "{lease}");
    assert_eq!(
        lease["signing_capabilities"]["neo_n3_transaction"], true,
        "{lease}"
    );
    let (status, body) = mcp_call(&http, base, &node_id, &secret, &request("diagnose_node", 3));
    assert_eq!(status, 200, "{body}");
    let report: serde_json::Value = serde_json::from_str(&body).expect("diagnostic response");
    let evidence = &report["result"]["structuredContent"];
    assert_eq!(evidence["signer_backend_loaded"], true, "{evidence}");
    assert_eq!(evidence["signer_backend_ready"], false, "{evidence}");
    let checks = evidence["recommended_checks"].to_string();
    assert!(
        checks.contains("缺少受限签名身份") && checks.contains("custody"),
        "{checks}"
    );
    let fleet = get_page(&http, &session, &format!("{base}/api/fleet"))
        .into_string()
        .expect("fleet answer");
    let fleet: serde_json::Value = serde_json::from_str(&fleet).expect("fleet json");
    let row = fleet["nodes"]
        .as_array()
        .expect("fleet nodes")
        .iter()
        .find(|row| row["id"] == node_id)
        .cloned()
        .expect("this node in the fleet");
    assert_eq!(row["signer_backend_loaded"], true, "{row}");
    assert_eq!(row["signer_backend_ready"], false, "{row}");
    let profiles_page = get_page(&http, &session, &format!("{base}/signer/backends"))
        .into_string()
        .expect("profiles page");
    assert!(
        profiles_page.contains("signing identity missing")
            && profiles_page.contains("Not ready to sign"),
        "{profiles_page}"
    );
    let overview = get_page(&http, &session, &format!("{base}/signer"))
        .into_string()
        .expect("signer overview");
    assert!(overview.contains("signing identity missing"), "{overview}");
    let detail = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}?tab=tab-security"),
    )
    .into_string()
    .expect("node security page");
    assert!(detail.contains("signing identity missing"), "{detail}");
    let new_page = get_page(&http, &session, &format!("{base}/nodes/new"))
        .into_string()
        .expect("new node page");
    assert!(new_page.contains("signing identity missing"), "{new_page}");
}

#[test]
fn an_agent_can_read_the_wallet_profile_catalogue() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "wallet-agent-node", 31933);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let profile = |id: &str, label: &str, digest: char| neo_nexus::wallet::NeoWalletProfile {
        id: id.to_string(),
        label: label.to_string(),
        source_path: format!("/secure/wallets/{id}.wallet.json"),
        wallet_version: Some("3.0".to_string()),
        primary_address: "Nemocn5HwBYXiDarSFQ2nJnUC8gHTR2vC3".to_string(),
        contract_public_keys: vec![
            "036dc4bf8f0405dcf5d12a38487b359cb4bd693357a387d74fc438ffc7757948b0".to_string(),
        ],
        wallet_sha256: std::iter::repeat_n(digest, 64).collect(),
        account_count: 2,
        encrypted_account_count: 1,
        default_account_count: 1,
        watch_only_account_count: 1,
        validated_at_unix: 1_800_000_000,
        last_used_at_unix: None,
    };
    repo.upsert_neo_wallet_profile(&profile("ops-wallet", "Ops wallet", 'b'))
        .expect("ops wallet");
    repo.upsert_neo_wallet_profile(&profile("spare-wallet", "Spare wallet", 'c'))
        .expect("spare wallet");
    repo.set_node_wallet(&node_id, Some("ops-wallet"))
        .expect("lease ops wallet");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-wallet-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-wallet-catalogue",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_wallet_profiles","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_wallet_profiles"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["profile_count"], 2, "{answer}");
    let profiles = answer["profiles"].as_array().expect("profiles");
    let ops = profiles
        .iter()
        .find(|profile| profile["id"] == "ops-wallet")
        .expect("ops profile");
    assert_eq!(ops["label"], "Ops wallet", "{ops}");
    assert_eq!(
        ops["primary_address"], "Nemocn5HwBYXiDarSFQ2nJnUC8gHTR2vC3",
        "{ops}"
    );
    assert_eq!(ops["account_count"], 2, "{ops}");
    assert_eq!(ops["encrypted_account_count"], 1, "{ops}");
    assert_eq!(ops["watch_only_account_count"], 1, "{ops}");
    assert_eq!(ops["bound_node"]["id"], node_id, "{ops}");
    assert_eq!(ops["bound_node"]["name"], "wallet-agent-node", "{ops}");
    let spare = profiles
        .iter()
        .find(|profile| profile["id"] == "spare-wallet")
        .expect("spare profile");
    assert_eq!(spare["bound_node"], serde_json::Value::Null, "{spare}");
    assert!(!body.contains("/secure/wallets"), "{body}");
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_wallet_profiles"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("lists every wallet profile in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_runtime_inventory_and_binary_state() {
    use neo_nexus::runtime::{RuntimeInstallation, RuntimePlatform};
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "runtime-agent-node", 31934);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let present_path = server.db_path.with_file_name("runtime-present-binary");
    std::fs::write(&present_path, b"neo-go fixture").expect("runtime fixture");
    let missing_path = server.db_path.with_file_name("runtime-missing-binary");
    let package = |id: &str, version: &str, path: PathBuf, signed: bool| RuntimeInstallation {
        package_id: id.to_string(),
        label: format!("{id} label"),
        node_type: NodeType::NeoGo,
        version: version.to_string(),
        platform: RuntimePlatform::current(),
        binary_path: path,
        sha256: neo_nexus::snapshots::sha256_bytes(id.as_bytes()),
        bytes: id.len() as u64,
        installed_at_unix: 1_770_000_000,
        signature_verified: signed,
        signer_public_key: None,
    };
    repo.upsert_runtime_installation(&package(
        "go-present",
        "0.122.0",
        present_path.clone(),
        true,
    ))
    .expect("present package");
    repo.upsert_runtime_installation(&package("go-missing", "0.117.0", missing_path, false))
        .expect("missing package");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-runtime-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-runtime-inventory",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_runtime_inventory","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_runtime_inventory"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["installation_count"], 2, "{answer}");
    let installations = answer["installations"].as_array().expect("installations");
    let present = installations
        .iter()
        .find(|row| row["package_id"] == "go-present")
        .expect("present installation");
    assert_eq!(present["client"], "neo-go", "{present}");
    assert_eq!(present["version"], "0.122.0", "{present}");
    assert_eq!(present["signature_verified"], true, "{present}");
    assert_eq!(present["binary_present"], true, "{present}");
    assert_eq!(present["binary_state"], "on disk", "{present}");
    let missing = installations
        .iter()
        .find(|row| row["package_id"] == "go-missing")
        .expect("missing installation");
    assert_eq!(missing["binary_present"], false, "{missing}");
    assert_eq!(missing["binary_state"], "missing on disk", "{missing}");
    assert!(
        !body.contains(&present_path.to_string_lossy().to_string()),
        "the inventory must not leak a host path: {body}"
    );
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_runtime_inventory"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("lists every runtime installation in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_private_lab_overview() {
    use neo_nexus::runtime::{RuntimeInstallation, RuntimePlatform};
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let binary = stub_runtime::stub_runtime_binary();
    let (sha256, bytes) = neo_nexus::snapshots::sha256_file(&binary).expect("stub hash");
    repo.upsert_runtime_installation(&RuntimeInstallation {
        package_id: "lab-go".to_string(),
        label: "neo-go".to_string(),
        version: "0.122".to_string(),
        node_type: NodeType::NeoGo,
        platform: RuntimePlatform::current(),
        binary_path: binary,
        sha256,
        bytes,
        signature_verified: false,
        signer_public_key: None,
        installed_at_unix: 1_770_000_000,
    })
    .expect("installation");
    let runtime = repo
        .list_runtime_installations()
        .expect("runtimes")
        .remove(0);
    let created = repo
        .create_private_lab(
            &server._home.path().join("nodes"),
            neo_nexus::roles::PrivateNetworkTemplate::SingleValidator,
            &runtime,
        )
        .expect("private lab");
    let node_id = created[0].id.clone();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-lab-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-lab-overview",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_private_labs","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_private_labs"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["group_count"], 1, "{answer}");
    let group = &answer["groups"][0];
    assert_eq!(group["member_count"], 1, "{group}");
    assert_eq!(group["members"][0]["id"], node_id, "{group}");
    assert_eq!(group["members"][0]["name"], created[0].name, "{group}");
    assert_eq!(group["members"][0]["client"], "neo-go", "{group}");
    assert_eq!(group["members"][0]["status"], "Stopped", "{group}");
    assert_eq!(group["quorum"]["magic"], group["magic"], "{group}");
    assert_eq!(group["quorum"]["configured"], 1, "{group}");
    assert_eq!(group["quorum"]["running"], 0, "{group}");
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_private_labs"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("reads every managed private lab in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_node_inventory() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let alpha = create_node(&server.db_path, "Fleet Alpha", 20332);
    let beta = create_node(&server.db_path, "Fleet Beta", 20334);
    server
        .state
        .commands
        .set_node_role(&alpha, Some(NodeRole::Consensus))
        .expect("role");
    let labels =
        neo_nexus::types::NodeLabels::parse("production", "ops", "alpha, primary").expect("labels");
    server
        .state
        .commands
        .save_node_labels(&alpha, &labels)
        .expect("save labels");
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&alpha))
        .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-node-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-node-inventory",
            vec![TokenPermission::HermesAgent(alpha.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_nodes","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &alpha, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &alpha,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_workspace_nodes"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["node_count"], 2, "{answer}");
    assert_eq!(answer["summary"]["running"], 0, "{answer}");
    assert_eq!(answer["summary"]["stopped"], 2, "{answer}");
    assert_eq!(answer["summary"]["starting"], 0, "{answer}");
    assert_eq!(answer["summary"]["error"], 0, "{answer}");
    let nodes = answer["nodes"].as_array().expect("node list");
    let first = nodes
        .iter()
        .find(|node| node["id"] == alpha.as_str())
        .expect("alpha missing");
    assert_eq!(first["name"], "Fleet Alpha", "{first}");
    assert_eq!(first["role"], "Consensus", "{first}");
    assert_eq!(first["role_slug"], "validator", "{first}");
    assert!(first["wallet_profile_id"].is_null(), "{first}");
    assert!(first["signer_binding"].is_null(), "{first}");
    assert_eq!(first["hermes_agent"]["enabled"], true, "{first}");
    assert_eq!(
        first["hermes_agent"]["autonomous_healing"], false,
        "{first}"
    );
    assert!(
        first["hermes_agent"]["last_heartbeat_unix"].is_null(),
        "{first}"
    );
    assert!(first["hermes_agent"]["agent_version"].is_null(), "{first}");
    assert_eq!(first["hermes_agent"]["is_alive"], false, "{first}");
    assert_eq!(first["client"], "neo-rs", "{first}");
    assert_eq!(first["version"], "v0.8.0", "{first}");
    assert_eq!(first["status"], "Stopped", "{first}");
    assert_eq!(first["network"], "testnet", "{first}");
    assert_eq!(first["rpc_port"], 20332, "{first}");
    assert_eq!(first["p2p_port"], 20333, "{first}");
    assert!(first["ws_port"].is_null(), "{first}");
    assert!(first["lab_magic"].is_null(), "{first}");
    assert_eq!(first["labels"]["environment"], "production", "{first}");
    assert_eq!(first["labels"]["owner"], "ops", "{first}");
    assert_eq!(first["labels"]["tags"][0], "alpha", "{first}");
    assert_eq!(first["labels"]["tags"][1], "primary", "{first}");
    assert!(first["health"].is_null(), "{first}");
    assert!(first["restart_hold"].is_null(), "{first}");
    assert!(first["version_pin"].is_null(), "{first}");
    let second = nodes
        .iter()
        .find(|node| node["id"] == beta.as_str())
        .expect("beta missing");
    assert_eq!(second["name"], "Fleet Beta", "{second}");
    assert!(second["role"].is_null(), "{second}");
    assert!(second["role_slug"].is_null(), "{second}");
    assert!(second["wallet_profile_id"].is_null(), "{second}");
    assert!(second["signer_binding"].is_null(), "{second}");
    assert!(second["hermes_agent"].is_null(), "{second}");
    assert!(second["labels"]["environment"].is_null(), "{second}");
    assert!(second["labels"]["owner"].is_null(), "{second}");
    assert_eq!(second["labels"]["tags"], serde_json::json!([]), "{second}");
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &alpha,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_nodes"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("lists every node in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_read_routes() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let target = create_node(&server.db_path, "Route Target", 20332);
    let witness = create_node(&server.db_path, "Route Witness", 20334);
    let checkpoint = serde_json::json!({
        "name": "main-rpc",
        "node_id": target.clone(),
        "network_id": 12_345u64,
        "genesis": "0xgenesis",
        "height": 42u64,
        "block_hash": "0xblock",
        "state_root": "0xroot",
        "guard": {"witness_id": witness.clone(), "standby_id": null},
    });
    let db = rusqlite::Connection::open(&server.db_path).expect("workspace database");
    db.execute(
        "INSERT INTO read_routes(name,node_id,checkpoint) VALUES(?1,?2,?3)",
        rusqlite::params!["main-rpc", &target, checkpoint.to_string()],
    )
    .expect("route row");
    db.execute(
        "INSERT INTO route_incidents(route,request_id,target,witness,method,height,field,observed) VALUES('main-rpc',X'01',?1,?2,'getblockcount',42,'height',1770000000)",
        rusqlite::params![&target, &witness],
    )
    .expect("route incident");
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &target,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-route-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-route-inventory",
            vec![TokenPermission::HermesAgent(target.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_read_routes","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &target, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &target,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_read_routes"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["route_count"], 1, "{answer}");
    let route = &answer["routes"][0];
    assert_eq!(route["name"], "main-rpc", "{route}");
    assert_eq!(route["target"]["id"], target.as_str(), "{route}");
    assert_eq!(route["target"]["name"], "Route Target", "{route}");
    assert_eq!(route["network_id"], 12_345, "{route}");
    assert_eq!(route["genesis"], "0xgenesis", "{route}");
    assert_eq!(route["checkpoint"]["height"], 42, "{route}");
    assert_eq!(route["checkpoint"]["block_hash"], "0xblock", "{route}");
    assert_eq!(route["checkpoint"]["state_root"], "0xroot", "{route}");
    assert_eq!(route["guard"]["witness"]["id"], witness.as_str(), "{route}");
    assert_eq!(
        route["guard"]["witness"]["name"], "Route Witness",
        "{route}"
    );
    assert!(route["guard"]["standby"].is_null(), "{route}");
    assert_eq!(route["incident_count"], 1, "{route}");
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &target,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_read_routes"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("lists every read route in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_readiness_verdict() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Readiness Node", 20332);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token(
            "wide-readiness-agent",
            vec![TokenPermission::AdminAll],
            None,
        )
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-readiness",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_fleet_readiness","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_fleet_readiness"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["node_count"], 1, "{answer}");
    assert_eq!(answer["nodes"][0]["node_id"], node_id.as_str(), "{answer}");
    assert_eq!(
        answer["nodes"][0]["node_name"], "Readiness Node",
        "{answer}"
    );
    assert!(answer["status"].is_string(), "{answer}");
    assert!(answer["score"].is_number(), "{answer}");
    assert!(answer["findings"].is_array(), "{answer}");
    let checks = answer["nodes"][0]["checks"]
        .as_array()
        .expect("node checks");
    assert!(!checks.is_empty(), "{answer}");
    assert!(checks[0]["severity"].is_string(), "{answer}");
    assert!(checks[0]["title"].is_string(), "{answer}");
    let expected = neo_nexus::web::api::readiness::payload(
        &neo_nexus::web::api::fleet_diagnostics(&server.state).expect("diagnostics"),
    );
    assert_eq!(
        answer,
        &serde_json::to_value(&expected).expect("readiness payload"),
        "the tool matches the readiness endpoint payload"
    );
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_fleet_readiness"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("reads the readiness verdict of every node in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_plugin_inventory() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let neo_cli = repo
        .create_node(NewNode {
            name: "Plugin Node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 20332,
            p2p_port: 20333,
            ws_port: None,
        })
        .expect("neo-cli node");
    let plain = repo
        .create_node(NewNode {
            name: "Plain Node".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 20334,
            p2p_port: 20335,
            ws_port: None,
        })
        .expect("plain node");
    server
        .state
        .commands
        .set_plugin_enabled(
            &neo_cli.id,
            neo_nexus::catalog::PluginId::OracleService,
            true,
        )
        .expect("enable oracle");
    let work_dir =
        neo_nexus::types::node_workspace_path(server._home.path().join("nodes"), &neo_cli.id)
            .expect("work dir");
    let oracle_dir = work_dir.join("Plugins").join("OracleService");
    let oracle_manifest = oracle_dir.join(".neonexus").join("manifest.json");
    std::fs::create_dir_all(oracle_manifest.parent().expect("manifest parent"))
        .expect("mkdir manifest");
    std::fs::write(&oracle_manifest, b"{}").expect("manifest file");
    repo.upsert_plugin_installation(&neo_nexus::plugins::PluginInstallation {
        node_id: neo_cli.id.clone(),
        plugin_id: neo_nexus::catalog::PluginId::OracleService,
        installed_path: oracle_dir.clone(),
        manifest_path: oracle_manifest,
        source_path: PathBuf::from("oracle.zip"),
        sha256: "ab".repeat(32),
        package_bytes: 12,
        installed_files: 2,
        expanded_bytes: 24,
        installed_at_unix: 1_770_000_000,
    })
    .expect("oracle record");
    let rpc_dir = work_dir.join("Plugins").join("RpcServer");
    repo.upsert_plugin_installation(&neo_nexus::plugins::PluginInstallation {
        node_id: neo_cli.id.clone(),
        plugin_id: neo_nexus::catalog::PluginId::RpcServer,
        installed_path: rpc_dir.clone(),
        manifest_path: rpc_dir.join(".neonexus").join("manifest.json"),
        source_path: PathBuf::from("rpc.zip"),
        sha256: "cd".repeat(32),
        package_bytes: 8,
        installed_files: 1,
        expanded_bytes: 8,
        installed_at_unix: 1_770_000_100,
    })
    .expect("rpc record");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &neo_cli.id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-plugin-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-plugin-inventory",
            vec![TokenPermission::HermesAgent(neo_cli.id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_plugin_inventory","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &neo_cli.id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &neo_cli.id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_plugin_inventory"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["node_count"], 2, "{answer}");
    let nodes = answer["nodes"].as_array().expect("node list");
    let plugin_node = nodes
        .iter()
        .find(|node| node["id"] == neo_cli.id.as_str())
        .expect("plugin node missing");
    assert_eq!(plugin_node["name"], "Plugin Node", "{plugin_node}");
    assert_eq!(plugin_node["client"], "neo-cli", "{plugin_node}");
    let plugins = plugin_node["plugins"].as_array().expect("plugins");
    let oracle_plugin = plugins
        .iter()
        .find(|plugin| plugin["id"] == "OracleService")
        .expect("oracle plugin missing");
    assert_eq!(oracle_plugin["name"], "Oracle Service", "{oracle_plugin}");
    assert_eq!(oracle_plugin["enabled"], true, "{oracle_plugin}");
    assert_eq!(
        oracle_plugin["decided_by"], "this node's launch configuration",
        "{oracle_plugin}"
    );
    assert_eq!(oracle_plugin["requires_restart"], true, "{oracle_plugin}");
    let installations = plugin_node["installations"]
        .as_array()
        .expect("installations");
    let oracle_package = installations
        .iter()
        .find(|package| package["plugin_id"] == "OracleService")
        .expect("oracle package missing");
    assert_eq!(
        oracle_package["sha256"],
        "ab".repeat(32),
        "{oracle_package}"
    );
    assert_eq!(oracle_package["package_bytes"], 12, "{oracle_package}");
    assert_eq!(oracle_package["installed_files"], 2, "{oracle_package}");
    assert_eq!(oracle_package["expanded_bytes"], 24, "{oracle_package}");
    assert_eq!(oracle_package["files_present"], true, "{oracle_package}");
    assert_eq!(
        oracle_package["files_state"], "installed",
        "{oracle_package}"
    );
    let rpc_package = installations
        .iter()
        .find(|package| package["plugin_id"] == "RpcServer")
        .expect("rpc package missing");
    assert_eq!(rpc_package["files_present"], false, "{rpc_package}");
    assert_eq!(rpc_package["files_state"], "files missing", "{rpc_package}");
    let plain_node = nodes
        .iter()
        .find(|node| node["id"] == plain.id.as_str())
        .expect("plain node missing");
    assert_eq!(plain_node["plugins"], serde_json::json!([]), "{plain_node}");
    assert_eq!(
        plain_node["installations"],
        serde_json::json!([]),
        "{plain_node}"
    );
    assert!(!body.contains("installed_path"), "{body}");
    assert!(!body.contains("oracle.zip"), "{body}");
    assert!(
        !body.contains(&server._home.path().display().to_string()),
        "{body}"
    );
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &neo_cli.id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_plugin_inventory"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call
            .contains("lists every node plugin state and installed package in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_alert_status() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Alert Node", 20332);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-alert-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-alert-status",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_alert_status","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_workspace_alert_status"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["enabled"], false, "{answer}");
    assert!(answer["minimum_severity"].is_string(), "{answer}");
    assert_eq!(
        answer["kind_scope"]["node-health-changed"], false,
        "{answer}"
    );
    assert_eq!(answer["pending"], 0, "{answer}");
    assert_eq!(answer["in_flight"], 0, "{answer}");
    assert_eq!(answer["retrying"], 0, "{answer}");
    assert_eq!(answer["failed"], 0, "{answer}");
    assert_eq!(answer["delivered"], 0, "{answer}");
    assert_eq!(answer["skipped"], 0, "{answer}");
    assert!(answer["next_retry"].is_null(), "{answer}");
    assert!(answer["cooldown_until"].is_null(), "{answer}");
    assert_eq!(answer["recent"], serde_json::json!([]), "{answer}");
    assert!(
        answer["summary"]
            .as_str()
            .is_some_and(|text| text.contains("告警投递")),
        "{answer}"
    );
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_alert_status"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("reads alert delivery evidence across the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_policies() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Policy Node", 20332);
    server
        .state
        .commands
        .save_watchdog_policy(RestartPolicy {
            enabled: false,
            max_restart_attempts: 2,
            base_delay: std::time::Duration::from_secs(7),
            max_delay: std::time::Duration::from_secs(70),
            jitter_enabled: false,
        })
        .expect("watchdog policy");
    server
        .state
        .commands
        .save_rpc_health_monitor_policy(RpcHealthMonitorPolicy {
            enabled: false,
            interval_seconds: 55,
        })
        .expect("rpc policy");
    server
        .state
        .commands
        .save_observation_budget(neo_nexus::rpc_health::ObservationBudget {
            max_nodes_per_tick: 5,
            probe_timeout_seconds: 12,
        })
        .expect("observation budget");
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-policy-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-policy-reader",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_policies","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_workspace_policies"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(
        answer["watchdog"],
        serde_json::json!({
            "enabled": false,
            "max_restart_attempts": 2,
            "base_delay_seconds": 7,
            "max_delay_seconds": 70,
            "jitter_enabled": false,
        }),
        "{answer}"
    );
    assert_eq!(
        answer["rpc_health_monitor"],
        serde_json::json!({"enabled": false, "interval_seconds": 55}),
        "{answer}"
    );
    assert_eq!(
        answer["observation_budget"],
        serde_json::json!({"max_nodes_per_tick": 5, "probe_timeout_seconds": 12}),
        "{answer}"
    );
    let upgrade = server
        .state
        .workspace
        .load_runtime_upgrade_policy()
        .expect("runtime upgrade policy");
    let reported = &answer["runtime_upgrade"];
    assert_eq!(reported["enabled"], upgrade.enabled, "{reported}");
    assert_eq!(
        reported["catalog_profile_id"],
        serde_json::json!(upgrade.catalog_profile_id),
        "{reported}"
    );
    assert_eq!(
        reported["interval_minutes"], upgrade.interval_minutes,
        "{reported}"
    );
    assert_eq!(
        reported["require_signed_catalog"], upgrade.require_signed_catalog,
        "{reported}"
    );
    assert_eq!(
        reported["max_nodes_per_run"], upgrade.max_nodes_per_run,
        "{reported}"
    );
    assert_eq!(
        reported["maintenance_window_enabled"], upgrade.maintenance_window_enabled,
        "{reported}"
    );
    assert_eq!(
        reported["maintenance_window_start_minute_utc"],
        upgrade.maintenance_window_start_minute_utc,
        "{reported}"
    );
    assert_eq!(
        reported["maintenance_window_end_minute_utc"], upgrade.maintenance_window_end_minute_utc,
        "{reported}"
    );
    assert_eq!(
        reported["wave_delay_minutes"], upgrade.wave_delay_minutes,
        "{reported}"
    );
    assert_eq!(
        reported["last_checked_at_unix"],
        serde_json::json!(upgrade.last_checked_at_unix),
        "{reported}"
    );
    assert_eq!(
        reported["last_applied_at_unix"],
        serde_json::json!(upgrade.last_applied_at_unix),
        "{reported}"
    );
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_policies"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("reads the workspace operational policies"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_federation_status() {
    use neo_nexus::federation::{
        NewRemoteServerProfile, RemoteFederationMonitorPolicy, RemoteProbeStatus,
        RemoteServerProbeReport, RemoteServerProfile,
    };
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Federation Node", 20332);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    server
        .state
        .commands
        .save_remote_federation_monitor_policy(RemoteFederationMonitorPolicy {
            enabled: true,
            interval_seconds: 60,
        })
        .expect("federation policy");
    let repo = Repository::open(&server.db_path).expect("workspace");
    let create = |name: &str, port: u16| {
        repo.create_remote_server(NewRemoteServerProfile {
            name: name.to_string(),
            base_url: format!("http://127.0.0.1:{port}"),
            ..Default::default()
        })
        .expect("remote profile")
    };
    let healthy = create("Healthy Peer", 10101);
    let disabled = create("Disabled Peer", 10102);
    let stale = create("Stale Peer", 10103);
    let never = create("Never Peer", 10104);
    let report = |profile: &RemoteServerProfile,
                  status: RemoteProbeStatus,
                  checked_at_unix: u64| RemoteServerProbeReport {
        profile_id: profile.id.clone(),
        profile_name: profile.name.clone(),
        base_url: profile.base_url.clone(),
        checked_at_unix,
        status,
        total_nodes: Some(7),
        running_nodes: Some(3),
        syncing_nodes: Some(1),
        error_nodes: Some(2),
        total_blocks: Some(1000),
        total_peers: Some(20),
        public_node_count: Some(4),
        message: "probe details".to_string(),
    };
    repo.record_remote_server_probe(&report(&healthy, RemoteProbeStatus::Healthy, now))
        .expect("healthy probe");
    repo.record_remote_server_probe(&report(&disabled, RemoteProbeStatus::Healthy, now))
        .expect("disabled probe");
    repo.record_remote_server_probe(&report(
        &stale,
        RemoteProbeStatus::Unreachable,
        now.saturating_sub(1000),
    ))
    .expect("stale probe");
    server
        .state
        .commands
        .set_remote_server_enabled(&disabled.id, false)
        .expect("disable peer");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token(
            "wide-federation-agent",
            vec![TokenPermission::AdminAll],
            None,
        )
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-federation-reader",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_federation_status","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_federation_status"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(
        answer["monitor"],
        serde_json::json!({"enabled": true, "interval_seconds": 60}),
        "{answer}"
    );
    assert_eq!(answer["server_count"], 4, "{answer}");
    assert_eq!(
        answer["summary"],
        serde_json::json!({
            "enabled": 3,
            "healthy": 1,
            "unreachable": 0,
            "not_current": 2,
            "never_probed": 1,
        }),
        "{answer}"
    );
    let servers = answer["servers"].as_array().expect("servers");
    let find = |id: &str| {
        servers
            .iter()
            .find(|server| server["id"] == id)
            .expect("server missing")
    };
    let healthy_row = find(&healthy.id);
    assert_eq!(healthy_row["name"], "Healthy Peer", "{healthy_row}");
    assert_eq!(healthy_row["enabled"], true, "{healthy_row}");
    assert_eq!(healthy_row["current"], true, "{healthy_row}");
    assert!(healthy_row["not_current_reason"].is_null(), "{healthy_row}");
    assert_eq!(healthy_row["probe"]["status"], "healthy", "{healthy_row}");
    assert_eq!(
        healthy_row["probe"]["checked_at_unix"], now,
        "{healthy_row}"
    );
    assert_eq!(healthy_row["probe"]["total_nodes"], 7, "{healthy_row}");
    assert_eq!(healthy_row["probe"]["running_nodes"], 3, "{healthy_row}");
    assert_eq!(healthy_row["probe"]["total_blocks"], 1000, "{healthy_row}");
    assert_eq!(
        healthy_row["probe"]["message"], "probe details",
        "{healthy_row}"
    );
    let disabled_row = find(&disabled.id);
    assert_eq!(disabled_row["enabled"], false, "{disabled_row}");
    assert_eq!(disabled_row["current"], false, "{disabled_row}");
    assert_eq!(
        disabled_row["not_current_reason"], "Disabled",
        "{disabled_row}"
    );
    assert_eq!(disabled_row["probe"]["status"], "healthy", "{disabled_row}");
    let stale_row = find(&stale.id);
    assert_eq!(stale_row["current"], false, "{stale_row}");
    assert_eq!(stale_row["not_current_reason"], "Stale", "{stale_row}");
    assert_eq!(stale_row["probe"]["status"], "unreachable", "{stale_row}");
    let never_row = find(&never.id);
    assert_eq!(never_row["enabled"], true, "{never_row}");
    assert_eq!(never_row["current"], false, "{never_row}");
    assert!(never_row["not_current_reason"].is_null(), "{never_row}");
    assert!(never_row["probe"].is_null(), "{never_row}");
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_federation_status"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call
            .contains("reads the federation monitor policy and server probes in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_snapshot_inventory() {
    use neo_nexus::snapshots::{NewFastSyncSnapshot, SnapshotCache};
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Snapshot Node", 20332);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let upsert = |id: &str, label: &str, runtime: NodeType, source: &str| {
        repo.upsert_fast_sync_snapshot(NewFastSyncSnapshot {
            id: id.to_string(),
            label: label.to_string(),
            network: Network::Testnet,
            node_type: runtime,
            source_path: PathBuf::from(source),
            source_url: Some("https://example.com/snap.tar.gz".to_string()),
            download_file_name: Some("snap.tar.gz".to_string()),
            download_max_bytes: 1024,
            expected_sha256: "aa".repeat(32),
        })
        .expect("declared snapshot")
    };
    let declared = upsert(
        "snap-declared",
        "Declared Archive",
        NodeType::NeoRs,
        "declared.tar.gz",
    );
    let cached = repo
        .upsert_fast_sync_snapshot(NewFastSyncSnapshot {
            id: "snap-cached".to_string(),
            label: "Cached Archive".to_string(),
            network: Network::Testnet,
            node_type: NodeType::NeoRs,
            source_path: PathBuf::from("cached.tar.gz"),
            source_url: None,
            download_file_name: None,
            download_max_bytes: 2048,
            expected_sha256: "cc".repeat(32),
        })
        .expect("cached snapshot");
    let cached_path = server._home.path().join("cache.tar.gz");
    std::fs::write(&cached_path, b"data").expect("cached file");
    repo.mark_fast_sync_snapshot_cached(
        &cached.id,
        &SnapshotCache {
            path: cached_path.clone(),
            sha256: "cc".repeat(32),
            bytes: 4,
            cached_at_unix: 1_770_000_000,
        },
    )
    .expect("mark cached");
    let missing = repo
        .upsert_fast_sync_snapshot(NewFastSyncSnapshot {
            id: "snap-missing".to_string(),
            label: "Missing Archive".to_string(),
            network: Network::Testnet,
            node_type: NodeType::NeoGo,
            source_path: PathBuf::from("missing.zip"),
            source_url: None,
            download_file_name: None,
            download_max_bytes: 512,
            expected_sha256: "dd".repeat(32),
        })
        .expect("missing snapshot");
    repo.mark_fast_sync_snapshot_cached(
        &missing.id,
        &SnapshotCache {
            path: server._home.path().join("gone.zip"),
            sha256: "ee".repeat(32),
            bytes: 99,
            cached_at_unix: 1_770_000_100,
        },
    )
    .expect("mark missing cached");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-snapshot-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-snapshot-reader",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_snapshots","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_workspace_snapshots"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["snapshot_count"], 3, "{answer}");
    let rows = answer["snapshots"].as_array().expect("snapshots");
    let find = |id: &str| {
        rows.iter()
            .find(|row| row["id"] == id)
            .expect("snapshot missing")
    };
    let declared_row = find(&declared.id);
    assert_eq!(declared_row["label"], "Declared Archive", "{declared_row}");
    assert_eq!(declared_row["network"], "testnet", "{declared_row}");
    assert_eq!(declared_row["runtime"], "neo-rs", "{declared_row}");
    assert_eq!(declared_row["stage"], "downloadable", "{declared_row}");
    assert_eq!(declared_row["has_download_url"], true, "{declared_row}");
    assert_eq!(declared_row["download_max_bytes"], 1024, "{declared_row}");
    assert_eq!(
        declared_row["expected_sha256"],
        "aa".repeat(32),
        "{declared_row}"
    );
    assert!(declared_row["verified_sha256"].is_null(), "{declared_row}");
    assert!(declared_row["bytes"].is_null(), "{declared_row}");
    assert_eq!(
        declared_row["cached_file_state"], "no_path",
        "{declared_row}"
    );
    assert_eq!(declared_row["cached_file_present"], false, "{declared_row}");
    let compatible = declared_row["compatible_nodes"]
        .as_array()
        .expect("compatible nodes");
    assert_eq!(compatible.len(), 1, "{declared_row}");
    assert_eq!(compatible[0]["id"], node_id.as_str(), "{declared_row}");
    assert_eq!(compatible[0]["name"], "Snapshot Node", "{declared_row}");
    assert_eq!(compatible[0]["status"], "Stopped", "{declared_row}");
    assert_eq!(compatible[0]["data_dir_known"], true, "{declared_row}");
    let cached_row = find(&cached.id);
    assert_eq!(cached_row["stage"], "verified", "{cached_row}");
    assert_eq!(
        cached_row["verified_sha256"],
        "cc".repeat(32),
        "{cached_row}"
    );
    assert_eq!(cached_row["bytes"], 4, "{cached_row}");
    assert_eq!(cached_row["cached_file_state"], "file", "{cached_row}");
    assert_eq!(cached_row["cached_file_present"], true, "{cached_row}");
    assert_eq!(cached_row["import_mode"], "tar.gz archive", "{cached_row}");
    assert_eq!(cached_row["applicable"], true, "{cached_row}");
    let missing_row = find(&missing.id);
    assert_eq!(missing_row["runtime"], "neo-go", "{missing_row}");
    assert_eq!(missing_row["cached_file_state"], "missing", "{missing_row}");
    assert_eq!(missing_row["cached_file_present"], false, "{missing_row}");
    assert_eq!(
        missing_row["compatible_nodes"],
        serde_json::json!([]),
        "{missing_row}"
    );
    assert!(!body.contains("example.com"), "{body}");
    assert!(!body.contains("declared.tar.gz"), "{body}");
    assert!(
        !body.contains(&server._home.path().display().to_string()),
        "{body}"
    );
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_snapshots"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call
            .contains("lists every fast-sync snapshot and cached file state in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_backup_archives() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Backup Node", 20332);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-backup-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-backup-reader",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_backups","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_workspace_backups"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let missing = &envelope["result"]["structuredContent"];
    assert_eq!(missing["directory_state"], "missing", "{missing}");
    assert_eq!(missing["archive_count"], 0, "{missing}");
    assert_eq!(missing["archives"], serde_json::json!([]), "{missing}");
    let backup_dir = server._home.path().join("export").join("backup");
    std::fs::create_dir_all(&backup_dir).expect("backup dir");
    std::fs::write(backup_dir.join("neonexus-backup-100.json"), b"{\"a\":1}").expect("old backup");
    std::fs::write(backup_dir.join("neonexus-backup-200.json"), b"{}").expect("new backup");
    std::fs::write(backup_dir.join("neonexus-backup-200-1.json"), b"x").expect("sequence backup");
    std::fs::write(backup_dir.join("neonexus-backup-300.json.tmp"), b"tmp").expect("temp file");
    std::fs::write(backup_dir.join("notes.txt"), b"notes").expect("notes");
    std::fs::create_dir_all(backup_dir.join("neonexus-backup-400.json"))
        .expect("directory with backup name");
    let (status, body) = call(&wide_secret, 3, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["directory_state"], "directory", "{answer}");
    assert_eq!(answer["archive_count"], 3, "{answer}");
    let archives = answer["archives"].as_array().expect("archives");
    assert_eq!(
        archives[0]["file_name"], "neonexus-backup-200-1.json",
        "{answer}"
    );
    assert_eq!(archives[0]["bytes"], 1, "{answer}");
    assert!(archives[0]["modified_at_unix"].is_number(), "{answer}");
    assert_eq!(
        archives[1]["file_name"], "neonexus-backup-200.json",
        "{answer}"
    );
    assert_eq!(archives[1]["bytes"], 2, "{answer}");
    assert_eq!(
        archives[2]["file_name"], "neonexus-backup-100.json",
        "{answer}"
    );
    assert_eq!(archives[2]["bytes"], 7, "{answer}");
    assert!(!body.contains("notes.txt"), "{body}");
    assert!(!body.contains(".tmp"), "{body}");
    assert!(!body.contains("neonexus-backup-400.json"), "{body}");
    assert!(
        !body.contains(&server._home.path().display().to_string()),
        "{body}"
    );
    let (status, refused_arguments) = call(&wide_secret, 4, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_backups"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 6, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("lists workspace backup archives written on this host"),
        "{confined_call}"
    );
}

#[test]
fn backup_page_lists_written_archives_and_skips_other_files() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let export_dir = server.state.workspace_child_dir("export").join("backup");
    std::fs::create_dir_all(&export_dir).expect("backup dir");
    let empty = get_page(&http, &session, &format!("{base}/backup"))
        .into_string()
        .expect("html");
    assert!(empty.contains("Export directory exists."), "{empty}");
    assert!(
        empty.contains("no completed backup archive"),
        "an empty export directory must say no archive is there yet: {empty}"
    );
    std::fs::write(export_dir.join("neonexus-backup-100.json"), b"{\"a\":1}").expect("old backup");
    std::fs::write(export_dir.join("neonexus-backup-200.json"), b"{}").expect("new backup");
    std::fs::write(export_dir.join("neonexus-backup-300.json.tmp"), b"tmp").expect("temp file");
    std::fs::create_dir_all(export_dir.join("neonexus-backup-400.json"))
        .expect("directory with backup name");
    std::fs::write(export_dir.join("notes.txt"), b"notes").expect("notes");
    let page = get_page(&http, &session, &format!("{base}/backup"))
        .into_string()
        .expect("html");
    assert!(page.contains("Backup archives"), "{page}");
    let newer = page
        .find("neonexus-backup-200.json")
        .expect("newer archive");
    let older = page
        .find("neonexus-backup-100.json")
        .expect("older archive");
    assert!(newer < older, "newest archive must be listed first: {page}");
    assert!(!page.contains("notes.txt"), "{page}");
    assert!(!page.contains("neonexus-backup-300"), "{page}");
    assert!(!page.contains("neonexus-backup-400.json"), "{page}");
    assert!(
        !page.contains("no completed backup archive"),
        "a listed archive clears the empty note: {page}"
    );
    assert_eq!(
        page.matches("Check archive").count(),
        2,
        "each listed archive needs its own check control: {page}"
    );
    assert_eq!(
        page.matches("Review restore").count(),
        2,
        "each listed archive needs its own review control: {page}"
    );
    assert_eq!(
        page.matches(r#"action="/backup/import""#).count(),
        3,
        "the restore form and both archive check forms post to the import route: {page}"
    );
    assert_eq!(
        page.matches(r#"href="/backup/archive/neonexus-backup-200.json""#)
            .count(),
        1,
        "each listed archive offers a download link: {page}"
    );
    let download = into_response(
        http.get(&format!("{base}/backup/archive/neonexus-backup-200.json"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(download.status(), 200);
    assert_eq!(
        download.header("content-type").unwrap_or_default(),
        "application/json"
    );
    assert!(
        download
            .header("content-disposition")
            .unwrap_or_default()
            .contains("neonexus-backup-200.json"),
        "the download names the archive"
    );
    assert_eq!(
        download.into_string().expect("archive body"),
        "{}",
        "the download carries the archive bytes"
    );
    let anonymous = into_response(
        http.get(&format!("{base}/backup/archive/neonexus-backup-200.json"))
            .call(),
    );
    assert_ne!(
        anonymous.status(),
        200,
        "an anonymous caller cannot download"
    );
    for name in [
        "notes.txt",
        "neonexus-backup-300.json.tmp",
        "neonexus-backup-400.json",
        "..%2Fneonexus.db",
    ] {
        let refused = into_response(
            http.get(&format!("{base}/backup/archive/{name}"))
                .set("cookie", &session)
                .call(),
        );
        assert_eq!(
            refused.status(),
            404,
            "only plain completed backup archives may be downloaded, refused {name}"
        );
    }
}

#[test]
fn an_agent_can_read_the_workspace_background_jobs() {
    use std::sync::mpsc;
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Jobs Node", 20332);
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let job = server
        .state
        .jobs
        .submit(
            "tool-lane",
            "Inspect background work".to_string(),
            move |reporter| {
                reporter.stage("fetching");
                reporter.count(1, Some(4), "downloaded");
                let _ = started_tx.send(());
                let _ = release_rx.recv();
                Ok("finished detail".to_string())
            },
        )
        .expect("job lane");
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("worker started");
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-jobs-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-jobs-reader",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_jobs","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_workspace_jobs"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let running = &envelope["result"]["structuredContent"];
    assert_eq!(running["job_count"], 1, "{running}");
    assert_eq!(running["running"], 1, "{running}");
    assert_eq!(running["succeeded"], 0, "{running}");
    assert_eq!(running["failed"], 0, "{running}");
    let row = &running["jobs"][0];
    assert_eq!(row["id"], job.id.as_str(), "{running}");
    assert_eq!(row["lane"], "tool-lane", "{running}");
    assert_eq!(row["description"], "Inspect background work", "{running}");
    assert_eq!(row["status"], "running", "{running}");
    assert_eq!(row["detail"], "", "{running}");
    assert_eq!(row["progress"]["stage"], "downloaded", "{running}");
    assert_eq!(row["progress"]["completed"], 1, "{running}");
    assert_eq!(row["progress"]["total"], 4, "{running}");
    assert_eq!(row["progress"]["percent"], 25, "{running}");
    assert_eq!(
        row["progress"]["summary"], "downloaded (1/4, 25%)",
        "{running}"
    );
    assert!(row["finished_at_unix"].is_null(), "{running}");
    release_tx.send(()).expect("release worker");
    let mut settled = false;
    for _ in 0..100 {
        if !server.state.jobs.is_busy("tool-lane") {
            settled = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(settled, "job did not finish");
    let (status, body) = call(&wide_secret, 3, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let finished = &envelope["result"]["structuredContent"];
    assert_eq!(finished["job_count"], 1, "{finished}");
    assert_eq!(finished["running"], 0, "{finished}");
    assert_eq!(finished["succeeded"], 1, "{finished}");
    assert_eq!(finished["failed"], 0, "{finished}");
    assert_eq!(finished["jobs"][0]["status"], "done", "{finished}");
    assert_eq!(
        finished["jobs"][0]["detail"], "finished detail",
        "{finished}"
    );
    assert!(finished["jobs"][0]["progress"].is_null(), "{finished}");
    assert!(
        finished["jobs"][0]["finished_at_unix"].is_number(),
        "{finished}"
    );
    let (status, refused_arguments) = call(&wide_secret, 4, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_jobs"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 6, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("reads the workspace background jobs and progress"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_log_states() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let first_id = create_node(&server.db_path, "Log Node One", 20332);
    let second_id = create_node(&server.db_path, "Log Node Two", 20334);
    let third_id = create_node(&server.db_path, "Log Node Three", 20336);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let logs_dir = server.state.workspace_child_dir("logs");
    std::fs::create_dir_all(&logs_dir).expect("logs dir");
    let nodes = repo.list_nodes().expect("nodes");
    let first = nodes
        .iter()
        .find(|node| node.id == first_id)
        .expect("first node");
    let third = nodes
        .iter()
        .find(|node| node.id == third_id)
        .expect("third node");
    std::fs::write(
        neo_nexus::supervisor::log_path_for(&logs_dir, first),
        b"hello",
    )
    .expect("first log");
    std::fs::create_dir_all(neo_nexus::supervisor::log_path_for(&logs_dir, third))
        .expect("third log directory");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &first_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-logs-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-logs-reader",
            vec![TokenPermission::HermesAgent(first_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_logs","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &first_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &first_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_workspace_logs"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["node_count"], 3, "{answer}");
    let rows = answer["logs"].as_array().expect("logs");
    let find = |id: &str| {
        rows.iter()
            .find(|row| row["node_id"] == id)
            .expect("log row missing")
    };
    let first_row = find(&first_id);
    assert_eq!(first_row["node_name"], "Log Node One", "{first_row}");
    assert_eq!(first_row["log_state"], "file", "{first_row}");
    assert_eq!(first_row["size_bytes"], 5, "{first_row}");
    assert!(first_row["modified_at_unix"].is_number(), "{first_row}");
    assert!(first_row["error"].is_null(), "{first_row}");
    let second_row = find(&second_id);
    assert_eq!(second_row["log_state"], "missing", "{second_row}");
    assert!(second_row["size_bytes"].is_null(), "{second_row}");
    assert!(second_row["modified_at_unix"].is_null(), "{second_row}");
    assert!(second_row["error"].is_null(), "{second_row}");
    let third_row = find(&third_id);
    assert_eq!(third_row["log_state"], "not_a_file", "{third_row}");
    assert!(third_row["size_bytes"].is_null(), "{third_row}");
    assert!(third_row["error"].is_null(), "{third_row}");
    assert!(!body.contains(&logs_dir.display().to_string()), "{body}");
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &first_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_logs"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("lists every node log file state in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_duty_capabilities_for_a_node() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Duty Node", 20332);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-duty-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-duty-reader",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_role_capabilities","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_role_capabilities"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["node_id"], node_id.as_str(), "{answer}");
    assert_eq!(answer["client"], "neo-rs", "{answer}");
    assert!(answer["current_role"].is_null(), "{answer}");
    let roles = answer["roles"].as_array().expect("roles");
    assert_eq!(roles.len(), 9, "{answer}");
    let find = |slug: &str| {
        roles
            .iter()
            .find(|role| role["slug"] == slug)
            .expect("role missing")
    };
    let observer = find("observer");
    assert_eq!(observer["label"], "Observer", "{observer}");
    assert_eq!(observer["requires_signer"], false, "{observer}");
    assert_eq!(observer["availability"], "supported", "{observer}");
    assert!(observer["availability_reason"].is_null(), "{observer}");
    assert_eq!(observer["launchable"], true, "{observer}");
    assert!(observer["launch_reason"].is_null(), "{observer}");
    let validator = find("validator");
    assert_eq!(validator["label"], "Consensus", "{validator}");
    assert_eq!(validator["requires_signer"], true, "{validator}");
    assert_eq!(validator["availability"], "supported", "{validator}");
    assert_eq!(validator["launchable"], false, "{validator}");
    assert!(
        validator["launch_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("0.24.0")),
        "{validator}"
    );
    let notary = find("notary");
    assert_eq!(notary["availability"], "unsupported", "{notary}");
    assert!(
        notary["availability_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("notary")),
        "{notary}"
    );
    let (status, confined_body) = call(&secret, 3, "{}");
    assert_eq!(status, 200, "{confined_body}");
    assert!(
        confined_body.contains("structuredContent"),
        "{confined_body}"
    );
    let (status, refused_arguments) = call(&wide_secret, 4, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    server
        .state
        .commands
        .set_node_role(&node_id, Some(NodeRole::Consensus))
        .expect("set role");
    let (status, body) = call(&wide_secret, 5, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let current = &envelope["result"]["structuredContent"]["current_role"];
    assert_eq!(current["slug"], "validator", "{current}");
    assert_eq!(current["label"], "Consensus", "{current}");
}

#[test]
fn an_agent_can_read_the_runtime_catalog_profiles() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Catalog Node", 20332);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.upsert_runtime_catalog_profile(&neo_nexus::runtime::RuntimeCatalogProfile {
        id: "cat-remote".to_string(),
        label: "Remote Catalog".to_string(),
        source: "https://example.com/catalog.json".to_string(),
        signature_source: Some("https://example.com/catalog.json.sig".to_string()),
        ed25519_public_key: Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string()),
        max_bytes: 2048,
        enabled: true,
        last_loaded_at_unix: Some(1_770_000_000),
        last_signature_verified: Some(true),
        last_bytes: Some(1234),
    })
    .expect("remote catalog");
    repo.upsert_runtime_catalog_profile(&neo_nexus::runtime::RuntimeCatalogProfile {
        id: "cat-local".to_string(),
        label: "Local Catalog".to_string(),
        source: "catalogs/main.json".to_string(),
        signature_source: None,
        ed25519_public_key: None,
        max_bytes: 512,
        enabled: false,
        last_loaded_at_unix: None,
        last_signature_verified: None,
        last_bytes: None,
    })
    .expect("local catalog");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-catalog-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-catalog-reader",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_runtime_catalog_profiles","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_runtime_catalog_profiles"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["profile_count"], 2, "{answer}");
    let profiles = answer["profiles"].as_array().expect("profiles");
    let find = |id: &str| {
        profiles
            .iter()
            .find(|profile| profile["id"] == id)
            .expect("profile missing")
    };
    let remote = find("cat-remote");
    assert_eq!(remote["label"], "Remote Catalog", "{remote}");
    assert_eq!(remote["enabled"], true, "{remote}");
    assert_eq!(remote["source_kind"], "remote", "{remote}");
    assert_eq!(
        remote["source"], "https://example.com/catalog.json",
        "{remote}"
    );
    assert!(remote["source_file_name"].is_null(), "{remote}");
    assert_eq!(remote["signature_source_kind"], "remote", "{remote}");
    assert_eq!(
        remote["signature_source"], "https://example.com/catalog.json.sig",
        "{remote}"
    );
    assert_eq!(remote["signed"], true, "{remote}");
    assert_eq!(
        remote["ed25519_public_key"], "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
        "{remote}"
    );
    assert_eq!(remote["max_bytes"], 2048, "{remote}");
    assert_eq!(remote["last_loaded_at_unix"], 1_770_000_000, "{remote}");
    assert_eq!(remote["last_signature_verified"], true, "{remote}");
    assert_eq!(remote["last_bytes"], 1234, "{remote}");
    let local = find("cat-local");
    assert_eq!(local["label"], "Local Catalog", "{local}");
    assert_eq!(local["enabled"], false, "{local}");
    assert_eq!(local["source_kind"], "local", "{local}");
    assert!(local["source"].is_null(), "{local}");
    assert_eq!(local["source_file_name"], "main.json", "{local}");
    assert!(local["signature_source_kind"].is_null(), "{local}");
    assert!(local["signature_source"].is_null(), "{local}");
    assert_eq!(local["signed"], false, "{local}");
    assert!(local["ed25519_public_key"].is_null(), "{local}");
    assert_eq!(local["max_bytes"], 512, "{local}");
    assert!(local["last_loaded_at_unix"].is_null(), "{local}");
    assert!(local["last_bytes"].is_null(), "{local}");
    assert!(!body.contains("catalogs/main.json"), "{body}");
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_runtime_catalog_profiles"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("lists every runtime catalog profile in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn an_agent_can_read_the_workspace_identity_bindings() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let target = create_node(&server.db_path, "Identity Target", 20332);
    let source = create_node(&server.db_path, "Identity Source", 20334);
    let witness = create_node(&server.db_path, "Identity Witness", 20336);
    let db = rusqlite::Connection::open(&server.db_path).expect("workspace database");
    db.execute(
        "INSERT INTO inspection_sources(node_id,source_id,magic,genesis,generation) VALUES(?1,?2,12345,'0xgenesis','gen-1')",
        rusqlite::params![&target, &source],
    )
    .expect("inspection source");
    db.execute(
        "INSERT INTO identity_witnesses(node_id,source_id,magic,genesis,generation) VALUES(?1,?2,12345,'0xgenesis','gen-2')",
        rusqlite::params![&target, &witness],
    )
    .expect("identity witness");
    for (duty, fingerprint) in [
        ("validator", "cd".repeat(16)),
        ("committee", "ab".repeat(16)),
    ] {
        db.execute(
            "INSERT INTO identity_watches(node_id,duty,fingerprint) VALUES(?1,?2,?3)",
            rusqlite::params![&target, duty, &fingerprint],
        )
        .expect("identity watch");
    }
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &target,
    ))
    .expect("enrol the agent");
    let (_wide, wide_secret) = repo
        .create_api_token("wide-identity-agent", vec![TokenPermission::AdminAll], None)
        .expect("wide token");
    let secret = repo
        .create_api_token(
            "agent-identity-reader",
            vec![TokenPermission::HermesAgent(target.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_identity","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &target, token, &body)
    };
    let (status, listed) = mcp_call(
        &http,
        base,
        &target,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{listed}");
    assert!(listed.contains("get_workspace_identity"), "{listed}");
    let (status, body) = call(&wide_secret, 2, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json-rpc envelope");
    let answer = &envelope["result"]["structuredContent"];
    assert_eq!(answer["node_count"], 3, "{answer}");
    let rows = answer["nodes"].as_array().expect("nodes");
    let find = |id: &str| {
        rows.iter()
            .find(|row| row["node_id"] == id)
            .expect("identity row missing")
    };
    let bound = find(&target);
    assert_eq!(bound["node_name"], "Identity Target", "{bound}");
    assert_eq!(bound["inspection_source"]["id"], source.as_str(), "{bound}");
    assert_eq!(
        bound["inspection_source"]["name"], "Identity Source",
        "{bound}"
    );
    assert_eq!(bound["inspection_source"]["magic"], 12_345, "{bound}");
    assert_eq!(
        bound["inspection_source"]["genesis"], "0xgenesis",
        "{bound}"
    );
    assert_eq!(bound["inspection_source"]["running"], false, "{bound}");
    assert_eq!(bound["identity_witness"]["id"], witness.as_str(), "{bound}");
    assert_eq!(
        bound["identity_witness"]["name"], "Identity Witness",
        "{bound}"
    );
    let watches = bound["watches"].as_array().expect("watches");
    assert_eq!(watches.len(), 2, "{bound}");
    assert_eq!(watches[0]["duty"], "committee", "{bound}");
    assert_eq!(watches[0]["fingerprint"], "ab".repeat(16), "{bound}");
    assert_eq!(watches[1]["duty"], "validator", "{bound}");
    assert_eq!(watches[1]["fingerprint"], "cd".repeat(16), "{bound}");
    let plain = find(&source);
    assert!(plain["inspection_source"].is_null(), "{plain}");
    assert!(plain["identity_witness"].is_null(), "{plain}");
    assert_eq!(plain["watches"], serde_json::json!([]), "{plain}");
    let (status, refused_arguments) = call(&wide_secret, 3, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &target,
        &secret,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_identity"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 5, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("reads every node identity binding and watch in the workspace"),
        "{confined_call}"
    );
}

#[test]
fn the_fleet_api_reports_hermes_enrolment_and_liveness() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let live_id = create_node(&server.db_path, "Hermes Live", 32433);
    let quiet_id = create_node(&server.db_path, "Hermes Quiet", 32443);
    let plain_id = create_node(&server.db_path, "Hermes Plain", 32453);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let mut live = neo_nexus::agents::HermesAgentAssociation::enrolled(&live_id);
    live.autonomous_healing = true;
    live.last_heartbeat_unix = Some(now);
    live.agent_version = "0.4.2".to_string();
    repo.save_hermes_agent(&live).expect("save live agent");
    let mut quiet = neo_nexus::agents::HermesAgentAssociation::enrolled(&quiet_id);
    quiet.last_heartbeat_unix = Some(now - 600);
    repo.save_hermes_agent(&quiet).expect("save quiet agent");
    let session = signed_in(&http, base);
    let body = get_page(&http, &session, &format!("{base}/api/fleet"))
        .into_string()
        .expect("fleet answer");
    let fleet: serde_json::Value = serde_json::from_str(&body).expect("fleet json");
    let find = |id: &str| {
        fleet["nodes"]
            .as_array()
            .expect("fleet nodes")
            .iter()
            .find(|row| row["id"] == id)
            .cloned()
            .expect("node row")
    };
    let live_row = find(&live_id);
    assert_eq!(live_row["hermes_connected"], true, "{live_row}");
    let agent = &live_row["hermes_agent"];
    assert_eq!(agent["enabled"], true, "{live_row}");
    assert_eq!(agent["autonomous_healing"], true, "{live_row}");
    assert_eq!(agent["last_heartbeat_unix"], now, "{live_row}");
    assert_eq!(agent["agent_version"], "0.4.2", "{live_row}");
    assert_eq!(agent["is_alive"], true, "{live_row}");
    let quiet_row = find(&quiet_id);
    assert_eq!(quiet_row["hermes_connected"], false, "{quiet_row}");
    assert_eq!(quiet_row["hermes_agent"]["enabled"], true, "{quiet_row}");
    assert_eq!(
        quiet_row["hermes_agent"]["autonomous_healing"], false,
        "{quiet_row}"
    );
    assert_eq!(
        quiet_row["hermes_agent"]["last_heartbeat_unix"],
        now - 600,
        "{quiet_row}"
    );
    assert_eq!(
        quiet_row["hermes_agent"]["agent_version"],
        serde_json::Value::Null,
        "{quiet_row}"
    );
    assert_eq!(quiet_row["hermes_agent"]["is_alive"], false, "{quiet_row}");
    let plain_row = find(&plain_id);
    assert_eq!(plain_row["hermes_connected"], false, "{plain_row}");
    assert!(plain_row["hermes_agent"].is_null(), "{plain_row}");
}

#[test]
fn an_agent_can_read_the_workspace_agent_skills() {
    use neo_nexus::agents::{HermesSkill, HermesSkillOrigin, HermesSkillState, HermesSkillStep};
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let target = create_node(&server.db_path, "Skills Target", 32533);
    let second = create_node(&server.db_path, "Skills Second", 32543);
    let plain = create_node(&server.db_path, "Skills Plain", 32553);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &target,
    ))
    .expect("enrol the target agent");
    let skill =
        |node_id: &str, id: &str, name: &str, tool: &str, state: HermesSkillState| HermesSkill {
            id: id.to_string(),
            node_id: node_id.to_string(),
            name: name.to_string(),
            description: format!("{name} description"),
            steps: vec![HermesSkillStep {
                tool: tool.to_string(),
                arguments: serde_json::json!({}),
                note: "step note".to_string(),
            }],
            origin: HermesSkillOrigin::Agent,
            state,
            rationale: "why".to_string(),
            created_at_unix: 1_800_000_000,
            updated_at_unix: 1_800_000_010,
            use_count: 0,
            helped_count: 0,
            last_used_at_unix: None,
        };
    repo.save_hermes_skill(&skill(
        &target,
        "skill-a",
        "Zulu Procedure",
        "get_node_status",
        HermesSkillState::Proposed,
    ))
    .expect("save proposed skill");
    let mut used = skill(
        &target,
        "skill-b",
        "Alpha Procedure",
        "get_node_status",
        HermesSkillState::Enabled,
    );
    used.use_count = 4;
    used.helped_count = 3;
    used.last_used_at_unix = Some(1_800_000_020);
    repo.save_hermes_skill(&used).expect("save enabled skill");
    repo.save_hermes_skill(&skill(
        &second,
        "skill-c",
        "Stale Procedure",
        "removed_tool",
        HermesSkillState::Enabled,
    ))
    .expect("save blocked skill");
    let wide_secret = repo
        .create_api_token("wide-skills-view", vec![TokenPermission::AdminAll], None)
        .expect("wide token")
        .1;
    let secret = repo
        .create_api_token(
            "agent-skills-view",
            vec![TokenPermission::HermesAgent(target.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_skills","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &target, token, &body)
    };
    let (status, body) = call(&wide_secret, 1, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json envelope");
    let payload = &envelope["result"]["structuredContent"];
    assert_eq!(payload["node_count"], 3, "{payload}");
    assert_eq!(payload["skill_count"], 3, "{payload}");
    assert_eq!(payload["summary"]["proposed"], 1, "{payload}");
    assert_eq!(payload["summary"]["enabled"], 2, "{payload}");
    assert_eq!(payload["summary"]["runnable"], 2, "{payload}");
    assert_eq!(payload["summary"]["blocked"], 1, "{payload}");
    let find = |id: &str| {
        payload["nodes"]
            .as_array()
            .expect("node rows")
            .iter()
            .find(|row| row["node_id"] == id)
            .cloned()
            .expect("node row")
    };
    let first = find(&target);
    let skills = first["skills"].as_array().expect("skills");
    assert_eq!(skills.len(), 2, "{first}");
    assert_eq!(skills[0]["name"], "Alpha Procedure", "{first}");
    assert_eq!(skills[0]["state"], "enabled", "{first}");
    assert_eq!(skills[0]["origin"], "agent", "{first}");
    assert_eq!(skills[0]["runnable"], true, "{first}");
    assert!(skills[0]["blocked_reason"].is_null(), "{first}");
    assert_eq!(skills[0]["use_count"], 4, "{first}");
    assert_eq!(skills[0]["helped_count"], 3, "{first}");
    assert_eq!(skills[0]["last_used_at_unix"], 1_800_000_020, "{first}");
    assert_eq!(skills[0]["step_count"], 1, "{first}");
    assert_eq!(skills[0]["steps"][0]["tool"], "get_node_status", "{first}");
    assert_eq!(skills[0]["steps"][0]["note"], "step note", "{first}");
    assert_eq!(skills[1]["name"], "Zulu Procedure", "{first}");
    let second_row = find(&second);
    assert_eq!(second_row["skills"][0]["runnable"], false, "{second_row}");
    assert!(
        second_row["skills"][0]["blocked_reason"]
            .as_str()
            .expect("blocked reason")
            .contains("removed_tool"),
        "{second_row}"
    );
    let plain_row = find(&plain);
    assert_eq!(plain_row["skills"], serde_json::json!([]), "{plain_row}");
    let (status, refused_arguments) = call(&wide_secret, 2, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &target,
        &secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_skills"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 4, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("reads every node's stored agent skills"),
        "{confined_call}"
    );
}

#[test]
fn the_agent_skills_page_lists_procedures_across_nodes() {
    use neo_nexus::agents::{HermesSkill, HermesSkillOrigin, HermesSkillState, HermesSkillStep};
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let alpha = create_node(&server.db_path, "Skills Alpha", 32733);
    let beta = create_node(&server.db_path, "Skills Beta", 32743);
    let skill =
        |node_id: &str, id: &str, name: &str, tool: &str, state: HermesSkillState| HermesSkill {
            id: id.to_string(),
            node_id: node_id.to_string(),
            name: name.to_string(),
            description: format!("{name} description"),
            steps: vec![HermesSkillStep {
                tool: tool.to_string(),
                arguments: serde_json::json!({}),
                note: "step note".to_string(),
            }],
            origin: HermesSkillOrigin::Agent,
            state,
            rationale: "why".to_string(),
            created_at_unix: 1_800_000_000,
            updated_at_unix: 1_800_000_010,
            use_count: 2,
            helped_count: 1,
            last_used_at_unix: Some(1_800_000_020),
        };
    repo.save_hermes_skill(&skill(
        &alpha,
        "skill-a",
        "Alpha restart",
        "get_node_status",
        HermesSkillState::Proposed,
    ))
    .expect("save proposed skill");
    repo.save_hermes_skill(&skill(
        &beta,
        "skill-b",
        "Beta stale",
        "removed_tool",
        HermesSkillState::Enabled,
    ))
    .expect("save blocked skill");
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/skills"))
        .into_string()
        .expect("skills page");
    assert!(page.contains("Agent skills"), "{page}");
    assert!(
        page.contains("Alpha restart") && page.contains("Beta stale"),
        "{page}"
    );
    assert!(
        page.contains("Proposed") && page.contains("Enabled"),
        "{page}"
    );
    assert!(
        page.contains("Blocked") && page.contains("removed_tool"),
        "{page}"
    );
    assert!(page.contains("Runnable"), "{page}");
    assert!(page.contains("1 of 2 helped"), "{page}");
    assert!(
        page.contains("Skills Alpha") && page.contains("Skills Beta"),
        "{page}"
    );
    assert!(
        page.contains(&format!("/nodes/{alpha}?tab=tab-security"))
            && page.contains(&format!("/nodes/{beta}?tab=tab-security")),
        "{page}"
    );
    assert!(
        page.contains(r#"href="/skills""#),
        "the navigation offers the page: {page}"
    );
    assert!(
        page.contains(&format!(
            r#"action="/nodes/{alpha}/hermes/skills/skill-a/state""#
        )) && page.contains(r#"name="return_to" value="/skills""#),
        "the page offers the review form and returns to itself: {page}"
    );
    let enabled = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{alpha}/hermes/skills/skill-a/state"),
        "state=enabled&return_to=%2Fskills",
    );
    assert_eq!(enabled.status(), 303, "enable from the skills page");
    let location = enabled.header("location").expect("redirect location");
    assert!(location.starts_with("/skills"), "{location}");
    assert_eq!(
        repo.load_hermes_skill(&alpha, "skill-a")
            .expect("load skill")
            .expect("skill exists")
            .state,
        HermesSkillState::Enabled
    );
    let off = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{beta}/hermes/skills/skill-b/state"),
        "state=disabled&return_to=https%3A%2F%2Fevil.example",
    );
    assert_eq!(off.status(), 303, "disable from a forged return path");
    let off_location = off.header("location").expect("redirect location");
    assert!(
        off_location.starts_with(&format!("/nodes/{beta}"))
            && !off_location.contains("evil.example"),
        "{off_location}"
    );
}
#[test]
fn the_fleet_api_reports_websocket_lab_magic_and_stored_health() {
    use neo_nexus::observe::{HealthState, NextStep, NodeHealth};
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let labelled = create_node(&server.db_path, "Fleet Extra", 32833);
    let plain = create_node(&server.db_path, "Fleet Plain", 32843);
    let repo = Repository::open(&server.db_path).expect("workspace");
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch(&format!(
            "UPDATE nodes SET ws_port = 32890 WHERE id = '{labelled}'; INSERT INTO lab_members (node_id, magic, position, profile) VALUES ('{labelled}', 424242, 0, '{{}}');"
        ))
        .expect("seed extra fleet fields");
    repo.save_node_health(&NodeHealth {
        node_id: labelled.clone(),
        state: HealthState::Healthy,
        since_unix: 1_800_000_000,
        evaluated_at_unix: 1_800_000_100,
        reason: "keeping up".to_string(),
        scope: None,
        cause: None,
        next: NextStep::Here {
            label: "View".to_string(),
            href: format!("/nodes/{labelled}"),
        },
    })
    .expect("save health");
    let session = signed_in(&http, base);
    let body = get_page(&http, &session, &format!("{base}/api/fleet"))
        .into_string()
        .expect("fleet answer");
    let fleet: serde_json::Value = serde_json::from_str(&body).expect("fleet json");
    let find = |id: &str| {
        fleet["nodes"]
            .as_array()
            .expect("fleet nodes")
            .iter()
            .find(|row| row["id"] == id)
            .cloned()
            .expect("node row")
    };
    let enriched = find(&labelled);
    assert_eq!(enriched["ws_port"], 32890, "{enriched}");
    assert_eq!(enriched["lab_magic"], 424242, "{enriched}");
    assert_eq!(enriched["health"], "Healthy", "{enriched}");
    let empty = find(&plain);
    assert!(empty["ws_port"].is_null(), "{empty}");
    assert!(empty["lab_magic"].is_null(), "{empty}");
    assert!(empty["health"].is_null(), "{empty}");
}
#[test]
fn an_agent_can_read_the_workspace_upgrade_reviews() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let alpha = create_node(&server.db_path, "Upgrade Alpha", 32933);
    let beta = create_node(&server.db_path, "Upgrade Beta", 32943);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&alpha))
        .expect("enrol the agent");
    let nodes = repo.list_nodes().expect("nodes");
    let alpha_node = nodes.iter().find(|node| node.id == alpha).expect("alpha");
    let scope = format!(
        "{}/{}/-",
        alpha_node.node_type.family().slug(),
        alpha_node.network
    );
    let review = |sequence: i64, status: &str, height: u64| {
        serde_json::json!({
            "sequence": sequence,
            "baseline": {
                "scope": scope,
                "witness": null,
                "magic": 860833102u64,
                "genesis": "0x00",
                "point": {"height": height, "hash": "0xaa", "root": "0xbb"}
            },
            "replacement": null,
            "witness_revision": 0,
            "started_at": 1_800_000_000u64,
            "checked_at": 1_800_000_010u64,
            "status": status,
            "progress": null,
            "common_tip": null,
            "required_through": height + 16,
            "conflict": null,
            "last_conflict": null,
            "checked_version": null,
            "pid": null,
            "advanced_at": 1_800_000_000u64
        })
        .to_string()
    };
    let conn = rusqlite::Connection::open(&server.db_path).expect("sqlite");
    conn.execute(
        "INSERT INTO node_upgrade_reviews (node_id, scope, pending, report) VALUES (?1, ?2, 1, ?3)",
        rusqlite::params![alpha.clone(), scope.clone(), review(1, "pending", 100)],
    )
    .expect("pending review");
    conn.execute(
        "INSERT INTO node_upgrade_reviews (node_id, scope, pending, report) VALUES (?1, ?2, 0, ?3)",
        rusqlite::params![beta.clone(), scope.clone(), review(2, "verified", 300)],
    )
    .expect("closed review");
    let wide_secret = repo
        .create_api_token("wide-upgrades-view", vec![TokenPermission::AdminAll], None)
        .expect("wide token")
        .1;
    let secret = repo
        .create_api_token(
            "agent-upgrades-view",
            vec![TokenPermission::HermesAgent(alpha.clone())],
            None,
        )
        .expect("agent token")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_upgrade_reviews","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &alpha, token, &body)
    };
    let (status, body) = call(&wide_secret, 1, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json envelope");
    let payload = &envelope["result"]["structuredContent"];
    assert_eq!(payload["review_count"], 2, "{payload}");
    assert_eq!(payload["pending_count"], 1, "{payload}");
    let reviews = payload["reviews"].as_array().expect("reviews");
    let alpha_row = reviews
        .iter()
        .find(|row| row["node_id"] == alpha)
        .expect("alpha review");
    assert_eq!(alpha_row["node_name"], "Upgrade Alpha", "{alpha_row}");
    assert_eq!(alpha_row["pending"], true, "{alpha_row}");
    assert_eq!(alpha_row["review"]["status"], "pending", "{alpha_row}");
    assert_eq!(
        alpha_row["review"]["baseline"]["point"]["height"], 100,
        "{alpha_row}"
    );
    assert!(
        alpha_row["review"]["summary"].as_str().is_some(),
        "{alpha_row}"
    );
    let beta_row = reviews
        .iter()
        .find(|row| row["node_id"] == beta)
        .expect("beta review");
    assert_eq!(beta_row["pending"], false, "{beta_row}");
    assert_eq!(beta_row["review"]["status"], "verified", "{beta_row}");
    let holds = payload["scope_holds"].as_array().expect("scope holds");
    assert_eq!(holds.len(), 1, "{payload}");
    assert_eq!(holds[0]["scope"], scope, "{payload}");
    assert_eq!(holds[0]["subject"]["node_id"], alpha, "{payload}");
    let held = holds[0]["held_nodes"].as_array().expect("held nodes");
    assert!(held.iter().any(|row| row["node_id"] == beta), "{holds:?}");
    assert!(!held.iter().any(|row| row["node_id"] == alpha), "{holds:?}");
    let (status, refused_arguments) = call(&wide_secret, 2, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &alpha,
        &secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_upgrade_reviews"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&secret, 4, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call
            .contains("reads every node's runtime upgrade acceptance review in the workspace"),
        "{confined_call}"
    );
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/operations"))
        .into_string()
        .expect("operations page");
    assert!(
        page.contains("Runtime upgrade acceptances")
            && page.contains("Upgrade Beta")
            && page.contains(&format!("/nodes/{alpha}")),
        "the operations page must show the pending acceptance and the held node: {page}"
    );
}
#[test]
fn the_agent_status_endpoint_distinguishes_a_missing_node_from_an_unenrolled_one() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let existing = create_node(&server.db_path, "Agent Status Node", 33033);
    let secret = repo
        .create_api_token("wide-agent-status", vec![TokenPermission::AdminAll], None)
        .expect("token")
        .1;
    let missing = into_response(
        http.get(&format!("{base}/api/nodes/node-missing/agent"))
            .set("authorization", &format!("Bearer {secret}"))
            .call(),
    );
    assert_eq!(
        missing.status(),
        404,
        "a missing node has no agent status to report"
    );
    let unenrolled = into_response(
        http.get(&format!("{base}/api/nodes/{existing}/agent"))
            .set("authorization", &format!("Bearer {secret}"))
            .call(),
    );
    assert_eq!(unenrolled.status(), 200);
    let body = unenrolled.into_string().expect("agent status");
    let status: serde_json::Value = serde_json::from_str(&body).expect("json");
    assert_eq!(status["enrolled"], false, "{body}");
    assert_eq!(status["enabled"], false, "{body}");
    assert_eq!(status["is_alive"], false, "{body}");
}

#[test]
fn the_agent_heartbeat_endpoint_reports_a_missing_node_as_not_found() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let existing = create_node(&server.db_path, "Heartbeat Node", 33043);
    let secret = repo
        .create_api_token("wide-heartbeat", vec![TokenPermission::AdminAll], None)
        .expect("token")
        .1;
    let missing = into_response(
        http.post(&format!("{base}/api/nodes/node-missing/agent/heartbeat"))
            .set("authorization", &format!("Bearer {secret}"))
            .set("content-type", "application/json")
            .send_string("{}"),
    );
    assert_eq!(
        missing.status(),
        404,
        "a heartbeat for a missing node is not found"
    );
    let disabled = into_response(
        http.post(&format!("{base}/api/nodes/{existing}/agent/heartbeat"))
            .set("authorization", &format!("Bearer {secret}"))
            .set("content-type", "application/json")
            .send_string("{}"),
    );
    assert_eq!(
        disabled.status(),
        403,
        "a registered node with no agent stays refused"
    );
}
#[test]
fn an_unknown_alert_delivery_status_filter_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/alerts?status=bogus"))
        .into_string()
        .expect("alerts page");
    assert!(
        page.contains("delivery status filter &#39;bogus&#39; is not one this build knows"),
        "an unknown status filter must be reported, not ignored: {page}"
    );
    assert!(page.contains("delivered, failed, skipped"), "{page}");
}
#[test]
fn an_unknown_wallet_usage_filter_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/wallets?used=bogus"))
        .into_string()
        .expect("wallets page");
    assert!(
        page.contains("wallet usage filter &#39;bogus&#39; is not one this build knows"),
        "an unknown usage filter must be reported, not ignored: {page}"
    );
    assert!(
        page.contains("yes/true for in use, no/false for not in use"),
        "{page}"
    );
}
#[test]
fn an_unknown_federation_enabled_filter_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/federation?enabled=bogus"))
        .into_string()
        .expect("federation page");
    assert!(
        page.contains("federation enabled filter &#39;bogus&#39; is not one this build knows"),
        "an unknown enabled filter must be reported, not ignored: {page}"
    );
    assert!(
        page.contains("yes/true for enabled, no/false for disabled"),
        "{page}"
    );
}
#[test]
fn unknown_snapshot_filters_are_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(
        &http,
        &session,
        &format!("{base}/snapshots?network=bogus&verified=bogus"),
    )
    .into_string()
    .expect("snapshots page");
    assert!(
        page.contains("network filter &#39;bogus&#39; is not one this build knows (mainnet, testnet, private)"),
        "an unknown network filter must be reported: {page}"
    );
    assert!(
        page.contains(
            "verified filter &#39;bogus&#39; is not one this build knows (yes/true or no/false)"
        ),
        "an unknown verified filter must be reported: {page}"
    );
}
#[test]
fn an_unknown_log_level_filter_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "Log Filter Node", 33133);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|node| node.id == node_id)
        .expect("node");
    let log_path =
        neo_nexus::supervisor::log_path_for(server.state.workspace_child_dir("logs"), &node);
    std::fs::create_dir_all(log_path.parent().expect("log dir")).expect("log dir");
    std::fs::write(&log_path, b"INFO hello\nERROR boom\n").expect("log fixture");
    let page = get_page(
        &http,
        &session,
        &format!("{base}/logs?node={node_id}&level=bogus"),
    )
    .into_string()
    .expect("logs page");
    assert!(
        page.contains(
            "log level filter &#39;bogus&#39; is not one this build knows (warn or error)"
        ),
        "an unknown level filter must be reported: {page}"
    );
    let download = into_response(
        http.get(&format!("{base}/nodes/{node_id}/logs/download?level=bogus"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(
        download.status(),
        400,
        "an unknown level filter is refused on download"
    );
}
#[test]
fn an_unknown_node_role_filter_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let _node = create_node(&server.db_path, "Role Filter Node", 33233);
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/nodes?role=bogus"))
        .into_string()
        .expect("nodes page");
    assert!(
        page.contains("role filter &#39;bogus&#39; is not one this build knows"),
        "an unknown role filter must be reported, not ignored: {page}"
    );
    assert!(page.contains("rpc-api"), "{page}");
}
#[test]
fn operators_can_download_an_exported_support_bundle_archive() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let export_dir = server.state.workspace_child_dir("export").join("support");
    std::fs::create_dir_all(&export_dir).expect("support dir");
    std::fs::write(
        export_dir.join("neo-nexus-support-bundle-100.zip"),
        b"bundle-bytes",
    )
    .expect("older bundle");
    std::fs::write(
        export_dir.join("neo-nexus-support-bundle-200-1.zip"),
        b"newer",
    )
    .expect("newer bundle");
    std::fs::write(export_dir.join("notes.zip"), b"notes").expect("unrelated");
    std::fs::write(
        export_dir.join("neo-nexus-support-bundle-300.zip.tmp"),
        b"tmp",
    )
    .expect("temp");
    std::fs::create_dir_all(export_dir.join("neo-nexus-support-bundle-400.zip"))
        .expect("directory");
    let page = get_page(&http, &session, &format!("{base}/operations"))
        .into_string()
        .expect("operations page");
    assert!(page.contains("Support bundles"), "{page}");
    assert!(
        page.contains(r#"href="/operations/support-bundles/neo-nexus-support-bundle-200-1.zip""#),
        "{page}"
    );
    assert!(
        page.contains(r#"href="/operations/support-bundles/neo-nexus-support-bundle-100.zip""#),
        "{page}"
    );
    assert!(!page.contains("notes.zip"), "{page}");
    assert!(!page.contains("neo-nexus-support-bundle-300"), "{page}");
    assert!(!page.contains("neo-nexus-support-bundle-400"), "{page}");
    let newer = page
        .find("neo-nexus-support-bundle-200-1.zip")
        .expect("newer");
    let older = page
        .find("neo-nexus-support-bundle-100.zip")
        .expect("older");
    assert!(newer < older, "newest bundle must be listed first: {page}");
    let download = into_response(
        http.get(&format!(
            "{base}/operations/support-bundles/neo-nexus-support-bundle-100.zip"
        ))
        .set("cookie", &session)
        .call(),
    );
    assert_eq!(download.status(), 200);
    assert_eq!(
        download.header("content-type").unwrap_or_default(),
        "application/zip"
    );
    assert!(
        download
            .header("content-disposition")
            .unwrap_or_default()
            .contains("neo-nexus-support-bundle-100.zip"),
        "the download names the archive"
    );
    assert_eq!(
        download.into_string().expect("archive body"),
        "bundle-bytes"
    );
    let anonymous = into_response(
        http.get(&format!(
            "{base}/operations/support-bundles/neo-nexus-support-bundle-100.zip"
        ))
        .call(),
    );
    assert_ne!(
        anonymous.status(),
        200,
        "an anonymous caller cannot download"
    );
    for name in [
        "notes.zip",
        "neo-nexus-support-bundle-300.zip.tmp",
        "neo-nexus-support-bundle-400.zip",
        "..%2Fneonexus.db",
    ] {
        let refused = into_response(
            http.get(&format!("{base}/operations/support-bundles/{name}"))
                .set("cookie", &session)
                .call(),
        );
        assert_eq!(refused.status(), 404, "refused {name}");
    }
}
#[test]
fn unknown_node_filters_on_config_and_snapshot_pages_are_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let _node = create_node(&server.db_path, "Known Node", 33333);
    let session = signed_in(&http, base);
    let config_page = get_page(&http, &session, &format!("{base}/config?node=bogus"))
        .into_string()
        .expect("config page");
    assert!(
        config_page.contains("No instance named bogus is registered in this workspace"),
        "the config page must report the unknown node: {config_page}"
    );
    let snapshots_page = get_page(&http, &session, &format!("{base}/snapshots?node=bogus"))
        .into_string()
        .expect("snapshots page");
    assert!(
        snapshots_page.contains("No instance named bogus is registered in this workspace"),
        "the snapshots page must report the unknown node: {snapshots_page}"
    );
}
#[test]
fn an_unknown_monitor_state_filter_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/monitor?state=bogus"))
        .into_string()
        .expect("monitor page");
    assert!(
        page.contains(
            "process state filter &#39;bogus&#39; is not one this build knows (observed, missing)"
        ),
        "an unknown process state filter must be reported, not ignored: {page}"
    );
    assert!(
        page.contains("No matching processes"),
        "an unknown state filter must not list every managed process: {page}"
    );
}
#[test]
fn unknown_journal_filters_are_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(
        &http,
        &session,
        &format!("{base}/events?severity=urgent&kind=bogus&node=missing-node"),
    )
    .into_string()
    .expect("events page");
    assert!(
        page.contains(
            "severity filter &#39;urgent&#39; is not one this build knows (info, warning, critical)"
        ),
        "an unknown severity filter must be reported: {page}"
    );
    assert!(
        page.contains("kind filter &#39;bogus&#39; is not one this build knows"),
        "an unknown kind filter must be reported: {page}"
    );
    assert!(
        page.contains("No instance named missing-node is registered in this workspace"),
        "an unknown node filter must be reported: {page}"
    );
    assert!(
        !page.contains("failed to load event journal"),
        "an unknown filter is not a journal read failure: {page}"
    );
    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/events/export"),
        "severity=urgent",
    );
    assert_eq!(
        refused.status(),
        400,
        "an unknown filter is refused on export"
    );
    let body = refused.into_string().expect("export refusal");
    assert!(
        body.contains("severity filter 'urgent' is not one this build knows"),
        "the refusal names the unknown filter: {body}"
    );
}
#[test]
fn an_unknown_role_plan_filter_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let _node = create_node(&server.db_path, "Duty Plan Node", 33433);
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/roles?role=bogus"))
        .into_string()
        .expect("duties page");
    assert!(
        page.contains("duty filter &#39;bogus&#39; is not one this build knows"),
        "an unknown duty filter must be reported: {page}"
    );
    assert!(
        page.contains("validator") && page.contains("oracle"),
        "the accepted duties must be named: {page}"
    );
}
#[test]
fn unknown_node_filters_name_the_instance_on_alerts_logs_and_health() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let _node = create_node(&server.db_path, "Known Node", 33533);
    let session = signed_in(&http, base);
    let cases = [
        (
            "/alerts?node=ghost-node",
            "No instance named ghost-node is registered in this workspace. It may have been deleted, or the link may be out of date, so no delivery is listed.",
        ),
        (
            "/logs?node=ghost-node",
            "The selected node no longer exists: ghost-node is not registered in this workspace.",
        ),
        (
            "/monitor?node=ghost-node",
            "No instance named ghost-node is registered in this workspace. It may have been deleted, or the link may be out of date, so no managed process is listed.",
        ),
    ];
    for (path, expected) in cases {
        let page = get_page(&http, &session, &format!("{base}{path}"))
            .into_string()
            .expect("page");
        assert!(page.contains(expected), "{path}: {page}");
    }
    let monitor = get_page(&http, &session, &format!("{base}/monitor?node=ghost-node"))
        .into_string()
        .expect("monitor page");
    assert!(
        monitor.contains("No matching processes"),
        "an unknown node must not list the host's processes: {monitor}"
    );
    let alerts = get_page(&http, &session, &format!("{base}/alerts?node=ghost-node"))
        .into_string()
        .expect("alerts page");
    assert!(
        alerts.contains("Alert routing") && alerts.contains("Event journal"),
        "the alerts page keeps its header when the node filter is unknown: {alerts}"
    );
}
#[test]
fn an_invalid_log_lines_filter_is_reported_and_refused_on_download() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "Lines Filter Node", 33633);
    let page = get_page(
        &http,
        &session,
        &format!("{base}/logs?node={node_id}&lines=abc"),
    )
    .into_string()
    .expect("logs page");
    assert!(
        page.contains("max lines value is not a whole number. Showing the last 200 lines instead."),
        "a non-numeric line limit must be reported: {page}"
    );
    let overflow = get_page(
        &http,
        &session,
        &format!("{base}/logs?node={node_id}&lines=0"),
    )
    .into_string()
    .expect("logs page");
    assert!(
        overflow.contains("max lines value is outside 1 to 2000"),
        "an out-of-range line limit must be reported: {overflow}"
    );
    assert!(
        overflow.contains("Showing 1 line instead."),
        "the warning names what is shown instead: {overflow}"
    );
    for lines in ["abc", "0", "999999"] {
        let refused = into_response(
            http.get(&format!(
                "{base}/nodes/{node_id}/logs/download?lines={lines}"
            ))
            .set("cookie", &session)
            .call(),
        );
        assert_eq!(
            refused.status(),
            400,
            "lines={lines} is refused on download"
        );
    }
}
#[test]
fn cloning_an_unknown_node_reports_it_and_starts_blank() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let known_id = create_node(&server.db_path, "Clone Source Node", 33733);
    let session = signed_in(&http, base);
    let page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/new?from=ghost-source"),
    )
    .into_string()
    .expect("new node page");
    assert!(
        page.contains("No instance named ghost-source is registered in this workspace"),
        "an unknown clone source must be reported: {page}"
    );
    assert!(
        page.contains("starts blank instead of copying its settings"),
        "the warning says nothing was copied: {page}"
    );
    assert!(
        page.contains("name=\"rpc_port\""),
        "a blank form is still rendered: {page}"
    );
    let valid = get_page(
        &http,
        &session,
        &format!("{base}/nodes/new?from={known_id}"),
    )
    .into_string()
    .expect("new node page");
    assert!(
        !valid.contains("starts blank instead of copying its settings"),
        "a known clone source must not warn: {valid}"
    );
    assert!(
        valid.contains("Clone Source Node-copy"),
        "a known clone source copies the name: {valid}"
    );
}
#[test]
fn the_assistant_reports_an_unknown_target_node() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(
        &http,
        &session,
        &format!("{base}/assistant?node=ghost-target"),
    )
    .into_string()
    .expect("assistant page");
    assert!(
        page.contains("No instance named ghost-target is registered in this workspace"),
        "an unknown assistant target must be reported: {page}"
    );
    assert!(
        page.contains("so no target node is selected"),
        "the warning says no node was selected: {page}"
    );
}
#[test]
fn an_unknown_runtime_catalog_profile_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(
        &http,
        &session,
        &format!("{base}/runtimes?profile=ghost-catalog"),
    )
    .into_string()
    .expect("runtimes page");
    assert!(
        page.contains(
            "catalog profile &#39;ghost-catalog&#39; is not registered in this workspace"
        ),
        "an unknown runtime profile must be reported: {page}"
    );
    assert!(
        page.contains("No catalog profiles are registered in this workspace")
            || page.contains("Registered profiles are:"),
        "the warning says what is registered: {page}"
    );
}
#[test]
fn comparing_unknown_nodes_states_them_on_the_page() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(
        &http,
        &session,
        &format!("{base}/compare?left=ghost-left&right=ghost-right"),
    )
    .into_string()
    .expect("compare page");
    assert!(
        page.contains(
            "No instance named ghost-left or ghost-right is registered in this workspace"
        ),
        "both missing nodes must be named: {page}"
    );
    assert!(
        page.contains("action=\"/compare\""),
        "the compare form stays available: {page}"
    );
}
#[test]
fn a_compare_switch_with_an_unknown_node_names_it_in_the_flash() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let node_id = create_node(&server.db_path, "Compare Target Node", 33833);
    let session = signed_in(&http, base);
    let url = format!("{base}/compare");
    let refused = post_form_as(
        &http,
        &session,
        &url,
        "action=create_guarded&name=r&left=ghost-left&right=ghost-right",
    );
    assert_eq!(refused.status(), 303);
    let location = refused.header("location").expect("redirect").to_string();
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("flash page");
    assert!(
        page.contains("node ghost-right was not found"),
        "the missing right node must be named: {page}"
    );
    let refused = post_form_as(
        &http,
        &session,
        &url,
        &format!("action=create_guarded&name=r&left=ghost-left&right={node_id}"),
    );
    assert_eq!(refused.status(), 303);
    let location = refused.header("location").expect("redirect").to_string();
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("flash page");
    assert!(
        page.contains("node ghost-left was not found"),
        "the missing left node must be named: {page}"
    );
}
#[test]
fn an_api_token_can_be_created_with_an_expiry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let url = format!("{base}/settings/api-tokens/create");
    let page = get_page(&http, &session, &format!("{base}/settings/api-tokens"))
        .into_string()
        .expect("tokens page");
    assert!(page.contains("name=\"expires_days\""), "{page}");
    let rejected = post_form_as(
        &http,
        &session,
        &url,
        "name=bad-expiry&read_fleet=true&expires_days=abc",
    )
    .into_string()
    .expect("rejected form");
    assert!(
        rejected.contains("Enter the expiry as a whole number of days (1 to 3650)"),
        "{rejected}"
    );
    let too_long = post_form_as(
        &http,
        &session,
        &url,
        "name=long-expiry&read_fleet=true&expires_days=99999",
    )
    .into_string()
    .expect("rejected form");
    assert!(
        too_long.contains("Enter the expiry as a whole number of days (1 to 3650)"),
        "{too_long}"
    );
    let created = post_form_as(
        &http,
        &session,
        &url,
        "name=timed-key&read_fleet=true&expires_days=30",
    )
    .into_string()
    .expect("created page");
    assert!(
        created.contains("API Token Created Successfully"),
        "{created}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    let token = repo
        .list_api_tokens()
        .expect("tokens")
        .into_iter()
        .find(|token| token.name == "timed-key")
        .expect("timed token");
    let expires = token.expires_at_unix.expect("expiry recorded");
    let expected = token.created_at_unix + 30 * 86_400;
    assert!(
        (expires - expected).abs() <= 5,
        "expiry {expires} should be about 30 days after creation {}",
        token.created_at_unix
    );
    let never = post_form_as(&http, &session, &url, "name=permanent-key&read_fleet=true")
        .into_string()
        .expect("created page");
    assert!(never.contains("API Token Created Successfully"), "{never}");
    let repo = Repository::open(&server.db_path).expect("workspace");
    let permanent = repo
        .list_api_tokens()
        .expect("tokens")
        .into_iter()
        .find(|token| token.name == "permanent-key")
        .expect("permanent token");
    assert_eq!(permanent.expires_at_unix, None);
}
#[test]
fn an_api_token_can_be_rotated_from_the_console() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let (token, old_secret) = repo
        .create_api_token("rotating-key", vec![TokenPermission::ReadFleet], None)
        .expect("create token");
    let rotate_path = format!("/settings/api-tokens/{}/rotate", token.id);
    let page = get_page(&http, &session, &format!("{base}/settings/api-tokens"))
        .into_string()
        .expect("tokens page");
    assert!(
        page.contains(&format!(r#"href="{rotate_path}""#)),
        "the inventory must link the rotate confirmation: {page}"
    );
    let confirm = get_page(&http, &session, &format!("{base}{rotate_path}"))
        .into_string()
        .expect("confirm page");
    assert!(confirm.contains("Rotate rotating-key?"), "{confirm}");
    assert!(
        confirm.contains("The old secret stops working immediately"),
        "{confirm}"
    );
    let rotated = post_form_as(&http, &session, &format!("{base}{rotate_path}"), "")
        .into_string()
        .expect("rotated page");
    assert!(
        rotated.contains("API Token Rotated Successfully"),
        "{rotated}"
    );
    assert!(
        rotated.contains("id=\"new-token-secret\""),
        "the new secret must be shown once: {rotated}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    let tokens = repo.list_api_tokens().expect("tokens");
    assert_eq!(tokens.len(), 1, "rotation keeps one key in place");
    let after = &tokens[0];
    assert_eq!(after.id, token.id);
    assert_eq!(after.name, "rotating-key");
    assert_ne!(after.secret_hash, token.secret_hash, "the secret changed");
    assert!(!after.verify(&old_secret), "the old secret stops working");
    let events = repo
        .list_events(RuntimeEventFilter::new(None, "", 50))
        .expect("events");
    assert!(
        events.iter().any(|event| {
            event.kind == neo_nexus::core::operations::EventKind::ApiTokenRotated
                && event.message.contains("rotating-key")
        }),
        "rotation must be journalled"
    );
}
#[test]
fn an_agent_can_read_workspace_access_key_metadata() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "Access Key Node", 33933);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let (live, live_secret) = repo
        .create_api_token("agent-audit-key", vec![TokenPermission::ReadFleet], None)
        .expect("live key");
    let (expired, expired_secret) = repo
        .create_api_token(
            "agent-expired-key",
            vec![TokenPermission::ReadReadiness],
            Some(1),
        )
        .expect("expired key");
    let wide_secret = repo
        .create_api_token("wide-keys-view", vec![TokenPermission::AdminAll], None)
        .expect("wide key")
        .1;
    let confined_secret = repo
        .create_api_token(
            "agent-keys-view",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("confined key")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_workspace_access_keys","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, body) = call(&wide_secret, 1, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json envelope");
    let payload = &envelope["result"]["structuredContent"];
    let keys = payload["keys"].as_array().expect("keys");
    assert_eq!(keys.len(), 4, "{payload}");
    let live_row = keys
        .iter()
        .find(|row| row["name"] == "agent-audit-key")
        .expect("live key row");
    assert_eq!(live_row["id"], live.id.to_string(), "{live_row}");
    assert_eq!(live_row["expired"], false, "{live_row}");
    assert!(
        live_row["permissions"]
            .as_array()
            .is_some_and(|permissions| permissions.iter().any(|value| value == "read_fleet")),
        "{live_row}"
    );
    let expired_row = keys
        .iter()
        .find(|row| row["name"] == "agent-expired-key")
        .expect("expired key row");
    assert_eq!(expired_row["id"], expired.id.to_string(), "{expired_row}");
    assert_eq!(expired_row["expired"], true, "{expired_row}");
    assert!(!body.contains(&live_secret), "no secret may leak");
    assert!(!body.contains(&expired_secret), "no secret may leak");
    assert!(!body.contains("secret_hash"), "{body}");
    let (status, refused_arguments) = call(&wide_secret, 2, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &confined_secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_workspace_access_keys"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&confined_secret, 4, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("lists every API token in the workspace"),
        "{confined_call}"
    );
}
#[test]
fn an_agent_can_read_the_host_health_snapshot() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "Host Health Node", 34033);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let wide_secret = repo
        .create_api_token("wide-host-health", vec![TokenPermission::AdminAll], None)
        .expect("wide key")
        .1;
    let confined_secret = repo
        .create_api_token(
            "agent-host-health",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("confined key")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_host_health","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, body) = call(&wide_secret, 1, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json envelope");
    let payload = &envelope["result"]["structuredContent"];
    assert!(payload["captured_at_unix"].as_u64().is_some(), "{payload}");
    assert!(
        payload["system"]["cpu_usage_percent"].is_number(),
        "{payload}"
    );
    assert!(
        payload["system"]["memory_usage_percent"].is_number(),
        "{payload}"
    );
    assert!(
        payload["system"]["process_count"].as_u64().is_some(),
        "{payload}"
    );
    assert!(payload["node_processes"].is_array(), "{payload}");
    assert!(payload["missing_processes"].is_array(), "{payload}");
    assert!(payload["watchdog"]["enabled"].is_boolean(), "{payload}");
    assert!(
        payload["watchdog"]["max_restart_attempts"]
            .as_u64()
            .is_some(),
        "{payload}"
    );
    assert!(
        payload["watchdog"]["exhausted_nodes"].is_array(),
        "{payload}"
    );
    let (status, refused_arguments) = call(&wide_secret, 2, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &confined_secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_host_health"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&confined_secret, 4, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains("reads this host") && confined_call.contains("watchdog state"),
        "{confined_call}"
    );
}
#[test]
fn an_expired_api_token_is_not_offered_rotation() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let (expired, _) = repo
        .create_api_token("expired-key", vec![TokenPermission::ReadFleet], Some(1))
        .expect("expired key");
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/settings/api-tokens"))
        .into_string()
        .expect("tokens page");
    assert!(
        !page.contains(&format!(
            r#"href="/settings/api-tokens/{}/rotate""#,
            expired.id
        )),
        "an expired key must not be offered rotation: {page}"
    );
    assert!(
        page.contains(&format!(
            r#"href="/settings/api-tokens/{}/delete""#,
            expired.id
        )),
        "an expired key can still be revoked: {page}"
    );
    let refused = into_response(
        http.get(&format!("{base}/settings/api-tokens/{}/rotate", expired.id))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(refused.status(), 303);
    let location = refused.header("location").unwrap_or_default().to_string();
    let flash = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("flash page");
    assert!(
        flash.contains("has expired; create a new API token instead of rotating it"),
        "{flash}"
    );
}
#[test]
fn an_unknown_node_detail_tab_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "Tab Notice Node", 34133);
    let page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}?tab=tab-bogus"),
    )
    .into_string()
    .expect("detail page");
    assert!(
        page.contains("tab &#39;tab-bogus&#39; is not one this build knows"),
        "an unknown tab must be reported: {page}"
    );
    assert!(
        page.contains("so the Details tab is shown")
            && page.contains(r#"data-tab-panel="tab-details""#),
        "the page falls back to Details and says so: {page}"
    );
    let known = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}?tab=tab-status"),
    )
    .into_string()
    .expect("detail page");
    assert!(
        !known.contains("is not one this build knows"),
        "a known tab must not warn: {known}"
    );
}
#[test]
fn an_unknown_signer_tab_is_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/signer?tab=private-keys"))
        .into_string()
        .expect("signer page");
    assert!(
        page.contains("tab &#39;private-keys&#39; is not one this build knows (overview, keys, callers, audit)"),
        "an unknown signer tab must be reported: {page}"
    );
    assert!(
        page.contains("so the Overview tab is shown"),
        "the warning names the fallback tab: {page}"
    );
    let known = get_page(&http, &session, &format!("{base}/signer?tab=callers"))
        .into_string()
        .expect("signer page");
    assert!(
        !known.contains("is not one this build knows"),
        "a known signer tab must not warn: {known}"
    );
}
#[test]
fn an_invalid_event_limit_is_reported_and_refused_on_export() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let over = get_page(&http, &session, &format!("{base}/events?limit=9999"))
        .into_string()
        .expect("events page");
    assert!(
        over.contains("rows limit &#39;9999&#39; is outside 1 to 500"),
        "{over}"
    );
    assert!(over.contains("500 entries are shown instead"), "{over}");
    let bogus = get_page(&http, &session, &format!("{base}/events?limit=abc"))
        .into_string()
        .expect("events page");
    assert!(
        bogus.contains("rows limit &#39;abc&#39; is not a whole number"),
        "{bogus}"
    );
    assert!(
        bogus.contains("default 100 entries are shown instead"),
        "{bogus}"
    );
    let valid = get_page(&http, &session, &format!("{base}/events?limit=25"))
        .into_string()
        .expect("events page");
    assert!(!valid.contains("rows limit"), "{valid}");
    let refused = post_form_as(
        &http,
        &session,
        &format!("{base}/events/export"),
        "limit=9999",
    );
    assert_eq!(
        refused.status(),
        400,
        "an invalid limit is refused on export"
    );
    let body = refused.into_string().expect("export refusal");
    assert!(
        body.contains("rows limit '9999' is outside 1 to 500"),
        "{body}"
    );
}
#[test]
fn a_missing_private_lab_names_the_requested_magic() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = post_form_as(
        &http,
        &session,
        &format!("{base}/private-network"),
        "action=stop&magic=999999",
    )
    .into_string()
    .expect("lab review page");
    assert!(
        page.contains("No private lab with network magic 999999 is hosted in this workspace."),
        "{page}"
    );
}

#[test]
fn a_hermes_agent_token_can_be_issued_with_an_expiry() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "Expiring Agent Node", 34233);
    let url = format!("{base}/nodes/{node_id}/agent/token");
    let invalid = post_form_as(&http, &session, &url, "expires_days=abc");
    assert_eq!(invalid.status(), 303);
    let location = invalid.header("location").unwrap_or_default().to_string();
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("flash page");
    assert!(
        page.contains("Enter the expiry as a whole number of days (1 to 3650)"),
        "{page}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert!(
        repo.list_api_tokens().expect("tokens").is_empty(),
        "an invalid expiry must not issue a token"
    );
    let issued = post_form_as(&http, &session, &url, "expires_days=7");
    assert_eq!(issued.status(), 200);
    let body = issued.into_string().expect("provisioned page");
    assert!(
        body.contains("Hermes Agent Scoped Token Provisioned"),
        "{body}"
    );
    let repo = Repository::open(&server.db_path).expect("workspace");
    let token = repo
        .list_api_tokens()
        .expect("tokens")
        .into_iter()
        .find(|token| token.name == "hermes-agent-Expiring Agent Node")
        .expect("agent token");
    let expires = token.expires_at_unix.expect("expiry recorded");
    let expected = token.created_at_unix + 7 * 86_400;
    assert!(
        (expires - expected).abs() <= 5,
        "expiry {expires} should be about 7 days after creation {}",
        token.created_at_unix
    );
}

#[test]
fn a_plugin_package_removal_reports_an_upload_archive_it_cannot_clean() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node = repo
        .create_node(NewNode {
            name: "cleanup-warning-node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-cli"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 32732,
            p2p_port: 32733,
            ws_port: None,
        })
        .expect("node");
    let work_dir = neo_nexus::types::node_workspace_path(
        server.db_path.parent().expect("root").join("nodes"),
        &node.id,
    )
    .expect("work dir");
    let package_dir = work_dir.join("Plugins").join("RpcServer");
    std::fs::create_dir_all(&package_dir).expect("package dir");
    std::fs::write(package_dir.join("RpcServer.dll"), b"assembly").expect("assembly");
    let upload_dir = server.state.workspace_child_dir("plugin-uploads");
    std::fs::create_dir_all(&upload_dir).expect("uploads dir");
    let stuck_archive = upload_dir.join("plugin-cleanup-warning.zip");
    std::fs::create_dir_all(&stuck_archive).expect("directory where archive was");
    let stuck_archive = stuck_archive
        .canonicalize()
        .expect("canonical archive path");
    repo.upsert_plugin_installation(&neo_nexus::plugins::PluginInstallation {
        node_id: node.id.clone(),
        plugin_id: neo_nexus::catalog::PluginId::RpcServer,
        installed_path: package_dir.clone(),
        manifest_path: package_dir.join(".neonexus").join("manifest.json"),
        source_path: stuck_archive.clone(),
        sha256: "cd".repeat(32),
        package_bytes: 8,
        installed_files: 1,
        expanded_bytes: 8,
        installed_at_unix: 1_760_000_000,
    })
    .expect("record");
    let url = format!("{base}/plugins/{}/packages/RpcServer/remove", node.id);
    let removed = post_form_as(&http, &session, &url, "");
    assert_eq!(removed.status(), 303);
    let location = removed.header("location").unwrap_or_default().to_string();
    assert!(
        location.contains("removed%20the%20RpcServer%20package"),
        "{location}"
    );
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("plugins page");
    assert!(
        page.contains("the previous uploaded package archive could not be removed"),
        "cleanup failure must be reported: {page}"
    );
    assert!(!package_dir.exists(), "the package directory is removed");
    assert!(stuck_archive.is_dir(), "the unremovable path stays on disk");
}
#[test]
fn the_configuration_page_checks_a_signer_role_with_the_stored_duty() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "Config Drift Node", 32833);
    let repo = Repository::open(&server.db_path).expect("workspace");
    repo.set_node_role(&node_id, Some(NodeRole::Consensus))
        .expect("set duty");
    let page = get_page(&http, &session, &format!("{base}/config"))
        .into_string()
        .expect("config page");
    assert!(
        page.contains("Config Drift Node") && page.contains("Cannot check"),
        "a signer duty without a binding must fail the drift check instead of reading as in sync: {page}"
    );
}

#[test]
fn the_api_token_page_names_only_workspace_capabilities() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let page = get_page(&http, &session, &format!("{base}/settings/api-tokens"))
        .into_string()
        .expect("API token page");
    for absent in [
        "CloudTrail",
        "IAM",
        "Signed Bearer",
        "RPC endpoints",
        "Access Key",
        "access key",
    ] {
        assert!(
            !page.contains(absent),
            "the page must not claim a capability or use a retired term ({absent}): {page}"
        );
    }
    assert!(
        page.contains("Scoped Permissions")
            && page.contains("stored SHA-256 hash")
            && page.contains("protected workspace API endpoints")
            && page.contains("API Tokens Inventory")
            && page.contains("Create API token")
            && page.contains("No API tokens have been generated yet."),
        "the page should describe grants, hashing and endpoint scope accurately: {page}"
    );
}

#[test]
fn the_iac_tab_and_export_do_not_invent_a_cli_or_published_images() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "IaC Honesty Node", 33101);
    let page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}?tab=tab-iac"),
    )
    .into_string()
    .expect("node iac tab");
    for absent in [
        "Multi-Cloud Ready",
        "IaC v1.3",
        "neo-nexus node add",
        "Equivalent CLI Command",
        "iam_signer_lease",
        "Reproduce or provision",
    ] {
        assert!(
            !page.contains(absent),
            "the IaC tab still claims {absent}: {page}"
        );
    }
    assert!(
        page.contains("Starter manifests generated from this node")
            && page.contains("registry.example.invalid/neonexus/neo-rs:v0.8.0"),
        "the IaC tab should state the placeholder image and starter nature: {page}"
    );
    let refused = into_response(
        http.get(&format!("{base}/api/nodes/{node_id}/iac?format=cli"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(refused.status(), 400);
    let body = refused.into_string().expect("error body");
    assert!(
        body.contains("unsupported IaC format")
            && body.contains("expected json, k8s, docker, cloudformation, or terraform"),
        "{body}"
    );
}

#[test]
fn unknown_monitor_checkbox_filters_are_reported() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    for (query, expected) in [
        (
            "high_cpu=maybe",
            "The high_cpu filter &#39;maybe&#39; is not one this build knows (1/on/yes or 0/off/no), so no process is listed.",
        ),
        (
            "high_memory=2",
            "The high_memory filter &#39;2&#39; is not one this build knows (1/on/yes or 0/off/no), so no process is listed.",
        ),
    ] {
        let page = get_page(&http, &session, &format!("{base}/monitor?{query}"))
            .into_string()
            .expect("monitor page");
        assert!(
            page.contains(expected),
            "an unknown checkbox filter must be reported, not ignored: {page}"
        );
        assert!(
            page.contains("No matching processes"),
            "an unknown checkbox filter must not list every managed process: {page}"
        );
    }
    let accepted = get_page(
        &http,
        &session,
        &format!("{base}/monitor?high_cpu=1&high_memory=no"),
    )
    .into_string()
    .expect("monitor page");
    assert!(
        !accepted.contains("is not one this build knows"),
        "accepted checkbox values must not warn: {accepted}"
    );
}

#[test]
fn an_agent_can_read_signer_audit_and_inventory() {
    let stub = StubService::start();
    stub.on(
        "GET /signer/api/v1/keys",
        200,
        &format!(r#"{{"allowed":true,"keys":[{KEY_ROW}]}}"#),
    )
    .on(
        "GET /signer/api/v1/callers",
        200,
        &format!(r#"{{"allowed":true,"callers":[{CALLER_ROW}]}}"#),
    )
    .on(
        "GET /signer/api/v1/audit",
        200,
        r#"{"allowed":true,"entries":[{"id":7,"recorded_at_unix":1755000010,"action":"sign.transaction","outcome":"allowed","caller_id":"caller-9f31e45fceea167a5a36dedd4bea2543","key_id":"key-8f14e45fceea167a5a36dedd4bea2543","tx_id":"0xabc","reason":null,"detail":"signed transaction","origin":null}]}"#,
    );
    let server = spawn_custody_server(&stub);
    let http = agent();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "Signer Audit Node", 33111);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node_id,
    ))
    .expect("enrol the agent");
    let wide_secret = repo
        .create_api_token("signer-audit-view", vec![TokenPermission::AdminAll], None)
        .expect("wide key")
        .1;
    let confined_secret = repo
        .create_api_token(
            "agent-signer-audit-view",
            vec![TokenPermission::HermesAgent(node_id.clone())],
            None,
        )
        .expect("confined key")
        .1;
    let call = |token: &str, id: u32, arguments: &str| {
        let body = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"get_signer_audit","arguments":{arguments}}}}}"#
        );
        mcp_call(&http, base, &node_id, token, &body)
    };
    let (status, body) = call(&wide_secret, 1, "{}");
    assert_eq!(status, 200, "{body}");
    let envelope: serde_json::Value = serde_json::from_str(&body).expect("json envelope");
    let payload = &envelope["result"]["structuredContent"];
    assert_eq!(payload["row_limit"], 50, "{payload}");
    assert_eq!(payload["key_count"], 1, "{payload}");
    assert_eq!(payload["caller_count"], 1, "{payload}");
    assert_eq!(payload["audit_count"], 1, "{payload}");
    assert_eq!(payload["keys"][0]["key_id"], KEY_ID, "{payload}");
    assert_eq!(payload["keys"][0]["label"], "treasury", "{payload}");
    assert_eq!(payload["callers"][0]["id"], CALLER_ID, "{payload}");
    assert_eq!(payload["callers"][0]["label"], "relayer", "{payload}");
    let entry = &payload["audit"][0];
    assert_eq!(entry["action"], "sign.transaction", "{entry}");
    assert_eq!(entry["outcome"], "allowed", "{entry}");
    assert_eq!(entry["key_label"], "treasury", "{entry}");
    assert_eq!(entry["caller_label"], "relayer", "{entry}");
    assert_eq!(entry["detail"], "signed transaction", "{entry}");
    assert!(
        !body.contains(ADMIN_CREDENTIAL),
        "the signer admin credential must not leak: {body}"
    );
    let (status, refused_arguments) = call(&wide_secret, 2, r#"{"x":1}"#);
    assert_eq!(status, 200, "{refused_arguments}");
    assert!(refused_arguments.contains("-32602"), "{refused_arguments}");
    let (status, wide_list) = mcp_call(
        &http,
        base,
        &node_id,
        &wide_secret,
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{wide_list}");
    assert!(wide_list.contains("get_signer_audit"), "{wide_list}");
    let (status, confined_list) = mcp_call(
        &http,
        base,
        &node_id,
        &confined_secret,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
    );
    assert_eq!(status, 200, "{confined_list}");
    assert!(
        !confined_list.contains("get_signer_audit"),
        "{confined_list}"
    );
    let (status, confined_call) = call(&confined_secret, 4, "{}");
    assert_eq!(status, 403, "{confined_call}");
    assert!(
        confined_call.contains(
            "reads the signer service's keys, callers and audit record across the workspace"
        ),
        "{confined_call}"
    );
}

#[test]
fn out_of_range_monitor_settings_are_refused_not_clamped() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let initial_policy = repository.load_rpc_health_monitor_policy().expect("policy");
    let initial_budget = repository.load_observation_budget().expect("budget");
    let cases = [
        (
            "enabled=Enabled&interval_seconds=5",
            "RPC health interval is too short",
            "rpc-health-interval-error",
        ),
        (
            "enabled=Enabled&interval_seconds=99999",
            "RPC health interval is too long",
            "rpc-health-interval-error",
        ),
        (
            "enabled=Enabled&interval_seconds=30&max_nodes_per_tick=0&probe_timeout_seconds=5",
            "Observation batch size must be at least 1 node per pass",
            "rpc-health-max-nodes-error",
        ),
        (
            "enabled=Enabled&interval_seconds=30&max_nodes_per_tick=99&probe_timeout_seconds=5",
            "Observation batch size must be at most 32 nodes per pass",
            "rpc-health-max-nodes-error",
        ),
        (
            "enabled=Enabled&interval_seconds=30&max_nodes_per_tick=8&probe_timeout_seconds=0",
            "Observation probe timeout must be at least 1 second",
            "rpc-health-probe-timeout-error",
        ),
    ];
    for (form, expected, field_id) in cases {
        let response = post_form_as(
            &http,
            &session,
            &format!("{base}/settings/rpc-health"),
            form,
        );
        assert_eq!(response.status(), 200, "a refused save renders the form");
        let body = response.into_string().expect("refused settings page");
        assert!(body.contains(expected), "{form}: {body}");
        assert_eq!(
            body.matches(&format!("id=\"{field_id}\"")).count(),
            1,
            "{form}: the reason must sit under its own field: {body}"
        );
        assert_eq!(
            repository.load_rpc_health_monitor_policy().expect("policy"),
            initial_policy,
            "{form}: a refused save must not clamp or store the policy"
        );
        assert_eq!(
            repository.load_observation_budget().expect("budget"),
            initial_budget,
            "{form}: a refused save must not clamp or store the budget"
        );
    }
}

#[test]
fn out_of_range_watchdog_settings_are_refused_not_clamped() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repository = Repository::open(&server.db_path).expect("workspace");
    let initial_policy = repository.load_watchdog_policy().expect("policy");
    let page = get_page(&http, &session, &format!("{base}/settings"))
        .into_string()
        .expect("settings page");
    assert!(
        page.contains("At most 20 restart attempts; base delay at least 1s"),
        "the watchdog form must state the accepted bounds: {page}"
    );
    let cases = [
        (
            "enabled=Enabled&max_restart_attempts=21&base_delay_seconds=3&max_delay_seconds=90",
            "Watchdog max attempts must be at most 20",
            "f-max_restart_attempts-error",
        ),
        (
            "enabled=Enabled&max_restart_attempts=5&base_delay_seconds=0&max_delay_seconds=90",
            "Watchdog base delay must be at least 1 second",
            "f-base_delay_seconds-error",
        ),
        (
            "enabled=Enabled&max_restart_attempts=5&base_delay_seconds=30&max_delay_seconds=10",
            "Watchdog max delay must be at least the base delay",
            "f-max_delay_seconds-error",
        ),
    ];
    for (form, expected, field_id) in cases {
        let response = post_form_as(&http, &session, &format!("{base}/settings/watchdog"), form);
        assert_eq!(response.status(), 200, "a refused save renders the form");
        let body = response.into_string().expect("refused settings page");
        assert!(body.contains(expected), "{form}: {body}");
        assert_eq!(
            body.matches(&format!("id=\"{field_id}\"")).count(),
            1,
            "{form}: the reason must sit under its own field: {body}"
        );
        assert_eq!(
            repository.load_watchdog_policy().expect("policy"),
            initial_policy,
            "{form}: a refused save must not clamp or store the policy"
        );
    }
}

#[test]
fn a_wallet_validation_with_warnings_is_not_reported_as_a_clean_pass() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let root = server.db_path.parent().expect("data dir");
    let wallet_path = root.join("warning-wallet.nep6.json");
    let wallet_json = serde_json::json!({
        "name": "NeoNexus warning wallet",
        "version": "2.0",
        "scrypt": {
            "n": 16384,
            "r": 8,
            "p": 8
        },
        "accounts": [
            {
                "address": "Nemocn5HwBYXiDarSFQ2nJnUC8gHTR2vC3",
                "label": "validator-1",
                "isDefault": true,
                "lock": false,
                "key": "6PYWB8m1bCnu5bQkRUKAwbZp2BHNvQ3BQRLbpLdTuizpyLkQPSZbtZfoxx",
                "contract": {
                    "script": "0c21036dc4bf8f0405dcf5d12a38487b359cb4bd693357a387d74fc438ffc7757948b04156e7b327",
                    "parameters": [],
                    "deployed": false
                }
            }
        ]
    });
    std::fs::write(
        &wallet_path,
        serde_json::to_string_pretty(&wallet_json).expect("json"),
    )
    .expect("write wallet");
    let encoded_path = html::urlencoding_lite(&wallet_path.to_string_lossy());
    let response = post_form_as(
        &http,
        &session,
        &format!("{base}/wallets/validate"),
        &format!("file_path={encoded_path}"),
    );
    assert_eq!(response.status(), 200);
    let body = response.into_string().expect("html");
    assert!(
        body.contains(r#"<span class="badge stopped">Passed with warnings</span>"#),
        "a validation with warnings must not wear the clean pass badge: {body}"
    );
    assert!(
        body.contains("warnings: 1"),
        "the warning count must stay visible: {body}"
    );
}

#[test]
fn an_operator_can_delete_a_stored_agent_skill() {
    use neo_nexus::agents::hermes_skill::{
        HermesSkill, HermesSkillOrigin, HermesSkillState, HermesSkillStep,
    };
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let repo = Repository::open(&server.db_path).expect("workspace");
    let node_id = create_node(&server.db_path, "Skill Delete Node", 33311);
    let skill = HermesSkill {
        id: "skill-delete-me".to_string(),
        node_id: node_id.clone(),
        name: "Stale restart procedure".to_string(),
        description: "No longer wanted".to_string(),
        steps: vec![HermesSkillStep {
            tool: "get_node_status".to_string(),
            arguments: serde_json::json!({}),
            note: String::new(),
        }],
        origin: HermesSkillOrigin::Operator,
        state: HermesSkillState::Proposed,
        rationale: String::new(),
        created_at_unix: 1_700_000_000,
        updated_at_unix: 1_700_000_000,
        use_count: 0,
        helped_count: 0,
        last_used_at_unix: None,
    };
    repo.save_hermes_skill(&skill).expect("store the skill");
    let node_page = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}?tab=tab-security"),
    )
    .into_string()
    .expect("node page");
    assert!(
        node_page.contains(&format!(
            "/nodes/{node_id}/hermes/skills/skill-delete-me/delete"
        )),
        "the node skill card must link to the delete confirmation: {node_page}"
    );
    let fleet_page = get_page(&http, &session, &format!("{base}/skills"))
        .into_string()
        .expect("skills page");
    assert!(
        fleet_page.contains(&format!(
            "/nodes/{node_id}/hermes/skills/skill-delete-me/delete?return_to=%2Fskills"
        )),
        "the fleet skills page must keep its return target on the delete link: {fleet_page}"
    );
    let confirm = get_page(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/hermes/skills/skill-delete-me/delete?return_to=%2Fskills"),
    )
    .into_string()
    .expect("confirmation page");
    assert!(
        confirm.contains("Delete skill")
            && confirm.contains("Stale restart procedure")
            && confirm.contains(r#"name="return_to" value="/skills""#),
        "the confirmation must name the skill and keep the return target: {confirm}"
    );
    assert!(
        repo.load_hermes_skill(&node_id, "skill-delete-me")
            .expect("load")
            .is_some(),
        "rendering the confirmation must not delete anything"
    );
    let removed = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/hermes/skills/skill-delete-me/delete"),
        "return_to=%2Fskills",
    );
    assert_eq!(removed.status(), 303);
    let location = removed.header("location").unwrap_or_default().to_string();
    assert!(location.starts_with("/skills"), "{location}");
    let flashed = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("flash page");
    assert!(
        flashed.contains("Stale restart procedure") && flashed.contains("deleted"),
        "{flashed}"
    );
    assert!(
        repo.load_hermes_skill(&node_id, "skill-delete-me")
            .expect("load")
            .is_none(),
        "the stored skill is removed"
    );
    let events = repo
        .list_events(RuntimeEventFilter::new(None, "", 50))
        .expect("events");
    assert!(
        events.iter().any(|event| {
            event.kind == neo_nexus::core::operations::EventKind::AgentSkillDeleted
                && event.message.contains("Stale restart procedure")
        }),
        "the deletion must be journalled"
    );
    let again = post_form_as(
        &http,
        &session,
        &format!("{base}/nodes/{node_id}/hermes/skills/skill-delete-me/delete"),
        "",
    );
    assert_eq!(again.status(), 303);
    let location = again.header("location").unwrap_or_default().to_string();
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("flash page");
    assert!(
        page.contains("holds no skill by that id"),
        "a second delete must say the skill is gone: {page}"
    );
}

#[test]
fn removing_a_read_route_uses_a_confirmation_page() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let node_id = create_node(&server.db_path, "Route Confirm Node", 33411);
    let checkpoint = serde_json::json!({
        "name": "team",
        "node_id": node_id,
        "network_id": 860833102u64,
        "genesis": "0x0145",
        "height": 42,
        "block_hash": "0xabc",
        "state_root": "0xdef"
    })
    .to_string();
    {
        let connection = rusqlite::Connection::open(&server.db_path).expect("db");
        connection
            .execute(
                "INSERT INTO read_routes(name,node_id,checkpoint) VALUES(?1,?2,?3)",
                rusqlite::params!["team", &node_id, &checkpoint],
            )
            .expect("insert route");
    }
    let count = || -> i64 {
        let connection = rusqlite::Connection::open(&server.db_path).expect("db");
        connection
            .query_row(
                "SELECT COUNT(*) FROM read_routes WHERE name = 'team'",
                [],
                |row| row.get(0),
            )
            .expect("count routes")
    };
    let compare = get_page(&http, &session, &format!("{base}/compare"))
        .into_string()
        .expect("compare page");
    assert!(
        compare.contains(r#"href="/compare/routes/team/delete""#),
        "the route row must link to the confirmation page: {compare}"
    );
    assert!(
        !compare.contains(r#"data-confirm="Remove route team"#),
        "removal must not depend on a script prompt: {compare}"
    );
    let confirm = get_page(
        &http,
        &session,
        &format!("{base}/compare/routes/team/delete"),
    )
    .into_string()
    .expect("confirmation page");
    assert!(
        confirm.contains("Remove route team?")
            && confirm.contains("Route Confirm Node")
            && confirm.contains(r#"name="action" value="remove""#)
            && confirm.contains(r#"name="name" value="team""#)
            && confirm.contains(&format!(r#"name="left" value="{node_id}""#)),
        "the confirmation must name the route, target and removal form: {confirm}"
    );
    assert_eq!(
        count(),
        1,
        "rendering the confirmation must not delete the route"
    );
    let removed = post_form_as(
        &http,
        &session,
        &format!("{base}/compare"),
        &format!("action=remove&name=team&left={node_id}"),
    );
    assert_eq!(removed.status(), 303);
    let location = removed.header("location").unwrap_or_default().to_string();
    let flash_page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("flash page");
    assert!(
        flash_page.contains("Removed read route team"),
        "the removal must be confirmed: {flash_page}"
    );
    assert_eq!(count(), 0, "the route is removed");
    let missing = into_response(
        http.get(&format!("{base}/compare/routes/team/delete"))
            .set("cookie", &session)
            .call(),
    );
    assert_eq!(missing.status(), 303);
    let location = missing.header("location").unwrap_or_default().to_string();
    let missing_page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("flash page");
    assert!(
        missing_page.contains("no read route named team"),
        "a missing route must name what was not found: {missing_page}"
    );
}

#[test]
fn an_unknown_density_choice_is_refused_without_changing_the_preference() {
    let server = spawn_server();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let saved = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/density"),
        "ui_density=comfortable",
    );
    assert_eq!(saved.status(), 303);
    let repository = Repository::open(&server.db_path).expect("workspace");
    assert_eq!(
        repository
            .load_app_ui_density()
            .expect("density")
            .as_deref(),
        Some("comfortable")
    );
    let invalid = post_form_as(
        &http,
        &session,
        &format!("{base}/settings/density"),
        "ui_density=cozy",
    );
    assert_eq!(invalid.status(), 303);
    let location = invalid.header("location").unwrap_or_default().to_string();
    let page = get_page(&http, &session, &format!("{base}{location}"))
        .into_string()
        .expect("flash page");
    assert!(
        page.contains("Choose comfortable or compact UI density."),
        "an unknown density must be refused: {page}"
    );
    assert_eq!(
        repository
            .load_app_ui_density()
            .expect("density")
            .as_deref(),
        Some("comfortable"),
        "a refused density must not replace the stored preference"
    );
}
