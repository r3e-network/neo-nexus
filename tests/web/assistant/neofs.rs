use super::*;
use std::fs;
const ADDRESS: &str = "NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v";

#[test]
fn neofs_background_assessment_only_sends_metrics_and_records_advice() {
    const CHILD: &str = "NEONEXUS_TEST_FS_INCIDENT";
    if let Ok(port) = std::env::var(CHILD) {
        let server = spawn_server();
        let chat = Chat::patient(&server, "");
        act(
            &chat,
            &format!("添加 NeoFS 监控 private-store storage {port}"),
        );
        let repo = Repository::open(&server.db_path).unwrap();
        let _engine = neo_nexus::supervision::Engine::start(server.state.engine_state()).unwrap();
        assert!(wait_until(Duration::from_secs(12), || repo
            .list_recent_events(20)
            .unwrap()
            .iter()
            .any(|e| e.kind
                == neo_nexus::events::EventKind::AgentAssessment
                && e.message.contains("副本策略")
                && e.message.contains("诊断 NeoFS private-store"))));
        assert!(server.state.supervisor().managed_node_ids().is_empty());
        return;
    }
    let host = spawn_server();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let requests = calls.clone();
    let app = axum::Router::new()
        .route("/metrics", axum::routing::get(|| async {
            "ignored_metric 299\nneofs_node_state_epoch 123\nneofs_node_state_health 2\nneofs_node_state_policer_consistency_state 0\n"
        }))
        .route("/v1/chat/completions", axum::routing::post(move |axum::Json(req): axum::Json<serde_json::Value>| {
            requests.lock().unwrap().push(req);
            async { axum::Json(serde_json::json!({"choices":[{"message":{"content":r#"["replicas","epoch"]"#}}]})) }
        }));
    let port = host
        ._runtime
        .block_on(async {
            let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = socket.local_addr().unwrap().port();
            tokio::spawn(async move { serve(socket, app).await.unwrap() });
            port
        })
        .to_string();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .env(CHILD, &port)
        .env("NEONEXUS_CHAT_PORT", &port)
        .env("NEONEXUS_CHAT_MODEL", "observer-fixture")
        .env("NEONEXUS_CHAT_OBSERVE", "1")
        .args([
            "--exact",
            "assistant::neofs::neofs_background_assessment_only_sends_metrics_and_records_advice",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    let input: serde_json::Value =
        serde_json::from_str(calls[0]["messages"][1]["content"].as_str().unwrap()).unwrap();
    assert_eq!(
        input,
        serde_json::json!({"service":"storage","health":"ready","epoch":123,"previous_high":null,"regressed":false,"consistent":false,"optimal":null})
    );
    assert!(!calls[0].to_string().contains("private-store"));
}

/// A metrics port owned by this process for the life of one test.
///
/// An ephemeral port released by one test can be handed to a parallel test
/// before the NeoFS service is started, and the launch then refuses the port
/// as occupied. A private range below the operating system's dynamic range,
/// handed out once per fixture, keeps these tests independent of each other.
fn test_metrics_listener() -> TcpListener {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(28_100);
    loop {
        let port = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(port < 28_250, "NeoFS test port range exhausted");
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", port)) {
            return listener;
        }
    }
}

fn register(server: &Server, chat: &Chat, source: &Path, name: &str, ir: bool) -> PathBuf {
    let metrics = test_metrics_listener();
    register_reserved(server, chat, source, name, ir, &metrics)
}

fn register_reserved(
    server: &Server,
    chat: &Chat,
    source: &Path,
    name: &str,
    ir: bool,
    metrics: &TcpListener,
) -> PathBuf {
    let port = metrics.local_addr().unwrap().port();
    let kind = if ir { "ir" } else { "storage" };
    let dir = server._home.path().join("neofs").join(name);
    fs::create_dir_all(&dir).unwrap();
    let stem = if ir { "neofs-ir" } else { "neofs-node" };
    let target = dir.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
    fs::copy(source, &target).unwrap();
    let hash = neo_nexus::snapshots::sha256_file(&target).unwrap().0;
    fs::write(
        dir.join("service.toml"),
        format!(
            "service='{kind}'\nbinary='{}'\nsha256='{hash}'\nauto_restart=true\n",
            target.display()
        ),
    )
    .unwrap();
    fs::write(
        dir.join("wallet.json"),
        serde_json::json!({"version":"1.0","name":"disposable","scrypt":{"n":16384,"r":8,"p":8},"accounts":[{
            "address":ADDRESS,"isDefault":true,"key":"6PYRs1PSxgTKGgoYnCfpMkb93WDTjmPgsneJgRWDxQL8D1RWjS6mAoMUxd",
            "contract":{"script":"DCEDHhhTL9R1TALzBB2cdc6zO4P/2BrHzk/ogsyxyYvFiW5BVuezJw==","parameters":[{"name":"signature","type":"Signature"}],"deployed":false}
        }]})
        .to_string(),
    )
    .unwrap();
    let wallet = if ir { "wallet:" } else { "node:\n  wallet:" };
    fs::write(dir.join("config.yaml"),format!("prometheus:\n  enabled: true\n  address: 127.0.0.1:{port}\n{wallet}\n    path: wallet.json\n    address: {ADDRESS}\n    password: fixture-config-password\n")).unwrap();
    let nonce = chat.propose(&format!("添加 NeoFS 监控 {name} {kind} {port}"));
    chat.confirm(&nonce);
    dir
}

fn act(chat: &Chat, command: &str) -> String {
    let nonce = chat.propose(command);
    let answer = chat.confirm(&nonce);
    assert!(!answer.contains("fixture-config-password"));
    answer
}

#[test]
fn neofs_chat_binds_approval_to_config_and_process_and_stops_with_missing_files() {
    let server = spawn_server();
    let chat = Chat::patient(&server, "");
    let other = Chat::patient(&server, "");
    let dir = register(
        &server,
        &chat,
        &stub_runtime::neofs_binary(),
        "store",
        false,
    );
    assert!(chat.ask("停止 NeoFS store").contains("不能控制外部服务"));
    let stale = chat.propose("启动 NeoFS store");
    let config = dir.join("config.yaml");
    let original = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{original}\n# changed\n")).unwrap();
    assert!(chat.confirm(&stale).contains("操作内容已变化"));
    assert!(!server.state.supervisor().is_managing("neofs:store"));
    fs::write(dir.join("invalid"), "").unwrap();
    assert!(act(&chat, "检查 NeoFS store").contains("拒绝配置"));
    fs::remove_file(dir.join("invalid")).unwrap();
    fs::write(dir.join("verbose"), "").unwrap();
    assert!(act(&chat, "启动 NeoFS store").contains("已启动 NeoFS store"));
    assert!(server.state.supervisor().is_managing("neofs:store"));
    let stale = other.propose("停止 NeoFS store");
    assert!(chat.ask("移除 NeoFS 监控 store").contains("请先停止托管"));
    // Registration can finish before the child is scheduled. Wait for the
    // final line so the redaction assertion exercises a real log entry.
    let log = server
        .db_path
        .parent()
        .unwrap()
        .join("logs/neofs-store.log");
    assert!(
        wait_until(Duration::from_secs(10), || {
            fs::read_to_string(&log).is_ok_and(|text| text.contains("password=fixture-secret-test"))
        }),
        "NeoFS fixture did not finish writing its startup log"
    );
    let logs = chat.ask("NeoFS 日志 store 30");
    assert!(logs.contains("fixture storage active"));
    assert!(!logs.contains("fixture-secret-test"));
    let diagnosis = chat.ask("诊断 NeoFS store");
    assert!(diagnosis.contains("无法读取有效指标") && diagnosis.contains("端口绑定冲突"));
    assert!(act(&chat, "restart neofs store").contains("已启动 NeoFS store"));
    assert!(other.confirm(&stale).contains("操作内容已变化"));
    fs::remove_file(&config).unwrap();
    assert!(act(&chat, "停止 NeoFS store").contains("已停止 NeoFS store"));
    assert!(!server.state.supervisor().is_managing("neofs:store"));
    let repo = Repository::open(&server.db_path).unwrap();
    assert!(repo
        .list_recent_events(40)
        .unwrap()
        .iter()
        .all(|e| !e.message.contains("fixture-config-password")
            && !e.message.contains("fixture-secret-test")));
}

#[test]
fn neofs_fixture_ports_stay_in_the_private_range_and_differ() {
    let first = test_metrics_listener();
    let second = test_metrics_listener();
    let a = first.local_addr().unwrap().port();
    let b = second.local_addr().unwrap().port();
    assert!((28_100..28_250).contains(&a), "{a}");
    assert!((28_100..28_250).contains(&b), "{b}");
    assert_ne!(a, b);
}

#[test]
fn neofs_inner_ring_rejects_a_watch_only_consensus_identity() {
    let server = spawn_server();
    let chat = Chat::patient(&server, "");
    let dir = register(
        &server,
        &chat,
        &stub_runtime::neofs_binary(),
        "ir-local",
        true,
    );
    let config = dir.join("config.yaml");
    let base = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!(
            "{base}fschain:
  consensus:
    magic: 123
    committee: [0283120f4c8c1fc1d792af5063d2def9da5fddc90bc1384de7fcfdda33c3860170]
    storage:
      type: inmemory
"
        ),
    )
    .unwrap();
    let path = dir.join("wallet.json");
    let mut wallet: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    wallet["accounts"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"label":"consensus","key":""}));
    fs::write(path, wallet.to_string()).unwrap();
    assert!(chat.ask("启动 NeoFS ir-local").contains("标签为 consensus"));
    assert!(server.state.supervisor().managed_node_ids().is_empty());
}

#[test]
fn neofs_auto_recovery_respects_operator_stop_and_drift() {
    let server = spawn_supervised_server();
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_watchdog_policy(RestartPolicy::new(
        3,
        Duration::from_secs(2),
        Duration::from_secs(2),
    ))
    .unwrap();
    let chat = Chat::patient(&server, "");
    let dir = register(
        &server,
        &chat,
        &stub_runtime::neofs_binary(),
        "store",
        false,
    );
    let event = |text: &str| {
        repo.list_recent_events(40)
            .unwrap()
            .iter()
            .any(|e| e.message.contains(text))
    };
    let crash = || fs::write(dir.join("crash"), "").unwrap();
    let started = act(&chat, "启动 NeoFS store");
    assert!(started.contains("已启动 NeoFS store"), "{started}");
    crash();
    assert!(wait_until(Duration::from_secs(16), || event(
        "自动恢复 · 已启动 NeoFS store"
    )));
    assert!(server.state.supervisor().is_managing("neofs:store"));
    crash();
    assert!(wait_until(Duration::from_secs(8), || !server
        .state
        .supervisor()
        .is_managing("neofs:store")));
    fs::write(dir.join("config.yaml"), "invalid: [").unwrap();
    assert!(wait_until(Duration::from_secs(10), || event(
        "已中止自动恢复"
    )));
    assert!(!server.state.supervisor().is_managing("neofs:store"));
}

#[test]
fn neofs_shutdown_leaves_external_services_alone_and_prevents_duplicate_wallets() {
    let server = spawn_server();
    let chat = Chat::patient(&server, "");
    let binary = stub_runtime::neofs_binary();
    register(&server, &chat, &binary, "store", false);
    let second = register(&server, &chat, &binary, "other", false);
    assert!(act(&chat, "启动 NeoFS store").contains("已启动 NeoFS store"));
    assert!(act(&chat, "启动 NeoFS other").contains("相同的钱包"));
    let wallet = second.join("wallet.json");
    let broken = fs::read_to_string(&wallet).unwrap().replace("MUxd", "MUxa");
    fs::write(wallet, broken).unwrap();
    assert!(chat.ask("检查 NeoFS other").contains("无效的密钥"));
    let external = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = external.local_addr().unwrap().port();
    act(&chat, &format!("添加 NeoFS 监控 external storage {port}"));
    server.state.engine_state().shutdown_owned().unwrap();
    assert!(server.state.supervisor().managed_node_ids().is_empty());
    assert!(std::net::TcpStream::connect(external.local_addr().unwrap()).is_ok());
    assert!(chat.ask("停止 NeoFS store").contains("不能控制外部服务"));
    let log = fs::read_to_string(server._home.path().join("logs/neofs-store.log")).unwrap();
    assert!(log.contains("stop-mode:"));
}

#[test]
fn neofs_crash_retries_have_a_finite_budget() {
    let server = spawn_supervised_server();
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_watchdog_policy(RestartPolicy::new(
        1,
        Duration::from_secs(1),
        Duration::from_secs(1),
    ))
    .unwrap();
    let chat = Chat::patient(&server, "");
    let dir = register(
        &server,
        &chat,
        &stub_runtime::neofs_binary(),
        "store",
        false,
    );
    let event = |text: &str| {
        repo.list_recent_events(40)
            .unwrap()
            .iter()
            .any(|e| e.message.contains(text))
    };
    act(&chat, "启动 NeoFS store");
    fs::write(dir.join("crash"), "").unwrap();
    assert!(wait_until(Duration::from_secs(15), || event(
        "自动恢复 · 已启动"
    )));
    fs::write(dir.join("crash"), "").unwrap();
    assert!(wait_until(Duration::from_secs(10), || event(
        "已达到 1 次重试上限"
    )));
    assert!(!server.state.supervisor().is_managing("neofs:store"));
}

#[test]
fn neofs_no_recovery_after_explicit_cancellation() {
    let server = spawn_supervised_server();
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_watchdog_policy(RestartPolicy::new(
        2,
        Duration::from_secs(4),
        Duration::from_secs(4),
    ))
    .unwrap();
    let chat = Chat::patient(&server, "");
    let dir = register(
        &server,
        &chat,
        &stub_runtime::neofs_binary(),
        "store",
        false,
    );
    act(&chat, "启动 NeoFS store");
    fs::write(dir.join("crash"), "").unwrap();
    assert!(wait_until(Duration::from_secs(8), || repo
        .list_recent_events(15)
        .unwrap()
        .iter()
        .any(|e| e.message.contains("次恢复"))));
    assert!(act(&chat, "停止 NeoFS store").contains("已取消 NeoFS store 的自动恢复"));
    assert!(chat.ask("NeoFS 状态").contains("仅监控"));
    assert!(!wait_until(Duration::from_secs(6), || server
        .state
        .supervisor()
        .is_managing("neofs:store")));
}

#[test]
#[ignore = "requires NEONEXUS_TEST_NEOFS with neofs-node, neofs-ir and upstream example node.yaml"]
fn live_neofs_profiles_check_native_binaries_without_starting_network_services() {
    let root = PathBuf::from(std::env::var_os("NEONEXUS_TEST_NEOFS").unwrap());
    let server = spawn_server();
    let mut chat = Chat::patient(&server, "");
    chat.http = AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(90))
        .build();
    let bin = |stem: &str| root.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
    let dir = register(&server, &chat, &bin("neofs-node"), "disk", false);
    let config = dir.join("config.yaml");
    let original = fs::read_to_string(&config).unwrap();
    let addr = original
        .lines()
        .find_map(|s| s.strip_prefix("  address: "))
        .unwrap();
    let sample = fs::read_to_string(root.join("node.yaml"))
        .unwrap()
        .replace("localhost:9191", addr)
        .replace("NcpJzXcSDrh5CCizf4K9Ro6w4t59J5LKzz", ADDRESS);
    fs::write(config, sample).unwrap();
    assert!(act(&chat, "检查 NeoFS disk").contains("存储节点原生配置检查通过"));
    let ir = register(&server, &chat, &bin("neofs-ir"), "inner", true);
    let path = ir.join("config.yaml");
    let base = fs::read_to_string(&path).unwrap();
    let remote = format!("{base}fschain:\n  endpoints: [ws://127.0.0.1:1/ws]\n");
    fs::write(&path, &remote).unwrap();
    assert!(chat.ask("检查 NeoFS inner").contains("fschain.validators"));
    fs::write(&path,format!("{remote}  validators: [0283120f4c8c1fc1d792af5063d2def9da5fddc90bc1384de7fcfdda33c3860170]\n")).unwrap();
    assert!(act(&chat, "检查 NeoFS inner").contains("IR 无独立配置检查"));
    assert!(server.state.supervisor().managed_node_ids().is_empty());
}

#[test]
#[ignore = "requires NEONEXUS_TEST_NEOFS with neofs-node and an isolated local workspace"]
fn live_storage_process_diagnoses_unreachable_chain_before_metrics() {
    live_unavailable_chain(false);
}

#[test]
#[ignore = "requires NEONEXUS_TEST_NEOFS with neofs-ir and a disposable local workspace"]
fn live_inner_ring_reports_health_while_waiting_for_chain() {
    live_unavailable_chain(true);
}

fn live_unavailable_chain(ir: bool) {
    #[cfg(windows)]
    neo_nexus::supervisor::configure_console_shutdown(PathBuf::from(env!(
        "CARGO_BIN_EXE_neo-nexus"
    )));
    let root = PathBuf::from(std::env::var_os("NEONEXUS_TEST_NEOFS").unwrap());
    let server = spawn_supervised_server();
    let mut chat = Chat::patient(&server, "");
    chat.http = AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(90))
        .build();
    let stem = if ir { "neofs-ir" } else { "neofs-node" };
    let source = root.join(format!("{stem}{}", std::env::consts::EXE_SUFFIX));
    // A closed ephemeral socket can be reused by a later fixture or an
    // outgoing HTTP connection. Keep all listeners distinct until launch.
    let chain = TcpListener::bind("127.0.0.1:0").unwrap();
    let grpc_socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let metrics = TcpListener::bind("127.0.0.1:0").unwrap();
    let dir = register_reserved(&server, &chat, &source, "local", ir, &metrics);
    let manifest = dir.join("service.toml");
    fs::write(
        &manifest,
        fs::read_to_string(&manifest)
            .unwrap()
            .replace("auto_restart=true", "auto_restart=false"),
    )
    .unwrap();
    let config = dir.join("config.yaml");
    let rpc = chain.local_addr().unwrap();
    let grpc = grpc_socket.local_addr().unwrap();
    let base = fs::read_to_string(&config)
        .unwrap()
        .replace("fixture-config-password", "correct horse battery staple");
    if ir {
        fs::write(
            &config,
            format!(
                "{base}
node:
  persistent_state:
    path: state
fschain:
  validators:
    - 0283120f4c8c1fc1d792af5063d2def9da5fddc90bc1384de7fcfdda33c3860170
  disable_autodeploy: true
  dial_timeout: 30s
  endpoints:
    - ws://{rpc}/ws
mainnet:
  enabled: false
"
            ),
        )
        .unwrap();
    } else {
        fs::write(
            &config,
            format!(
                "{base}  relay: true
  persistent_state:
    path: state
grpc:
  - endpoint: {grpc}
fschain:
  dial_timeout: 30s
  endpoints:
    - ws://{rpc}/ws
storage:
  shards:
    - metabase:
        path: data/meta
      blobstor:
        type: fstree
        path: data/blob
      writecache:
        enabled: false
"
            ),
        )
        .unwrap();
    }
    let last = |page: String| {
        page.split("assistant-answer\">")
            .last()
            .unwrap()
            .split("</pre>")
            .next()
            .unwrap()
            .to_string()
    };
    let nonce = chat.propose("启动 NeoFS local");
    drop(metrics);
    drop(grpc_socket);
    let started = last(chat.confirm(&nonce));
    assert!(!started.contains("correct horse") && !started.contains("fixture-config-password"));
    assert!(started.contains("已启动 NeoFS local"), "{started}");
    eprintln!("{started}");
    let running = server.state.supervisor().is_managing("neofs:local");
    let visible = ir
        && running
        && wait_until(Duration::from_secs(9), || {
            last(chat.ask("NeoFS 状态")).contains("epoch ")
        });
    let info = last(chat.ask("诊断 NeoFS local"));
    eprintln!("{info}");
    if ir && server.state.supervisor().is_managing("neofs:local") {
        let stopped = last(act(&chat, "停止 NeoFS local"));
        eprintln!("{stopped}");
        assert!(stopped.contains("已停止 NeoFS local"));
        if stopped.contains("forced") {
            assert!(server
                .state
                .engine_state()
                .repository
                .list_recent_events(20)
                .unwrap()
                .iter()
                .any(|e| e.message.contains("forced")
                    && e.severity == neo_nexus::events::EventSeverity::Warning));
        }
    }
    drop(chain);
    if !ir {
        assert!(wait_until(Duration::from_secs(10), || !server
            .state
            .supervisor()
            .is_managing("neofs:local")));
        let failure = last(chat.ask("诊断 NeoFS local"));
        eprintln!("{failure}");
        assert!(running && info.contains("无法读取有效指标") && failure.contains("链 RPC"));
    } else if !visible {
        let log = last(chat.ask("NeoFS 日志 local 8"));
        assert!(!log.contains("correct horse"));
        eprintln!("{log}");
    }
    if ir {
        assert!(visible && info.contains("尚未就绪"));
    }
    assert!(!server.state.supervisor().is_managing("neofs:local"));
}

#[test]
fn neofs_shutdown_names_an_unrecorded_shutdown_event() {
    let server = spawn_server();
    let chat = Chat::patient(&server, "");
    let binary = stub_runtime::neofs_binary();
    register(&server, &chat, &binary, "store", false);
    assert!(act(&chat, "启动 NeoFS store").contains("已启动 NeoFS store"));
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        )
        .expect("trigger");
    let error = server
        .state
        .engine_state()
        .shutdown_owned()
        .expect_err("a refused shutdown event is reported");
    let text = error.to_string();
    assert!(text.contains("neofs:store"), "{text}");
    assert!(
        text.contains("could not record the shutdown event"),
        "{text}"
    );
    assert!(text.contains("journal unavailable test"), "{text}");
    assert!(!server.state.supervisor().is_managing("neofs:store"));
}

#[test]
fn neofs_action_names_an_unrecorded_event_and_stops_write_one_entry() {
    let server = spawn_server();
    let chat = Chat::patient(&server, "");
    let binary = stub_runtime::neofs_binary();
    register(&server, &chat, &binary, "store", false);
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        )
        .expect("trigger");
    let started = act(&chat, "启动 NeoFS store");
    assert!(started.contains("已启动 NeoFS store"), "{started}");
    assert!(
        started.contains("journal entry could not be recorded")
            && started.contains("journal unavailable test"),
        "a started NeoFS service must name its missing journal entry: {started}"
    );
    assert!(server.state.supervisor().is_managing("neofs:store"));
    rusqlite::Connection::open(&server.db_path)
        .expect("sqlite")
        .execute_batch("DROP TRIGGER refuse_journal")
        .expect("drop trigger");
    let stopped = act(&chat, "停止 NeoFS store");
    assert!(stopped.contains("已停止 NeoFS store"), "{stopped}");
    let repo = Repository::open(&server.db_path).expect("workspace");
    assert_eq!(
        repo.list_recent_events(40)
            .expect("events")
            .iter()
            .filter(|event| event.message.contains("已停止 NeoFS store"))
            .count(),
        1,
        "stopping a NeoFS service records one stop entry, not two"
    );
}
