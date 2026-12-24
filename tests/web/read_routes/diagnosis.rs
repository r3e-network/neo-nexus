use super::*;

#[test]
fn agent_metadata_and_heartbeats_are_scoped_to_one_valid_node() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "guest-target", 22731);
    let other = create_node(&server.db_path, "guest-other", 22741);
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute(
        "UPDATE nodes SET status='unreadable',name=?1 WHERE id=?2",
        [&id, &other],
    )
    .unwrap();
    let http = patient_agent();
    let base = &server.base_url;
    let get = |id: &str| {
        into_response(
            http.get(&format!("{base}/api/nodes/{id}/agent"))
                .set("authorization", &format!("Bearer {TOKEN}"))
                .call(),
        )
    };
    let beat = |id: &str, body: &str| {
        into_response(
            http.post(&format!("{base}/api/nodes/{id}/agent/heartbeat"))
                .set("authorization", &format!("Bearer {TOKEN}"))
                .set("content-type", "application/json")
                .send_string(body),
        )
    };
    let tools = |id: &str| mcp_call(&http, base, id, TOKEN, r#"{"id":1,"method":"tools/list"}"#).0;
    for (node, status) in [("missing", 404), (&*other, 500)] {
        assert_eq!(get(node).status(), status);
        assert_eq!(beat(node, "{}").status(), status);
        assert_eq!(tools(node), status);
    }
    assert_eq!(json_body(get(&id))["enrolled"], false);
    assert_eq!(beat(&id, "{}").status(), 403);
    let mut guest = neo_nexus::agents::HermesAgentAssociation::enrolled(&id);
    for enabled in [false, true] {
        guest.enabled = enabled;
        repo.save_hermes_agent(&guest).unwrap();
        assert_eq!(tools(&id), if enabled { 200 } else { 403 });
        assert_eq!(beat(&id, r#"{"agent_version":" "}"#).status(), 400);
        assert_eq!(
            beat(&id, r#"{"agent_version":"fixture"}"#).status(),
            if enabled { 200 } else { 403 }
        );
        if !enabled {
            assert!(repo
                .load_hermes_agent(&id)
                .unwrap()
                .unwrap()
                .last_heartbeat_unix
                .is_none());
        }
    }
    assert_eq!(beat(&id, "{}").status(), 200);
    assert_eq!(json_body(get(&id))["agent_version"], "fixture");
    db.execute("UPDATE node_hermes_agents SET agent_version=x'81'", [])
        .unwrap();
    let failed = get(&id);
    assert_eq!(failed.status(), 500);
    assert!(json_body(failed)["enabled"].is_null());
    assert_eq!(tools(&id), 500);
    let recorded = beat(&id, "{}");
    assert_eq!(recorded.status(), 500);
    assert_eq!(json_body(recorded)["status"], "recorded");
}

#[test]
fn workspace_tool_reads_only_the_facts_it_publishes_and_keeps_them_strict() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "workspace-alpha", 22742);
    create_node(&server.db_path, "workspace-beta", 22744);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let http = patient_agent();
    let call = || {
        let (status, body) = mcp_call(
            &http,
            &server.base_url,
            &id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_workspace_nodes","arguments":{}}}"#,
        );
        assert_eq!(status, 200);
        serde_json::from_str::<serde_json::Value>(&body).unwrap()
    };
    let expected = call();
    let answer = &expected["result"]["structuredContent"];
    assert_eq!(answer["node_count"], 2);
    for row in answer["nodes"].as_array().unwrap() {
        assert!(row.get("health").is_some_and(serde_json::Value::is_null));
        assert!(row.get("peers").is_none() && row.get("rpc_health").is_none());
    }
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    for table in ["node_peers", "rpc_health_checks", "node_health_state"] {
        db.execute_batch(&format!("ALTER TABLE {table} RENAME TO unavailable"))
            .unwrap();
        assert!(repo.workspace_node_inventory().is_err());
        let response = call();
        if table == "node_health_state" {
            assert_eq!(response["error"]["code"], -32000);
            assert!(response.get("result").is_none());
        } else {
            assert_eq!(response, expected);
        }
        db.execute_batch(&format!("ALTER TABLE unavailable RENAME TO {table}"))
            .unwrap();
    }
    assert_eq!(call(), expected);
    assert!(repo.workspace_node_inventory().is_ok());
}

#[test]
fn mcp_configuration_protects_notes_and_limits_locations_to_the_operator() {
    use axum::{
        body::{to_bytes, Bytes},
        extract::{Path, State},
        Extension,
    };
    use neo_nexus::{
        types::{NodeLabels, NodePeer, NodePeerKind},
        wallet::ApiToken,
        web::{api::hermes_mcp::mcp_endpoint, api_tokens::AuthIdentity},
    };

    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "config-guest", 22750);
    let mut guest = neo_nexus::agents::HermesAgentAssociation::enrolled(&id);
    repo.save_hermes_agent(&guest).unwrap();
    let peer = NodePeer::new(
        NodePeerKind::Seed,
        "fixture-peer.internal:20333",
        "net check Authorization: Bearer fixture-note",
    )
    .unwrap();
    repo.save_node_peers(&id, &[peer]).unwrap();
    repo.save_node_labels(
        &id,
        &NodeLabels::parse("Testing", "fixture-owner.internal", "local").unwrap(),
    )
    .unwrap();
    repo.hold_node_restarts(
        &id,
        "inspect https://fixture-hold.invalid/again token=fixture-reason",
        123,
    )
    .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute("INSERT INTO node_runtime_pins(node_id,reason,at_unix,revision) VALUES (?1,'review Authorization: Bearer fixture-pin',124,'fixture')", [&id]).unwrap();
    let args = [
        "--host",
        "fixture-short",
        "--rpc=http://fixture-arg.internal:20333",
        "--config",
        r"D:\fixture-windows\node.ini",
        "--data=/opt/fixture-unix/data",
        "--password",
        "fixture-secret",
        "--verbose",
    ]
    .join("\u{1f}");
    db.execute(
        "UPDATE nodes SET args=?1, name='fixture-name.internal' WHERE id=?2",
        [&args, &id],
    )
    .unwrap();

    // Exercise the handler with an in-memory identity, without issuing a token.
    let identity = |permissions| {
        AuthIdentity::Token(Box::new(ApiToken {
            id: uuid::Uuid::nil(),
            name: String::new(),
            permissions,
            created_at_unix: 0,
            expires_at_unix: None,
            secret_hash: [0; 32],
        }))
    };
    let scoped = || identity(vec![TokenPermission::HermesAgent(id.clone())]);
    let call = |auth, name: &str| {
        server._runtime.block_on(async {
        let request = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name}});
        let response = mcp_endpoint(State(server.state.clone()), Path(id.clone()), Some(Extension(auth)), Bytes::from(request.to_string())).await;
        let status = response.status().as_u16();
        let body = to_bytes(response.into_body(),65536).await.unwrap();
        (status, String::from_utf8(body.to_vec()).unwrap())
    })
    };
    let method = "get_node_config";
    for auth in [
        identity(vec![]),
        identity(vec![TokenPermission::HermesAgent("unrelated".to_owned())]),
    ] {
        assert_eq!(call(auth, method).0, 403);
    }
    let (status, restricted) = call(scoped(), method);
    assert_eq!(status, 200);
    let (status, operator) = call(AuthIdentity::Session, method);
    assert_eq!(status, 200);
    for body in [&restricted, &operator] {
        for secret in [
            "fixture-note",
            "fixture-secret",
            "fixture-reason",
            "fixture-pin",
        ] {
            assert!(!body.contains(secret));
        }
        let config = config_of(body);
        assert_eq!(config.as_object().unwrap().len(), 23);
        assert_eq!(config["id"], id);
        assert_eq!(config["peers"][0]["kind"], "seed");
        assert!(config["peers"][0]["note"]
            .as_str()
            .unwrap()
            .contains("net check"));
        assert_eq!(config["restart_hold"]["held_at_unix"], 123);
        assert_eq!(config["labels"]["environment"], "Testing");
        assert!(body.contains("--verbose"));
    }
    for location in [
        "fixture-peer",
        "fixture-owner",
        "fixture-hold",
        "fixture-name",
        "fixture-short",
        "fixture-arg",
        "fixture-windows",
        "fixture-unix",
    ] {
        assert!(!restricted.contains(location), "{location}");
        assert!(operator.contains(location), "{location}");
    }
    assert_eq!(call(scoped(), "get_workspace_nodes").0, 403);
    let (status, workspace) = call(AuthIdentity::Session, "get_workspace_nodes");
    assert_eq!(status, 200);
    assert!(workspace.contains("fixture-owner"));
    assert!(!workspace.contains("fixture-reason") && !workspace.contains("fixture-pin"));
    assert!(repo.load_node_peers(&id).unwrap()[0]
        .note
        .contains("fixture-note"));
    guest.enabled = false;
    repo.save_hermes_agent(&guest).unwrap();
    let (status, disabled) = call(scoped(), method);
    assert_eq!(status, 403);
    assert!(!disabled.contains("fixture-name"));
}

#[test]
fn node_config_reads_only_its_subject_and_keeps_failures_field_specific() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "config-target", 22746);
    let other = create_node(&server.db_path, "config-other", 22748);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute("UPDATE nodes SET args=x'81' WHERE id=?1", [&other])
        .unwrap();
    let http = patient_agent();
    let call = || {
        let (status, body) = mcp_call(
            &http,
            &server.base_url,
            &id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_config","arguments":{}}}"#,
        );
        assert_eq!(status, 200);
        serde_json::from_str::<serde_json::Value>(&body).unwrap()
    };
    let expected = call();
    let config = expected["result"]["content"][0]["text"].as_str().unwrap();
    let config: serde_json::Value = serde_json::from_str(config).unwrap();
    assert_eq!(config["id"], id);
    assert_eq!(config["peers"], serde_json::json!([]));
    db.execute_batch(
        "ALTER TABLE rpc_health_checks RENAME TO old_probes;
                      ALTER TABLE node_health_state RENAME TO old_verdicts;",
    )
    .unwrap();
    assert_eq!(call(), expected);

    for (table, field) in [
        ("node_peers", "the configured node peers"),
        ("identity_watches", "the identity watches"),
    ] {
        db.execute_batch(&format!("ALTER TABLE {table} RENAME TO unavailable"))
            .unwrap();
        let response = call();
        assert_eq!(response["error"]["code"], -32000);
        assert_eq!(
            response["error"]["message"],
            format!("Could not read {field}")
        );
        db.execute_batch(&format!("ALTER TABLE unavailable RENAME TO {table}"))
            .unwrap();
    }
    assert_eq!(call(), expected);
}

#[test]
fn damaged_guest_flags_cannot_enable_tools_or_a_healing_grant() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "guest-flag", 22764);
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let http = patient_agent();
    let base = &server.base_url;
    let get = || {
        into_response(
            http.get(&format!("{base}/api/nodes/{id}/agent"))
                .set("authorization", &format!("Bearer {TOKEN}"))
                .call(),
        )
    };
    let beat = || {
        into_response(
            http.post(&format!("{base}/api/nodes/{id}/agent/heartbeat"))
                .set("authorization", &format!("Bearer {TOKEN}"))
                .set("content-type", "application/json")
                .send_string("{}"),
        )
    };
    let tools = || mcp_call(&http, base, &id, TOKEN, r#"{"id":1,"method":"tools/list"}"#).0;
    let mut guest = neo_nexus::agents::HermesAgentAssociation::enrolled(&id);
    guest.autonomous_healing = true;
    repo.save_hermes_agent(&guest).unwrap();
    for (enabled, healing) in [(2, 1), (-1, 1), (1, 2), (1, -1)] {
        db.execute(
            "UPDATE node_hermes_agents SET enabled=?1,autonomous_healing=?2",
            [enabled, healing],
        )
        .unwrap();
        assert!(repo.load_hermes_agent(&id).is_err());
        assert!(repo.list_hermes_agents().is_err());
        let result = get();
        assert_eq!(result.status(), 500);
        let status = json_body(result);
        assert!(status["enabled"].is_null() && status["autonomous_healing"].is_null());
        assert_eq!(tools(), 500);
        let heartbeat = beat();
        assert_eq!(heartbeat.status(), if enabled == 1 { 500 } else { 403 });
        if enabled == 1 {
            assert!(json_body(heartbeat)["autonomous_healing"].is_null());
        }
    }
    repo.save_hermes_agent(&guest).unwrap();
    db.execute_batch("CREATE TRIGGER disable_after_beat AFTER UPDATE OF last_heartbeat ON node_hermes_agents
                        BEGIN UPDATE node_hermes_agents SET enabled=0 WHERE node_id=NEW.node_id; END;").unwrap();
    assert_eq!(json_body(beat())["autonomous_healing"], false);
    let disabled = json_body(get());
    assert_eq!(disabled["enabled"], false);
    assert_eq!(disabled["autonomous_healing"], true);
    assert_eq!(tools(), 403);
}

#[test]
fn waiting_agent_reads_and_heartbeats_do_not_hold_up_logout() {
    let server = spawn_server();
    let id = create_node(&server.db_path, "guest-busy", 22763);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute_batch("PRAGMA journal_mode=DELETE").unwrap();
    let http = patient_agent();
    let base = &server.base_url;
    for (lock, path, body) in [
        ("BEGIN EXCLUSIVE", "agent", None),
        (
            "BEGIN EXCLUSIVE",
            "mcp",
            Some(r#"{"id":1,"method":"tools/list"}"#),
        ),
        (
            "BEGIN IMMEDIATE",
            "agent/heartbeat",
            Some(r#"{"agent_version":"late"}"#),
        ),
    ] {
        let session = signed_in(&http, base);
        db.execute_batch(lock).unwrap();
        let cookie = session.clone();
        let url = format!("{base}/api/nodes/{id}/{path}");
        let handle = std::thread::spawn(move || {
            let client = patient_agent();
            match body {
                Some(json) => into_response(
                    client
                        .post(&url)
                        .set("cookie", &cookie)
                        .set("origin", &request_origin(&url))
                        .set("content-type", "application/json")
                        .send_string(json),
                ),
                None => get_page(&client, &cookie, &url),
            }
            .status()
        });
        // Let the read (or UPDATE for IMMEDIATE) park, then terminate the
        // session from a different connection before the database is released.
        std::thread::sleep(Duration::from_millis(65));
        let logout = format!("{base}/logout");
        let (tx, rx) = std::sync::mpsc::channel();
        let other = std::thread::spawn(move || {
            let _ = tx.send(post_form_as(&patient_agent(), &session, &logout, "").status());
        });
        let exited = rx.recv_timeout(Duration::from_secs(2));
        db.execute_batch("COMMIT").unwrap();
        other.join().unwrap();
        let result = handle.join().unwrap();
        assert_eq!(exited.unwrap(), 303, "{path}");
        assert_eq!(result, 401, "{path}");
        let guest = repo.load_hermes_agent(&id).unwrap().unwrap();
        assert!(guest.last_heartbeat_unix.is_none() && guest.agent_version.is_empty());
    }
}

#[test]
fn guest_heartbeat_age_is_nonnegative_and_expires_at_two_minutes() {
    let mut guest = neo_nexus::agents::HermesAgentAssociation::enrolled("heartbeat-fixture");
    assert!(!guest.is_alive(120));
    for (now, last, alive) in [
        (0, 0, true),
        (120, 120, true),
        (120, 1, true),
        (120, 0, false),
        (121, 0, false),
        (120, 121, false),
        (0, -1, false),
        (0, i64::MIN, false),
        (-1, -1, false),
        (1, i64::MAX, false),
        (i64::MAX, i64::MAX - 119, true),
    ] {
        guest.last_heartbeat_unix = Some(last);
        assert_eq!(guest.is_alive(now), alive, "now={now}, last={last}");
        assert_eq!(guest.summary(now).is_alive, alive);
        assert_eq!(guest.summary(now).last_heartbeat_unix, Some(last));
    }
    guest.enabled = false;
    guest.last_heartbeat_unix = Some(120);
    assert!(!guest.is_alive(120));
}

#[test]
fn fleet_and_detail_distinguish_disabled_and_invalid_guest_heartbeats() {
    let server = spawn_server();
    let id = create_node(&server.db_path, "heartbeat-fixture", 26794);
    let repo = Repository::open(&server.db_path).unwrap();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let read = |path: &str| {
        get_page(&http, &session, &format!("{base}{path}"))
            .into_string()
            .unwrap()
    };
    let target = format!("/nodes/{id}?tab=tab-status");
    let absent = read(&target);
    assert!(absent.contains("<dt>Hermes agent</dt><dd>not enrolled</dd>"));
    assert!(absent.contains("No Guest Agent"));

    let mut guest = neo_nexus::agents::HermesAgentAssociation::enrolled(&id);
    for (enabled, last, health, security) in [
        (
            false,
            i64::MAX,
            "enrolled, disabled",
            "Guest Agent Disabled",
        ),
        (
            true,
            -1,
            "invalid heartbeat time. Check the clock.",
            "Invalid heartbeat time",
        ),
        (
            true,
            i64::MAX,
            "invalid heartbeat time. Check the clock.",
            "Invalid heartbeat time",
        ),
        (
            true,
            1,
            "enrolled, no recent heartbeat",
            "Last ping at least 2m ago",
        ),
    ] {
        guest.enabled = enabled;
        guest.last_heartbeat_unix = Some(last);
        repo.save_hermes_agent(&guest).unwrap();
        let detail = read(&target);
        assert!(detail.contains(&format!("<dt>Hermes agent</dt><dd>{health}</dd>")));
        assert!(detail.contains(security));
        assert!(!detail.contains("Hermes Guest Agent Active"));
        if last < 0 || last == i64::MAX {
            assert!(detail.contains("value=\"Invalid heartbeat time. Check the clock."));
        }
        let fleet: serde_json::Value = serde_json::from_str(&read("/api/fleet")).unwrap();
        let row = &fleet["nodes"][0];
        assert_eq!(row["id"], id);
        assert_eq!(row["hermes_connected"], false);
        assert_eq!(row["hermes_agent"]["is_alive"], false);
        assert_eq!(row["hermes_agent"]["last_heartbeat_unix"], last);
    }
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute("UPDATE node_hermes_agents SET enabled='bad-fixture'", [])
        .unwrap();
    let refused = read(&target);
    assert!(!refused.contains("Hermes AI Guest Agent"));
    assert!(!refused.contains("<dt>Hermes agent</dt><dd>not enrolled</dd>"));
}

#[test]
fn operator_views_use_the_pinned_stylesheet_even_in_hidden_panels() {
    let server = spawn_server();
    let id = create_node(&server.db_path, "style-fixture", 26996);
    Repository::open(&server.db_path)
        .unwrap()
        .update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    for path in [
        "/".to_owned(),
        "/nodes".to_owned(),
        format!("/nodes/{id}?tab=tab-status"),
        format!("/nodes/{id}/edit"),
        format!("/monitor?node={id}"),
        format!("/logs?node={id}"),
        format!("/assistant?node={id}"),
    ] {
        let response = get_page(&http, &session, &format!("{base}{path}"));
        assert_eq!(response.status(), 200);
        let csp = response.header("content-security-policy").unwrap();
        assert!(csp.contains("style-src 'sha256-"));
        assert!(!csp.contains("'unsafe-inline'"));
        let body = response.into_string().unwrap();
        assert!(!body.contains(" style=\""), "inline style on {path}");
        assert!(!body.contains(" style='"), "inline style on {path}");
    }
}

#[test]
fn per_node_reads_use_only_the_authorized_exact_id_and_its_own_row() {
    let server = spawn_server();
    let target = create_node(&server.db_path, "exact-target", 26990);
    let other = create_node(&server.db_path, "other-row", 26992);
    let repository = Repository::open(&server.db_path).unwrap();
    let node = repository.node_by_name_or_id(&target).unwrap();
    let logs = server._home.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        neo_nexus::supervisor::log_path_for(logs, &node),
        "INFO exact-source\n",
    )
    .unwrap();

    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute("UPDATE nodes SET name=?1 WHERE id=?2", [&target, &other])
        .unwrap();
    assert!(repository.node_by_name_or_id(&target).is_err());
    let base = &server.base_url;
    let http = agent();
    let paths = |id: &str| {
        [
            format!("{base}/api/nodes/{id}/metrics"),
            format!("{base}/api/nodes/{id}/logs/tail"),
            format!("{base}/logs?node={id}&stream=1"),
            format!("{base}/nodes/{id}/logs/download"),
        ]
    };
    for (url, status) in paths(&target).iter().zip([401, 401, 303, 303]) {
        assert_eq!(into_response(http.get(url).call()).status(), status);
    }
    let session = signed_in(&http, base);
    let check_target = || {
        let [metrics, tail, stream, download] = paths(&target).map(|url| {
            let response = get_page(&http, &session, &url);
            assert_eq!(response.status(), 200);
            response.into_string().unwrap()
        });
        let measurements: serde_json::Value = serde_json::from_str(&metrics).unwrap();
        assert_eq!(measurements["node_name"], "exact-target");
        assert_eq!(measurements.get("pid"), Some(&serde_json::Value::Null));
        assert!(measurements.get("metrics_endpoint").is_none());
        let tail: serde_json::Value = serde_json::from_str(&tail).unwrap();
        assert_eq!(tail["node_id"], target);
        assert_eq!(tail["lines"][0], "INFO exact-source");
        assert!(stream.contains("exact-source"));
        assert!(download.contains("exact-source"));
    };
    check_target();
    db.execute(
        "UPDATE nodes SET node_type='fixture-unrecognized' WHERE id=?1",
        [&other],
    )
    .unwrap();
    assert!(repository.list_nodes().is_err());
    check_target();
    for invalid in ["level=fixture-location-unknown", "lines=0"] {
        let url = format!("{base}/nodes/{target}/logs/download?{invalid}");
        let response = get_page(&http, &session, &url);
        assert_eq!(response.status(), 400);
        assert!(!response.into_string().unwrap().contains("fixture-location"));
    }
    for absent in ["exact-target", "bad.id", "absent", &"x".repeat(129)] {
        for url in paths(absent) {
            let response = get_page(&http, &session, &url);
            assert_eq!(response.status(), 404);
            if url.ends_with("/download") {
                assert!(!response.into_string().unwrap().contains(absent));
            }
        }
    }
    for (url, status) in paths(&other).iter().zip([500, 500, 503, 500]) {
        let response = get_page(&http, &session, url);
        assert_eq!(response.status(), status);
        assert!(!response
            .into_string()
            .unwrap()
            .contains("fixture-unrecognized"));
    }
    let full_page = get_page(&http, &session, &format!("{base}/logs?node={target}"))
        .into_string()
        .unwrap();
    assert!(full_page.contains("The node list is temporarily unavailable"));
}

#[test]
fn log_validators_only_cover_complete_authorized_masked_streams() {
    use sha2::{Digest, Sha256};
    let server = spawn_server();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).unwrap();
    let logs = server._home.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let setup = |name, port| {
        let id = create_node(&server.db_path, name, port);
        let node = repo.node_by_name_or_id(&id).unwrap();
        let path = neo_nexus::supervisor::log_path_for(&logs, &node);
        (id, path)
    };
    let (id, path) = setup("log-primary", 21821);
    let (other, second) = setup("log-secondary", 21823);
    let data = |marker, visible| {
        format!(
            "INFO {} {visible} token=fixture-{marker}\n",
            "detail ".repeat(31)
        )
        .repeat(200)
    };
    let initial = data("alpha", "before");
    std::fs::write(&path, &initial).unwrap();
    std::fs::write(&second, &initial).unwrap();
    let http = patient_agent();
    let cookie = signed_in(&http, base);
    let url = format!("{base}/logs?node={id}&stream=1");
    let get = |url: &str, tag: &str| {
        into_response(
            http.get(url)
                .set("cookie", &cookie)
                .set("If-None-Match", tag)
                .call(),
        )
    };
    let first = get_page(&http, &cookie, &url);
    assert_eq!(first.status(), 200);
    let etag = first
        .header("etag")
        .expect("validator for large masked panel")
        .to_owned();
    let rendered = first.into_string().unwrap();
    assert!(!rendered.contains("fixture-alpha"));
    assert_eq!(
        etag,
        format!("\"{:x}\"", Sha256::digest(rendered.as_bytes()))
    );
    let unchanged = || {
        let reply = get(&url, &etag);
        assert_eq!(reply.status(), 304);
        assert_eq!(reply.header("ETag"), Some(etag.as_str()));
        assert_eq!(reply.header("Cache-Control"), Some("no-store"));
        assert!(reply.header("Content-Security-Policy").is_some());
        assert!(reply.into_string().unwrap().is_empty());
    };
    unchanged();
    for tag in [
        "*".to_string(),
        format!("W/{etag}"),
        format!("{etag}, {etag}"),
    ] {
        assert_eq!(get(&url, &tag).status(), 200);
    }
    assert_eq!(
        get(&format!("{base}/api/logs?node={id}&stream=1"), &etag).status(),
        304
    );
    let wrong = get(&format!("{base}/logs?node={other}&stream=1"), &etag);
    assert_eq!(wrong.status(), 200);
    assert_ne!(wrong.header("etag"), Some(etag.as_str()));
    assert_eq!(get(&format!("{url}&lines=199"), &etag).status(), 200);
    for target in [format!("{url}&lines=1"), format!("{base}/logs?node={id}")] {
        let full = get(&target, &etag);
        assert_eq!(full.status(), 200);
        assert!(full.header("etag").is_none());
    }
    // A hidden-only edit changes the raw file but not its representation.
    std::fs::write(&path, data("omega", "before")).unwrap();
    unchanged();
    let changed = data("omega", "after!");
    assert_eq!(initial.len(), changed.len());
    std::fs::write(&path, changed).unwrap();
    let new = get(&url, &etag);
    assert_eq!(new.status(), 200);
    assert_ne!(new.header("etag"), Some(etag.as_str()));
    let body = new.into_string().unwrap();
    assert!(body.contains("after!") && !body.contains("fixture-omega"));
    let denied = into_response(http.get(&url).set("if-none-match", &etag).call());
    assert_eq!(denied.status(), 303);
    assert!(denied.header("etag").is_none());
    let missing = get(&format!("{base}/logs?node=nonexistent-id&stream=1"), &etag);
    assert_eq!(missing.status(), 404);
    assert!(missing.header("etag").is_none());
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let failed = get(&url, &etag);
    assert_eq!(failed.status(), 503);
    assert!(failed.header("etag").is_none());
}

#[test]
fn log_diagnosis_applies_to_the_entire_window_even_when_filters_hide_the_errors() {
    let server = spawn_server();
    let base = &server.base_url;
    let id = create_node(&server.db_path, "log-review", 0);
    let node = Repository::open(&server.db_path)
        .unwrap()
        .node_by_name_or_id(&id)
        .unwrap();
    let logs = server._home.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let path = neo_nexus::supervisor::log_path_for(&logs, &node);
    let excerpt = "上下文<&>".repeat(200);
    std::fs::write(&path,format!(
        "INFO current\n[WARN] retry\nfailed to persist block {excerpt}\nfailed to persist block again\naddress already in use\nfile not found\npermission denied\npanic: test\n")).unwrap();
    let http = patient_agent();
    let session = signed_in(&http, base);
    let read = |filters: &str| {
        get_page(&http, &session, &format!("{base}/logs?node={id}&{filters}"))
            .into_string()
            .unwrap()
    };
    for (query, visible) in [("current", 1), ("absent", 0)] {
        for stream in ["", "&stream=1"] {
            let page = read(&format!("query={query}{stream}"));
            assert!(page.contains(&format!("{visible} of 8 lines match")));
            let diagnosis = page
                .split_once(r#"<details class="log-diagnosis" open>"#)
                .expect("an accessible whole-window diagnosis")
                .1
                .split_once("</details>")
                .unwrap()
                .0;
            let (summary, table) = diagnosis.split_once("</summary>").unwrap();
            for label in [
                "Diagnosis and recommendations",
                "All retained lines, before filtering",
                "critical",
                "Block replay failed",
                "Line 3",
            ] {
                assert!(summary.contains(label), "{label}");
            }
            assert!(table.contains("7 actionable log pattern(s) in 6 kind(s)"));
            assert_eq!(table.matches(r#"class="log-advice""#).count(), 5);
            assert!(table.contains("Compare this block on an independent node."));
            assert_eq!(table.matches("上下文&lt;&amp;&gt;").count(), 200);
            assert!(!table.contains("failed to persist block again"));
            assert_eq!(page.contains("No matching lines"), visible == 0);
        }
    }
    std::fs::write(&path, "INFO quiet\n").unwrap();
    let quiet = read("stream=1");
    assert!(quiet.contains("All retained lines, before filtering"));
    assert!(!quiet.contains(r#"class="log-diagnosis""#));
}

#[test]
fn log_controls_explain_active_filters_and_keep_limit_warnings_across_refreshes() {
    let server = spawn_server();
    let base = &server.base_url;
    let id = create_node(&server.db_path, "log-filter", 0);
    let repo = Repository::open(&server.db_path).unwrap();
    let node = repo.node_by_name_or_id(&id).unwrap();
    let logs = server._home.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let path = neo_nexus::supervisor::log_path_for(&logs, &node);
    let lines = (1..=2002)
        .map(|n| format!("[WARN] entry-{n:04}\n"))
        .collect::<String>();
    std::fs::write(path, lines).unwrap();
    let http = patient_agent();
    let cookie = signed_in(&http, base);
    let read = |url: &str| get_page(&http, &cookie, url).into_string().unwrap();
    let filtered = read(&format!(
        "{base}/logs?node={id}&level=+WARN+&query=entry-1&lines=2"
    ));
    let summary = filtered
        .split_once(r#"<details class="log-controls" data-log-filtered>"#)
        .unwrap()
        .1
        .split_once("</summary>")
        .unwrap()
        .0;
    assert!(summary.contains("Warnings &amp; errors · Search on · Up to 2 lines"));
    assert!(!summary.contains("entry-1"));
    assert!(filtered.contains("entry-1999") && !filtered.contains("entry-1997"));
    let corrected = read(&format!("{base}/logs?node={id}&lines=1&stream=1"));
    assert!(!corrected.contains("max lines value"));
    for (input, visible, warning) in [
        ("0", 1, "outside 1 to 2000. Showing 1 line instead."),
        (
            "2001",
            2000,
            "outside 1 to 2000. Showing 2000 lines instead.",
        ),
        (
            "9999",
            2000,
            "outside 1 to 2000. Showing 2000 lines instead.",
        ),
        (
            "18446744073709551616",
            200,
            "not a whole number. Showing the last 200 lines instead.",
        ),
        (
            "fixture-marker%26lines%3D20",
            200,
            "not a whole number. Showing the last 200 lines instead.",
        ),
    ] {
        let page = read(&format!("{base}/logs?node={id}&lines={input}"));
        assert!(page.contains(r#"<details class="log-controls" open>"#));
        assert!(page.contains(&format!(r#"name="lines" value="{visible}""#)));
        let refresh = page
            .split_once(r#"data-log-refresh href=""#)
            .unwrap()
            .1
            .split_once('"')
            .unwrap()
            .0
            .replace("&amp;", "&");
        let stream = read(&format!("{base}{refresh}&stream=1"));
        for html in [&page, &stream] {
            assert!(html.contains(warning), "{input}");
            assert!(!html.contains("fixture-marker"));
            assert_eq!(html.matches(" | [WARN] entry-").count(), visible, "{input}");
            assert!(html.contains("entry-2002"));
        }
    }
}

#[test]
fn log_refresh_and_download_keep_the_same_masked_matches_and_file_positions() {
    let server = spawn_server();
    let id = create_node(&server.db_path, "log-match", 0);
    let repo = Repository::open(&server.db_path).unwrap();
    let node = repo.node_by_name_or_id(&id).unwrap();
    let logs = server._home.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let path = neo_nexus::supervisor::log_path_for(logs, &node);
    std::fs::write(
        path,
        concat!(
            "INFO first\nWaRn apple alpha\nERROR Apple beta\nwarn token=fixture-hidden\n",
            "FaTaL APPLE gamma\nPAniC Äpple delta\nwarn other\nINFO 轮次 <&> \"' 🦀\n"
        ),
    )
    .unwrap();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    for (filter, count, numbers) in [
        ("lines=2", 8, vec![7, 8]),
        ("level=+WarN+", 6, vec![2, 3, 4, 5, 6, 7]),
        ("level=ERROR", 3, vec![3, 5, 6]),
        ("level=Warn&query=+aPPle+&lines=2", 3, vec![3, 5]),
        ("query=%C3%A4pple", 0, vec![]),
        ("query=%C3%84pple", 1, vec![6]),
        ("level=warn&query=fixture-hidden", 0, vec![]),
    ] {
        let read = |url: String| {
            let response = get_page(&http, &session, &url);
            assert_eq!(response.status(), 200);
            response.into_string().unwrap()
        };
        let view = read(format!("{base}/logs?node={id}&stream=1&{filter}"));
        let file = read(format!("{base}/nodes/{id}/logs/download?{filter}"));
        assert!(
            view.contains(&format!("{count} of 8 lines match")),
            "{filter}"
        );
        assert!(file.contains(&format!("{} of {count} matching lines", numbers.len())));
        if numbers.contains(&8) {
            let expected =
                "<pre tabindex=\"0\" role=\"region\" aria-label=\"Node log output\">     7 | warn other\n     8 | INFO 轮次 &lt;&amp;&gt; &quot;&#39; 🦀\n</pre>";
            assert!(view.contains(expected));
            assert!(file.ends_with("     7 | warn other\n     8 | INFO 轮次 <&> \"' 🦀\n"));
            let page = read(format!("{base}/logs?node={id}&{filter}"));
            assert!(page.contains(expected));
        }
        for body in [view, file] {
            let mut positions: Vec<_> = (1..=8)
                .filter_map(|n| body.find(&format!("{n} | ")).map(|offset| (offset, n)))
                .collect();
            positions.sort_unstable();
            assert_eq!(
                positions.iter().map(|p| p.1).collect::<Vec<_>>(),
                numbers,
                "{filter}"
            );
        }
    }
}

#[test]
fn every_log_surface_masks_continuations_before_sampling_filtering_or_diagnosis() {
    let server = spawn_server();
    let id = create_node(&server.db_path, "redaction-fixture", 26998);
    let repo = Repository::open(&server.db_path).unwrap();
    let node = repo.node_by_name_or_id(&id).unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let logs = server._home.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let path = neo_nexus::supervisor::log_path_for(logs, &node);
    let content = concat!(
        "INFO first\n",
        "WARN token=\"fixture-hidden-one\n",
        "WARN private continuation fixture-hidden-two\n",
        "ERROR database is locked fixture-hidden-three\"\n",
        "INFO middle\n",
        "\"password\": \"fixture-hidden-four\n",
        "WARN fixture-hidden-five\"\n",
        "WARN still-visible\n",
        "password\n",
        "fixture-hidden-six\n",
        "INFO last-visible height=467 peers=8 rpc=http://127.0.0.1:1200/path localhost:2001 [::1]:3030 peer=192.168.2.14:8080 wss://private.internal/ws\n",
    );
    std::fs::write(&path, content).unwrap();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let read = |path: String| {
        let response = get_page(&http, &session, &format!("{base}{path}"));
        assert_eq!(response.status(), 200);
        response.into_string().unwrap()
    };
    let logs_page = read(format!("/logs?node={id}"));
    let filtered = read(format!("/logs?node={id}&stream=1&level=warn"));
    let monitoring = read(format!("/nodes/{id}?tab=tab-monitoring"));
    let download = read(format!("/nodes/{id}/logs/download"));
    let api = read(format!("/api/nodes/{id}/logs/tail?lines=2"));
    let tail: serde_json::Value = serde_json::from_str(&api).unwrap();
    assert_eq!(tail["total_lines"], 11);
    assert_eq!(tail["truncated"], true);
    assert_eq!(tail["lines"].as_array().unwrap().len(), 2);
    assert_eq!(
        get_page(
            &http,
            &session,
            &format!("{base}/api/nodes/absent/logs/tail")
        )
        .status(),
        404
    );
    let (status, agent) = mcp_call(
        &http,
        base,
        &id,
        TOKEN,
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_logs","arguments":{"lines":2}}}"#,
    );
    assert_eq!(status, 200);
    let assistant = format!("{base}/assistant");
    assert_eq!(
        post_form_as(
            &http,
            &session,
            &assistant,
            &format!("node={id}&question=logs+2")
        )
        .status(),
        303
    );
    let reply = read(format!("/assistant?node={id}"));
    let mut leaked = Vec::new();
    for (surface, body) in [
        ("logs", &logs_page),
        ("filter", &filtered),
        ("monitoring", &monitoring),
        ("download", &download),
        ("tail", &api),
        ("agent", &agent),
        ("assistant", &reply),
    ] {
        if body.contains("fixture-hidden-") {
            leaked.push(surface);
        }
    }
    assert!(leaked.is_empty(), "unmasked log continuation on {leaked:?}");
    for body in [&logs_page, &monitoring, &download, &api, &agent, &reply] {
        assert!(body.contains("last-visible"));
    }
    for body in [&agent, &reply] {
        for hidden in [
            "127.0.0.1:1200",
            "localhost:2001",
            "[::1]:3030",
            "192.168.2.14",
            "private.internal",
        ] {
            assert!(
                !body.contains(hidden),
                "model-facing log contained {hidden}"
            );
        }
        assert!(body.contains("height=467 peers=8"));
    }
    assert!(filtered.contains("8 | WARN still-visible"));
    assert!(download.contains("11 | INFO last-visible"));
    // Past the file-position scan limit, report window-relative numbers
    // even after a filter. The field name lives in the lookback only.
    let mut file = std::fs::File::create(&path).unwrap();
    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(9 * 1024 * 1024)).unwrap();
    file.write_all(b"token=\"start\n").unwrap();
    let mut window = b"WARN fixture-hidden-cut\"\nINFO middle\nWARN visible\n".to_vec();
    window.resize(256 * 1024, b' ');
    file.write_all(&window).unwrap();
    drop(file);
    let filtered = read(format!("/nodes/{id}/logs/download?level=warn"));
    assert!(!filtered.contains("fixture-hidden-cut"));
    assert!(filtered.contains("3 | WARN visible"));
    assert!(filtered.contains("first complete line in this window"));
    assert!(!filtered.contains("the log before this window was not read"));
}

#[test]
fn tab_and_log_navigation_without_scripts_preserves_the_selected_node() {
    let server = spawn_server();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let page = |path: &str| {
        get_page(&http, &session, &format!("{}{path}", server.base_url))
            .into_string()
            .unwrap()
    };
    let mut ids = Vec::new();
    for index in 0..5 {
        let name = format!("Choice-{index}");
        let id = create_node(&server.db_path, &name, 27110 + index * 2);
        if index >= 3 {
            let logs = page(&format!("/logs?node={id}"));
            assert_eq!(logs.contains(r#"<details class="log-picker">"#), index == 4);
            if index == 4 {
                assert!(logs.contains(&format!("<summary>Switch node · {name}</summary>")));
                assert!(logs.contains(&format!(r#"href="/logs?node={}""#, ids[0])));
            }
            assert!(logs.contains(&format!(r#"href="/nodes/{id}?tab=tab-status""#)));
        }
        ids.push(id);
    }
    let id = &ids[0];
    let node = page(&format!("/nodes/{id}?tab=tab-networking"));
    let tabs = node
        .split_once(r#"role="tablist""#)
        .unwrap()
        .1
        .split_once("</div>")
        .unwrap()
        .0;
    assert_eq!(
        tabs.matches(&format!(r#"<a href="/nodes/{id}?tab=tab-"#))
            .count(),
        8
    );
    assert!(!tabs.contains("probe="));
    let health = page(&format!("/nodes/{id}?tab=tab-status"));
    assert!(health.contains(r#"class="aws-tab-panel active" data-tab-panel="tab-status""#));
}

#[test]
fn process_refresh_only_loads_validated_status_in_inventory_order() {
    let server = spawn_server();
    let last = create_node(&server.db_path, "Zebra", 27020);
    let first = create_node(&server.db_path, "aurora", 27021);
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let refresh = || get_page(&http, &session, &format!("{base}/api/fleet?view=process"));

    // Invalid UTF-8 in launch arguments is fatal to inventory. A status poll
    // must not read those arguments at all.
    db.execute(
        "UPDATE nodes SET args=x'81', status='running' WHERE id=?1",
        [&first],
    )
    .unwrap();
    assert_eq!(
        get_page(&http, &session, &format!("{base}/api/fleet")).status(),
        500
    );
    let reply = refresh();
    assert_eq!(reply.status(), 200);
    let rows: serde_json::Value = serde_json::from_str(&reply.into_string().unwrap()).unwrap();
    assert_eq!(
        rows,
        json!({"nodes":[
            {"id":first, "status":"Running"}, {"id":last, "status":"Stopped"}
        ]})
    );

    for update in [
        "status='fixture-invalid'",
        "status='stopped', id='../fixture-unsafe'",
    ] {
        db.execute(&format!("UPDATE nodes SET {update} WHERE id=?1"), [&last])
            .unwrap();
        let reply = refresh();
        assert_eq!(reply.status(), 500);
        assert!(!reply.into_string().unwrap().contains("fixture-"));
    }
}

#[test]
fn operator_refreshes_are_scoped_minimal_and_session_bound() {
    let server = spawn_server();
    let id = create_node(&server.db_path, "fixture-logs", 26994);
    let http = agent();
    let base = &server.base_url;
    let session = signed_in(&http, base);
    let fleet = format!("{base}/api/fleet?view=process");
    let stream = format!("{base}/logs?node={id}&stream=1&lines=20&level=warn");
    let reply = get_page(&http, &session, &fleet);
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    let status: serde_json::Value = serde_json::from_str(&reply.into_string().unwrap()).unwrap();
    assert_eq!(status, json!({"nodes":[{"id":id, "status":"Stopped"}]}));
    let full = get_page(&http, &session, &format!("{base}/api/fleet"))
        .into_string()
        .unwrap();
    assert!(full.contains("rpc_port"));
    let response = get_page(&http, &session, &stream);
    assert_eq!(response.header("cache-control"), Some("no-store"));
    let body = response.into_string().unwrap();
    assert!(body.contains(&format!(r#"data-log-node="{id}""#)));
    assert!(!body.contains("<script"));
    assert!(!body.contains("<form"));
    assert!(!body.contains("Path:"));
    assert!(!body.contains(&server._home.path().display().to_string()));
    let node = Repository::open(&server.db_path)
        .unwrap()
        .node_by_name_or_id(&id)
        .unwrap();
    let path =
        neo_nexus::supervisor::log_path_for(server.db_path.parent().unwrap().join("logs"), &node);
    let download = format!("{base}/nodes/{id}/logs/download");
    // A directory in place of a log is a real read failure, even for an administrator.
    std::fs::create_dir_all(&path).unwrap();
    for (url, expected) in [(&stream, 503), (&download, 500)] {
        let reply = get_page(&http, &session, url);
        assert_eq!(reply.status(), expected);
        assert!(!reply
            .into_string()
            .unwrap()
            .contains(&server._home.path().display().to_string()));
    }
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(
        &path,
        "INFO filtered\nWARN recovered token=fixture-password\n",
    )
    .unwrap();
    for url in [&stream, &download] {
        let reply = get_page(&http, &session, url);
        assert_eq!(reply.status(), 200);
        let text = reply.into_string().unwrap();
        assert!(text.contains("recovered"));
        assert!(!text.contains("fixture-password"));
        assert!(!text.contains(&server._home.path().display().to_string()));
        if url == &stream {
            assert!(!text.contains("filtered"));
        }
    }
    for invalid in ["", "missing"] {
        let url = format!("{base}/logs?node={invalid}&stream=1");
        assert_eq!(get_page(&http, &session, &url).status(), 404);
    }
    assert_eq!(
        post_form_as(&http, &session, &format!("{base}/logout"), "").status(),
        303
    );
    assert_eq!(get_page(&http, &session, &fleet).status(), 401);
    assert_eq!(
        get_page(&http, &session, &stream).header("location"),
        Some("/login")
    );
    assert!(
        get_page(&http, &session, &format!("{base}/login?expired=1"))
            .into_string()
            .unwrap()
            .contains("session expired")
    );
}

fn review(page: &str) -> &str {
    page.split_once(r#"<section class="surface node-diagnosis""#)
        .expect("diagnosis panel")
        .1
        .split_once("</section>")
        .unwrap()
        .0
}

#[test]
fn host_monitor_does_not_reuse_a_cached_process_after_a_stop_or_pid_change() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "fixture-process", 26996);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let pid = std::process::id();
    repo.update_node_status(&id, NodeStatus::Running, Some(pid))
        .unwrap();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let read = || {
        get_page(
            &http,
            &session,
            &format!("{}/monitor?node={id}", server.base_url),
        )
        .into_string()
        .unwrap()
    };
    let agent_sees_pid = || {
        let (status, body) = mcp_call(
            &http,
            &server.base_url,
            &id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_host_health","arguments":{}}}"#,
        );
        assert_eq!(status, 200);
        let response: serde_json::Value = serde_json::from_str(&body).unwrap();
        response["result"]["structuredContent"]["node_processes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["pid"] == pid)
    };
    assert!(read().contains(&format!(">{pid}</td>")));
    assert!(agent_sees_pid());
    repo.update_node_status(&id, NodeStatus::Running, Some(pid.wrapping_add(1)))
        .unwrap();
    assert!(!read().contains(&format!(">{pid}</td>")));
    assert!(!agent_sees_pid());
    repo.update_node_status(&id, NodeStatus::Stopped, None)
        .unwrap();
    assert!(!read().contains(&format!(">{pid}</td>")));
    assert!(!agent_sees_pid());
    assert_eq!(server.state.metrics().history().len(), 1);
}

#[test]
fn agent_progress_never_bridges_stale_failed_or_unrelated_samples() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "fixture-agent", 26990);
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let token = repo
        .create_api_token(
            "local-fixture",
            vec![TokenPermission::HermesAgent(id.clone())],
            None,
        )
        .unwrap()
        .1;
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let write = |timestamp, port, ok, count, magic| {
        db.execute(
            "INSERT INTO node_samples (node_id, sampled_at_unix, endpoint, head_ok, block_height, peers_connected, observed_magic, client_version)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, 'private-fixture')",
            rusqlite::params![id, timestamp, format!("http://127.0.0.1:{port}"), ok, count, magic],
        ).unwrap();
    };
    let http = agent();
    let progress = || {
        let (status, raw) = mcp_call(&http, &server.base_url, &id, &token,
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"diagnose_node","arguments":{}}}).to_string());
        assert_eq!(status, 200);
        for secret in ["127.0.0.1", "private-fixture", &token, TOKEN] {
            assert!(!raw.contains(secret));
        }
        let data = serde_json::from_str::<serde_json::Value>(&raw).unwrap();
        let progress = data["result"]["structuredContent"]["progress"].clone();
        assert!(progress.is_object());
        progress
    };
    let current = Some(894_710_606_u64);
    write(now - 500, 26990, true, 71, current);
    assert!(progress()["height"].is_null());
    write(now - 30, 26990, true, 81, current);
    write(now - 26, 26990, true, 91, None);
    write(now - 23, 26990, true, 101, None);
    let p = progress();
    assert_eq!(p["height"], 100);
    assert_eq!(p["earlier_height"], 90);
    assert_eq!(p["peers"], 0);
    assert_eq!(p["configured_network"], "testnet");
    assert_eq!(p["network_identity"], "prior_match");
    assert!(p["prior_identity_age_seconds"]
        .as_u64()
        .is_some_and(|s| s >= 30));
    write(now - 21, 26992, true, 111, current);
    assert!(progress()["height"].is_null());
    write(now - 20, 26990, true, 121, None);
    assert!(progress()["earlier_height"].is_null());
    assert_eq!(progress()["network_identity"], "unverified");
    write(now - 18, 26990, false, 131, None);
    assert!(progress()["height"].is_null());
    write(now - 16, 26990, true, 141, None);
    assert!(progress()["earlier_height"].is_null());
    write(now - 14, 26990, true, 151, Some(860_833_102));
    assert!(progress()["height"].is_null());
    write(now - 12, 26990, true, 161, None);
    assert!(progress()["height"].is_null());
    let metrics = neo_nexus::web::api::chain_metric_rows(&server.state).unwrap();
    assert!(metrics[0].block_height.is_none() && metrics[0].observed_magic.is_none());
    write(now + 3600, 26990, true, 171, current);
    let future = progress();
    assert_eq!(future["network_identity"], "unavailable");
    for key in ["height", "earlier_height", "sample_age_seconds", "peers"] {
        assert!(future[key].is_null(), "{key}");
    }
}

#[test]
fn private_network_get_rechecks_the_viewers_session_after_a_blocked_read() {
    assert_blocked_get_respects_logout("/private-network", "Private labs");
}

#[test]
fn event_journal_rechecks_the_viewers_session_after_a_blocked_read() {
    assert_blocked_get_respects_logout("/events?limit=20", "Matching entries");
}

fn assert_blocked_get_respects_logout(path: &str, label: &str) {
    let server = spawn_server();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute_batch("PRAGMA journal_mode=DELETE").unwrap();
    let http = patient_agent();
    let base = &server.base_url;
    for same_session in [false, true] {
        let viewer = signed_in(&http, base);
        let logout = if same_session {
            viewer.clone()
        } else {
            signed_in(&http, base)
        };
        let url = format!("{base}{path}");
        db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let read = std::thread::spawn(move || get_page(&patient_agent(), &viewer, &url));
        std::thread::sleep(Duration::from_millis(65));
        let status = post_form_as(&http, &logout, &format!("{base}/logout"), "").status();
        db.execute_batch("COMMIT").unwrap();
        assert_eq!(status, 303);
        let reply = read.join().unwrap();
        if same_session {
            assert_eq!(reply.status(), 303);
            assert_eq!(reply.header("location"), Some("/login?expired=1"));
            assert!(reply.into_string().unwrap().is_empty());
        } else {
            assert_eq!(reply.status(), 200);
            assert!(reply.into_string().unwrap().contains(label));
        }
    }
}

#[test]
fn detail_keeps_an_unreadable_lab_identity_distinct_from_an_observer() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, data) = typed_replica(&server, &repo, "member-facts", 27252, NodeType::NeoRs);
    repo.update_node_status(&id, NodeStatus::Stopped, None)
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let profile = json!({"network_magic":111,"seed_nodes":[],"validators_count":1,
        "committee_public_keys":["fixture-member"],"consensus_enabled":false});
    db.execute(
        "INSERT INTO lab_members(node_id,magic,position,profile) VALUES (?1,111,0,?2)",
        rusqlite::params![id, profile.to_string()],
    )
    .unwrap();
    let client = patient_agent();
    let session = signed_in(&client, &server.base_url);
    let page = || {
        get_page(
            &client,
            &session,
            &format!("{}/nodes/{id}?tab=tab-security", server.base_url),
        )
        .into_string()
        .unwrap()
    };
    assert!(page().contains("This lab member does not sign blocks."));
    db.execute(
        "UPDATE lab_members SET wallet_digest='fixture', position=99 WHERE node_id=?1",
        [&id],
    )
    .unwrap();
    let invalid_position = page();
    assert!(invalid_position.contains("Whether this lab member signs blocks could not be read"));
    assert!(!invalid_position.contains("This lab member does not sign blocks."));
    db.execute(
        "UPDATE lab_members SET profile='not-json' WHERE node_id=?1",
        [&id],
    )
    .unwrap();
    let invalid_profile = page();
    assert!(invalid_profile.contains("the private lab profile could not be read"));
    assert!(!invalid_profile.contains("This lab member does not sign blocks."));
    assert_eq!(data.lock().unwrap().rpc_reads, 0);
}

#[test]
fn private_status_and_quorum_use_one_current_observation_per_member() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let (a, first) = typed_replica(&server, &repo, "lab-validator", 27250, NodeType::NeoRs);
    let (b, second) = typed_replica(&server, &repo, "lab-observer", 27251, NodeType::NeoGo);
    for (id, pos, validator) in [(&a, 0, true), (&b, 1, false)] {
        let profile = json!({"network_magic":111,"seed_nodes":[],"validators_count":1,
            "committee_public_keys":["fixture-member"],"consensus_enabled":validator});
        db.execute(
            "INSERT INTO lab_members(node_id,magic,position,profile,wallet_digest)
            VALUES (?1,111,?2,?3,?4)",
            rusqlite::params![id, pos, profile.to_string(), validator.then_some("fixture")],
        )
        .unwrap();
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let max = u64::from(u32::MAX);
    let write = |id: &str, at: u64, count: u64| {
        db.execute("INSERT INTO node_samples (node_id,sampled_at_unix,endpoint,head_ok,block_height,header_height,observed_magic)
             SELECT id,?2,'http://127.0.0.1:'||rpc_port,1,?3,?3,111 FROM nodes WHERE id=?1",
             rusqlite::params![id, at, count]).unwrap();
    };
    let status = || super::super::assistant::Chat::patient(&server, "").ask("私链状态");
    let fleet = || super::super::assistant::Chat::patient(&server, "").ask("节点列表");
    use neo_nexus::observe::{HealthState, NextStep, NodeHealth};
    let save = |state, since, at| {
        repo.save_node_health(&NodeHealth {
            node_id: a.clone(),
            state,
            since_unix: since,
            evaluated_at_unix: at,
            reason: "fixture verdict".into(),
            scope: None,
            cause: None,
            next: NextStep::here("Open", "/nodes"),
        })
        .unwrap();
    };
    save(HealthState::Healthy, now, now);
    write(&a, now, max);
    write(&b, now, max);
    let http = patient_agent();
    let session = signed_in(&http, &server.base_url);
    let lab = || {
        get_page(
            &http,
            &session,
            &format!("{}/private-network", server.base_url),
        )
        .into_string()
        .unwrap()
    };
    let first_page = status();
    let first_table = lab();
    assert!(first_table.contains("Valid samples 0") && first_table.contains("No valid sample"));
    let members = first_table.split_once(r#"class="lab-members""#).unwrap().1;
    let (rows, actions) = members.split_once(r#"class="lab-controls""#).unwrap();
    for heading in [
        "Node",
        "Duty",
        "Version",
        "Process",
        "Health",
        "Last height",
        "Peers",
        "Sample",
        "RPC",
        "P2P",
    ] {
        assert!(rows.contains(&format!(r#"data-label="{heading}""#)));
    }
    assert!(rows.contains("No valid sample"));
    assert!(actions.contains("Start stopped nodes") && actions.contains("Export launch pack"));
    assert_eq!(first_table.matches(">4294967294</td>").count(), 1);
    assert!(!first_table.contains(">Healthy</td>"));
    assert!(fleet().contains("历史评估 Healthy"));
    assert!(first_page.contains("有效采样 0") && first_page.contains("无法确定区块高度"));
    assert_eq!(first_page.matches("采样高度 4294967294").count(), 1);
    write(&a, now, max + 1);
    let valid = status();
    assert!(lab().contains(">4294967295</td>"));
    assert!(valid.contains("有效采样 1") && valid.contains("采样高度 4294967295"));
    assert!(lab().contains(">Healthy</td>"));
    for (since, at) in [(now + 600, now + 600), (now + 1, now)] {
        save(HealthState::Healthy, since, at);
        assert!(!lab().contains(">Healthy</td>"));
        assert!(!fleet().contains("历史评估 Healthy"));
    }
    save(HealthState::Healthy, now - 1, now - 1);
    assert!(!lab().contains(">Healthy</td>"));
    // A process verdict can be the only retained boundary.
    for (state, since, at) in [
        (HealthState::Stopped, now - 5, now),
        (HealthState::Starting, now - 5, now + 300),
        (HealthState::Stopped, now, now - 1),
    ] {
        save(state, since, at);
        assert!(!lab().contains(">4294967295</td>"));
        assert!(status().contains("有效采样 0"));
    }
    save(HealthState::Starting, now - 1, now - 1);
    assert!(lab().contains(">4294967295</td>"));
    db.execute(
        "UPDATE node_samples SET sampled_at_unix=?3 WHERE node_id=?1 AND block_height=?2",
        rusqlite::params![a, max, now - 10],
    )
    .unwrap();
    write(&a, now - 1, 357);
    db.execute(
        "UPDATE node_samples SET observed_magic=NULL WHERE node_id=?1 AND sampled_at_unix=?2",
        rusqlite::params![a, now],
    )
    .unwrap();
    assert!(!lab().contains(">4294967295</td>"));
    save(HealthState::Starting, now - 2, now - 2);
    assert!(lab().contains(">4294967295</td>"));
    save(HealthState::Stalled, now + 1, now);
    assert!(status().contains("有效采样 1"));
    assert!(!lab().contains(">Stalled</td>"));
    for state in [HealthState::Stalled, HealthState::Unreachable] {
        save(state, now, now);
        assert!(lab().contains(&format!(">{}</td>", state.label())));
        assert!(fleet().contains(&format!("历史评估 {}", state.label())));
    }
    save(HealthState::Healthy, now, now);
    db.execute(
        "INSERT INTO node_health_state(node_id,state,since_unix,evaluated_at_unix,reason,next_label)
         VALUES (?1,'fixture-invalid-verdict',?2,?2,'fixture','Read')",
        rusqlite::params![b, now],
    ).unwrap();
    let members = status();
    assert!(members.contains("有效采样 1") && members.contains("采样高度 4294967295"));
    assert!(!members.contains("采样高度 4294967294"));
    let overview = super::super::assistant::Chat::patient(&server, "").ask("共识概览");
    assert!(overview.contains("有效采样 1"));
    let page = lab();
    assert!(page.contains(">4294967295</td>") && page.contains("No valid sample"));
    let fleet_summary = fleet();
    assert!(fleet_summary.contains("历史评估 Healthy"));
    for content in [&members, &overview, &page, &fleet_summary] {
        assert!(!content.contains("fixture-invalid-verdict"));
    }
    for port in repo.list_nodes().unwrap().iter().map(|n| n.rpc_port) {
        assert!(!members.contains(&format!("RPC {port}")));
    }
    assert!(repo.list_node_health().is_err());
    db.execute("DELETE FROM node_health_state WHERE node_id=?1", [&b])
        .unwrap();
    db.execute(
        "INSERT INTO runtime_events (occurred_at_unix,node_id,kind,severity,message)
        VALUES (?1,?2,'node-started','info','fixture')",
        rusqlite::params![now, a],
    )
    .unwrap();
    assert!(!status().contains("采样高度 4294967295"));
    assert!(!lab().contains(">4294967295</td>"));
    assert!(!lab().contains(">Healthy</td>"));
    write(&a, now + 300, 357);
    let future = status();
    assert!(!lab().contains(">356</td>"));
    assert!(future.contains("时钟异常") && !future.contains("采样高度 356"));
    // The next policy has a 45 s freshness window. Sample the observer just
    // before pausing so elapsed fixture setup time cannot expire its history.
    write(
        &b,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
        max,
    );
    repo.save_rpc_health_monitor_policy(neo_nexus::rpc_health::RpcHealthMonitorPolicy {
        enabled: false,
        interval_seconds: 15,
    })
    .unwrap();
    assert!(status().contains("历史采样高度 4294967294"));
    assert!(lab().contains("Historical · "));
    repo.update_node_status(&a, NodeStatus::Stopped, None)
        .unwrap();
    assert!(!fleet().contains("历史评估 Healthy"));
    assert_eq!(
        first.lock().unwrap().rpc_reads + second.lock().unwrap().rpc_reads,
        0
    );
}

#[test]
fn registered_private_magic_limits_current_and_prior_evidence_without_new_probes() {
    use neo_nexus::observe::{HealthState, NextStep, NodeHealth};
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, chain) = typed_replica(&server, &repo, "registered-source", 27253, NodeType::NeoRs);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let http = patient_agent();
    let session = signed_in(&http, &server.base_url);
    let call = |name: &str| {
        let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":{}}});
        let (code, raw) = mcp_call(&http, &server.base_url, &id, TOKEN, &body.to_string());
        assert_eq!(code, 200);
        serde_json::from_str::<Value>(&raw).unwrap()["result"].clone()
    };
    let diagnostic = || call("diagnose_node")["structuredContent"].clone();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let write = |age: u64, count: u32, magic: Option<u32>| {
        db.execute("INSERT INTO node_samples(node_id,sampled_at_unix,endpoint,head_ok,head_latency_ms,block_height,header_height,observed_magic)
        SELECT id,?2,'http://127.0.0.1:'||rpc_port,1,8,?3,?3,?4 FROM nodes WHERE id=?1",
           rusqlite::params![id,now-age,count,magic]).unwrap();
    };
    repo.save_node_health(&NodeHealth {
        node_id: id.clone(),
        state: HealthState::Healthy,
        since_unix: now - 30,
        evaluated_at_unix: now,
        reason: "fixture".into(),
        cause: None,
        scope: None,
        next: NextStep::here("Read", "/logs"),
    })
    .unwrap();
    write(24, 355, Some(112));
    let unknown = diagnostic();
    assert_eq!(unknown["progress"]["network_identity"], "unverified");
    assert_eq!(unknown["progress"]["height"], 354);
    let profile = json!({"network_magic":111,"seed_nodes":[],"validators_count":1,
        "committee_public_keys":["fixture-member"],"consensus_enabled":false});
    db.execute(
        "INSERT INTO lab_members(node_id,magic,position,profile) VALUES (?1,111,0,?2)",
        rusqlite::params![id, profile.to_string()],
    )
    .unwrap();
    let monitoring = || {
        get_page(
            &http,
            &session,
            &format!("{}/nodes/{id}?tab=tab-monitoring", server.base_url),
        )
        .into_string()
        .unwrap()
    };
    let conflict = || {
        let report = diagnostic();
        assert_eq!(report["health"]["current"], false);
        assert!(report["progress"]["height"].is_null());
        let rows = neo_nexus::web::api::chain_metric_rows(&server.state).unwrap();
        assert!(rows[0].block_height.is_none() && rows[0].health_state.is_none());
        assert!(monitoring().contains("The last network reading differs"));
    };
    conflict();
    // A later sparse round can be written in the same second.
    write(24, 355, None);
    conflict();
    write(18, 356, None);
    conflict();
    write(7, 357, Some(111));
    let recovered = diagnostic();
    assert_eq!(recovered["progress"]["height"], 356);
    assert!(recovered["progress"]["earlier_height"].is_null());
    assert_eq!(recovered["progress"]["network_identity"], "unverified");
    assert_eq!(recovered["health"]["current"], true);
    let page = monitoring();
    assert!(!page.contains("Recorded block index") && !page.contains("Recorded RPC head latency"));
    let rows = neo_nexus::web::api::chain_metric_rows(&server.state).unwrap();
    assert_eq!(rows[0].block_height, Some(357));
    write(6, 358, None);
    let page = monitoring();
    assert!(page.contains("Recorded block index") && page.contains("Recorded RPC head latency"));
    write(5, 359, Some(112));
    write(5, 360, None);
    write(4, 361, Some(111));
    assert!(diagnostic()["progress"]["earlier_height"].is_null());
    assert!(!monitoring().contains("Recorded block index"));
    assert_eq!(chain.lock().unwrap().rpc_reads, 0);
    chain.lock().unwrap().other_chain = true;
    let status = call("get_node_status").to_string();
    assert!(status.contains("network mismatch") && status.contains("Block Height: unknown"));
    assert_eq!(chain.lock().unwrap().rpc_reads, 2);
}

#[test]
fn only_n3_diagnoses_recommend_the_n3_block_cache_when_the_lab_is_unknown() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let http = agent();
    for (kind, name, port) in [
        (NodeType::NeoRs, "unregistered-n3", 27247),
        (NodeType::NeoXGeth, "unregistered-geth", 27248),
        (NodeType::NeoXReth, "unregistered-reth", 27249),
    ] {
        let (id, data) = typed_replica(&server, &repo, name, port, kind);
        repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
            .unwrap();
        let (code, raw) = mcp_call(
            &http,
            &server.base_url,
            &id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"diagnose_node","arguments":{}}}"#,
        );
        assert_eq!(code, 200);
        let result = serde_json::from_str::<Value>(&raw).unwrap();
        let report = &result["result"]["structuredContent"];
        assert_eq!(report["cache_conflict_checked"], false);
        assert!(report["cache_conflict"].is_null() && report["cache_backfill"].is_null());
        assert_eq!(
            raw.contains("get_block_cache_review"),
            kind == NodeType::NeoRs
        );
        assert_eq!(data.lock().unwrap().rpc_reads, 0);
    }
}

#[test]
fn a_local_drop_gives_health_and_mcp_the_same_read_only_check() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "lower-tip", 27240);
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (age, count) in [(61, 211), (31, 179), (1, 179)] {
        db.execute("INSERT INTO node_samples (node_id,sampled_at_unix,endpoint,head_ok,block_height,header_height,peers_connected,observed_magic)
            VALUES (?1,?2,'http://127.0.0.1:27240',1,?3,?3,6,894710606)",
            rusqlite::params![id,now-age,count]).unwrap();
    }
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let check = |expected: bool| {
        let page = get_page(
            &http,
            &session,
            &format!("{}/nodes/{id}?tab=tab-status", server.base_url),
        )
        .into_string()
        .unwrap();
        let (code, raw) = mcp_call(
            &http,
            &server.base_url,
            &id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"diagnose_node","arguments":{}}}"#,
        );
        assert_eq!(code, 200);
        let data = serde_json::from_str::<Value>(&raw).unwrap();
        let report = &data["result"]["structuredContent"];
        let hint = "Block index 178 is below an earlier reading of 210";
        assert_eq!(page.contains(hint), expected);
        let actions = report["recommended_checks"].as_array().unwrap();
        assert_eq!(
            actions
                .iter()
                .any(|a| a["tool"].is_null() && a["text"].as_str().unwrap().contains(hint)),
            expected
        );
        assert_eq!(report["progress"]["height"], 178);
        assert!(!raw.contains("127.0.0.1"));
    };
    check(true);
    for (headers, peers, expected) in [
        (None, Some(6), true),
        (Some(179), None, true),
        (Some(185), Some(6), true),
        (Some(179), Some(0), false),
        (Some(u32::MAX), Some(6), false),
        (Some(178), Some(6), false),
        (Some(179), Some(6), true),
    ] {
        db.execute(
            "UPDATE node_samples SET header_height=?1,peers_connected=?2 WHERE sampled_at_unix=?3",
            rusqlite::params![headers, peers, now - 1],
        )
        .unwrap();
        check(expected);
    }
    db.execute(
        "UPDATE node_samples SET head_ok=0 WHERE sampled_at_unix=?1",
        [now - 31],
    )
    .unwrap();
    check(false);
}

#[test]
fn a_restart_cannot_be_buried_under_activity_or_cross_over_to_another_node() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let id = create_node(&server.db_path, "Busy-a", 27120);
    let other = create_node(&server.db_path, "Busy-b", 27122);
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let get = |path: &str| {
        get_page(&http, &session, &format!("{}{path}", server.base_url))
            .into_string()
            .unwrap()
    };
    let diagnosis = || {
        let (code, text) = mcp_call(
            &http,
            &server.base_url,
            &id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"diagnose_node","arguments":{}}}"#,
        );
        assert_eq!(code, 200);
        assert!(!text.contains("fixture.internal") && !text.contains("fixture-secret"));
        serde_json::from_str::<Value>(&text).unwrap()["result"]["structuredContent"].clone()
    };
    for (node, port) in [(&id, 27120), (&other, 27122)] {
        repo.update_node_status(node, NodeStatus::Running, None)
            .unwrap();
        db.execute("INSERT INTO node_samples (node_id,sampled_at_unix,endpoint,head_ok,block_height,observed_magic)
            VALUES (?1,?2,?3,1,11,894710606)",rusqlite::params![node,now-10,format!("http://127.0.0.1:{port}")]).unwrap();
    }
    repo.save_node_health(&NodeHealth {
        node_id: id.clone(),
        state: HealthState::Healthy,
        since_unix: now - 20,
        evaluated_at_unix: now - 10,
        scope: None,
        cause: None,
        reason: "token=fixture-secret at fixture.internal".into(),
        next: NextStep::here("Open", "/nodes"),
    })
    .unwrap();
    let event = |kind: &str, at: u64| {
        db.execute(
            "INSERT INTO runtime_events (occurred_at_unix,node_id,kind,severity,message)
            VALUES (?1,?2,?3,'info','fixture')",
            rusqlite::params![at, id, kind],
        )
        .unwrap();
    };
    event("node-started", now - 11);
    let first = diagnosis();
    assert_eq!(first["progress"]["height"], 10);
    assert_eq!(first["progress"]["network_identity"], "matched");
    assert_eq!(first["health"]["current"], true);
    for at in [now - 10, now - 9] {
        event("node-restarted", at);
        for _ in 0..28 {
            event("node-updated", now - 6)
        }
        let report = diagnosis();
        assert!(report["progress"]["height"].is_null());
        assert_eq!(report["health"]["current"], false);
        assert!(report["health"]["state"].is_null());
        let detail = get(&format!("/nodes/{id}?tab=tab-status"));
        assert!(!review(&detail).contains("Block index</dt>"));
        for page in ["/", "/nodes"] {
            assert_eq!(
                get(page).matches(r#"class="mono">10</div>"#).count(),
                1,
                "{page}"
            );
        }
        let rows = neo_nexus::web::api::chain_metric_rows(&server.state).unwrap();
        assert!(rows
            .iter()
            .find(|r| r.node_id == id)
            .unwrap()
            .block_height
            .is_none());
        assert_eq!(
            rows.iter()
                .find(|r| r.node_id == other)
                .unwrap()
                .block_height,
            Some(11)
        );
    }
    db.execute(
        "INSERT INTO node_samples (node_id,sampled_at_unix,endpoint,head_ok,block_height)
        VALUES (?1,?2,'http://127.0.0.1:27120',1,12)",
        rusqlite::params![id, now - 5],
    )
    .unwrap();
    let report = diagnosis();
    assert_eq!(report["progress"]["height"], 11);
    assert_eq!(report["progress"]["network_identity"], "unverified");
    assert!(report["progress"]["earlier_height"].is_null());
    assert_eq!(report["health"]["current"], false);
}

#[test]
fn historical_alerts_stay_out_of_fleet_and_health_after_restart() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let get = |path: &str| {
        get_page(&http, &session, &format!("{}{path}", server.base_url))
            .into_string()
            .unwrap()
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let id = create_node(&server.db_path, "Local-alert", 27138);
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute(
        "INSERT INTO runtime_events (occurred_at_unix,node_id,kind,severity,message)
        VALUES (?1,?2,'node-restarted','info','fixture')",
        rusqlite::params![now - 20, id],
    )
    .unwrap();
    let save = |at| {
        repo.save_node_health(&neo_nexus::observe::NodeHealth {
            node_id: id.clone(),
            state: neo_nexus::observe::HealthState::Unreachable,
            since_unix: at,
            evaluated_at_unix: at,
            reason: "connection test alert".into(),
            scope: None,
            cause: None,
            next: neo_nexus::observe::NextStep::here("Read", "/logs"),
        })
        .unwrap()
    };
    for at in [now - 21, now - 20, now + 60] {
        save(at);
        for path in ["/", "/nodes"] {
            let page = get(path);
            if path == "/" {
                assert!(page.contains("Fleet totals reflect the time this page loaded"));
                assert!(page.contains("No active alert at page load"));
                assert!(
                    page.contains(r#"stat-value">0</div><div class="stat-label">Need attention"#)
                );
                assert!(page
                    .contains(r#"stat-value">1</div><div class="stat-label">No current verdict"#));
            }
            assert!(
                page.contains("No current verdict")
                    && !page.contains("connection test alert")
                    && !page.contains(">Unreachable</span>"),
                "{path}"
            );
        }
        let page = get(&format!("/nodes/{id}?tab=tab-status"));
        assert!(
            page.contains("No current chain verdict") && !page.contains("connection test alert")
        );
        assert_eq!(
            repo.load_node_health(&id)
                .unwrap()
                .unwrap()
                .evaluated_at_unix,
            at
        );
    }
    save(now - 3);
    for path in ["/", "/nodes", &format!("/nodes/{id}?tab=tab-status")] {
        let page = get(path);
        assert!(page.contains(">Unreachable</span>"), "{path}");
        if path == "/" {
            assert!(page.contains(r#"stat-value">1</div><div class="stat-label">Need attention"#));
            assert!(
                page.contains(r#"stat-value">0</div><div class="stat-label">No current verdict"#)
            );
        }
        if path != "/nodes" {
            assert!(page.contains("connection test alert"), "{path}");
        }
    }
}

#[test]
fn same_time_and_height_do_not_bind_reports_and_counts_have_consistent_units() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let get = |path: &str| {
        get_page(&http, &session, &format!("{}{path}", server.base_url))
            .into_string()
            .unwrap()
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let first = create_node(&server.db_path, "Local-one", 27134);
    let second = create_node(&server.db_path, "Local-two", 27136);
    for (id, port, peers) in [(&first, 27134, 0), (&second, 27136, 2)] {
        repo.update_node_status(id, NodeStatus::Running, None)
            .unwrap();
        repo.save_node_health(&NodeHealth {
            node_id: id.clone(),
            state: HealthState::Healthy,
            since_unix: now - 20,
            evaluated_at_unix: now - 10,
            scope: None,
            cause: None,
            reason: "Fresh fixture".into(),
            next: NextStep::here("Open", "/nodes"),
        })
        .unwrap();
        db.execute("INSERT INTO node_samples (node_id,sampled_at_unix,endpoint,head_ok,block_height,header_height,
        peers_connected,observed_magic,client_version,mempool_verified,mempool_unverified,mempool_capacity)
        VALUES (?1,?2,?3,1,1,1,?4,894710606,'private-fixture',0,2,50000)",
            rusqlite::params![id,now-10,format!("http://127.0.0.1:{port}"),peers]).unwrap();
    }
    for (id, peers) in [(&first, 0), (&second, 2), (&first, 0)] {
        let page = get(&format!("/nodes/{id}?tab=tab-status"));
        let panel = review(&page);
        assert!(panel.contains("Block index</dt><dd>0</dd>"));
        assert!(panel.contains(&format!("Peers</dt><dd>{peers}</dd>")));
        assert!(panel.contains("operator console") && panel.contains("time and height"));
        assert!(page.contains("0 verified") && page.contains("2 unverified"));
        assert!(!page.contains("0 queued") && !page.contains("private-fixture"));
    }
    let count_indexes = |path: &str| {
        let html = get(path);
        assert!(html.contains(">Block index</th>"));
        html.matches(r#"class="mono">0</div>"#).count()
    };
    for path in ["/", "/nodes"] {
        assert_eq!(count_indexes(path), 2, "{path}");
    }
    db.execute(
        "UPDATE node_samples SET endpoint='prior-source' WHERE node_id=?1",
        [&first],
    )
    .unwrap();
    assert_eq!(count_indexes("/nodes"), 1);
    let metrics = neo_nexus::web::api::chain_metric_rows(&server.state).unwrap();
    assert_eq!(
        metrics
            .iter()
            .find(|r| r.node_id == first)
            .unwrap()
            .block_height,
        None
    );
    assert_eq!(
        metrics
            .iter()
            .find(|r| r.node_id == second)
            .unwrap()
            .block_height,
        Some(1)
    );
    db.execute(
        "UPDATE node_samples SET sampled_at_unix=?1 WHERE node_id=?2",
        rusqlite::params![now - 301, second],
    )
    .unwrap();
    for path in ["/", "/nodes"] {
        assert_eq!(count_indexes(path), 0, "{path}");
    }
}

#[test]
fn diagnosis_uses_one_nodes_history_and_stops_at_network_or_lifecycle_changes() {
    use neo_nexus::core::node_health::{fleet_chain_view, node_chain_view, ReferenceHead};
    use neo_nexus::observe::{HealthTransition, NextStep, NodeHealth};

    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let a = create_node(&server.db_path, "fixture-alpha", 26972);
    let b = create_node(&server.db_path, "fixture-beta", 26974);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for id in [&a, &b] {
        repo.update_node_status(id, NodeStatus::Running, None)
            .unwrap();
    }
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let write = |id: &str, age: u64, port: u16, head: bool, count: u64, magic: Option<u64>| {
        db.execute(
            "INSERT INTO node_samples (node_id, sampled_at_unix, endpoint, head_ok,
             block_height, header_height, peers_connected, observed_magic, client_version)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, 3, ?6, 'private-fixture')",
            rusqlite::params![
                id,
                now - age,
                format!("http://127.0.0.1:{port}"),
                head,
                count,
                magic
            ],
        )
        .unwrap();
    };
    let testnet = Some(894_710_606);
    write(&a, 120, 26972, true, 21, testnet);
    write(&a, 31, 26972, true, 41, None);
    write(&b, 30, 26974, true, 81, testnet);
    let nodes = repo.list_nodes().unwrap();
    let fleet = fleet_chain_view(&repo, &nodes, now).unwrap();
    let single = node_chain_view(&repo, &nodes, &a, now).unwrap().unwrap();
    let fleet_a = fleet.iter().find(|v| v.node_id == a).unwrap();
    assert_eq!(single.reference, fleet_a.reference);
    assert!(matches!(
        single.reference,
        ReferenceHead::Known { height: 81, .. }
    ));
    assert_eq!(single.derived, fleet_a.derived);
    assert_eq!(single.latest, fleet_a.latest);
    assert!(node_chain_view(&repo, &nodes, "missing", now)
        .unwrap()
        .is_none());
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let read = |id: &str| {
        let url = format!(
            "{}/nodes/{id}?tab=tab-status&network=mainnet",
            server.base_url
        );
        let page = get_page(&http, &session, &url).into_string().unwrap();
        let panel = review(&page);
        for private in [
            "private-fixture",
            "fixture-alpha",
            "fixture-beta",
            "127.0.0.1",
            &a,
            &b,
            TOKEN,
            &session,
        ] {
            assert!(!panel.contains(private));
        }
        panel.to_owned()
    };
    let first = read(&a);
    assert!(first.contains("Last network match"));
    assert!(first.contains("Block index</dt><dd>40</dd>"));
    assert!(read(&b).contains("Block index</dt><dd>80</dd>"));
    assert_eq!(read(&a).matches("node.diagnose").count(), 1);

    // A persisted process state alone must cut off the peer's samples
    // and any sparse identity before computing the other node's gap.
    let check_peer = |expected| {
        let all = fleet_chain_view(&repo, &nodes, now).unwrap();
        let view = node_chain_view(&repo, &nodes, &a, now).unwrap().unwrap();
        assert_eq!(
            view.reference,
            all.iter().find(|v| v.node_id == a).unwrap().reference
        );
        assert_eq!(view.derived.head_lag, expected);
    };
    for (state, since, evaluated) in [
        (HealthState::Stopped, now - 40, now - 30),
        (HealthState::Starting, now - 2, now - 36),
        (HealthState::Starting, now - 20, now + 15),
        (HealthState::Starting, now - 14, now - 14),
    ] {
        repo.save_node_health(&NodeHealth {
            node_id: b.clone(),
            state,
            since_unix: since,
            evaluated_at_unix: evaluated,
            reason: "fixture".into(),
            cause: None,
            scope: None,
            next: NextStep::here("Read", "/logs"),
        })
        .unwrap();
        check_peer(None);
    }
    write(&b, 12, 26974, true, 82, None);
    check_peer(None);
    write(&b, 10, 26974, true, 83, testnet);
    check_peer(Some(42));
    // A corrupt peer loses its reference. Its own full read stays strict.
    for invalid in [
        "since_unix=-1",
        "evaluated_at_unix='invalid'",
        "state='invalid'",
        "state='healthy', since_unix='invalid'",
        "reason=x'81'",
        "scope=x'81'",
        "cause=x'81'",
        "next_label=x'81'",
        "next_href=x'81'",
    ] {
        db.execute(
            &format!("UPDATE node_health_state SET {invalid} WHERE node_id=?1"),
            [&b],
        )
        .unwrap();
        assert_eq!(
            node_chain_view(&repo, &nodes, &a, now)
                .unwrap()
                .unwrap()
                .derived
                .head_lag,
            None
        );
        assert!(fleet_chain_view(&repo, &nodes, now).is_err());
        assert!(node_chain_view(&repo, &nodes, &b, now).is_err());
        assert!(repo.list_node_health().is_err());
        let rows = neo_nexus::web::api::chain_metric_rows(&server.state).unwrap();
        assert_eq!(
            rows.iter().find(|r| r.node_id == a).unwrap().block_height,
            Some(41)
        );
        assert!(rows
            .iter()
            .find(|r| r.node_id == b)
            .unwrap()
            .block_height
            .is_none());
        assert!(repo.workspace_node_inventory().is_err());
        let page = get_page(&http, &session, &format!("{}/nodes", server.base_url))
            .into_string()
            .unwrap();
        assert!(page.contains(r#"<div class="mono">40</div>"#), "{invalid}");
        assert!(!page.contains(r#"<div class="mono">82</div>"#), "{invalid}");
        db.execute(
            "UPDATE node_health_state SET state='starting', since_unix=?2, evaluated_at_unix=?2,
             reason='fixture', scope=NULL, cause=NULL, next_label='Read', next_href='/logs' WHERE node_id=?1",
            rusqlite::params![b, now - 14],
        )
        .unwrap();
    }
    check_peer(Some(42));
    write(&b, 8, 26974, true, 84, Some(860_833_102));
    write(&b, 8, 26974, true, 85, None);
    assert!(read(&b).contains("The last network reading differs"));

    // A return to the old port cannot stitch the two histories together.
    write(&a, 27, 26976, true, 101, testnet);
    write(&a, 25, 26972, true, 51, None);
    assert!(read(&a).contains("Network identity unverified"));
    write(&a, 23, 26972, true, 61, testnet);
    write(&a, 21, 26972, false, 71, None);
    let failed = read(&a);
    assert!(failed.contains("No usable block count in the latest sample"));
    assert!(!failed.contains("Block index"));
    write(&a, 19, 26972, true, 81, None);
    assert!(read(&a).contains("Network identity unverified"));
    write(&a, 17, 26972, true, 91, testnet);
    repo.record_health_transition(&HealthTransition {
        node_id: a.clone(),
        at_unix: now - 15,
        from: Some(HealthState::Stopped),
        to: HealthState::Starting,
        reason: "fixture".into(),
    })
    .unwrap();
    assert!(!read(&a).contains("Block index"));
    write(&a, 13, 26972, true, 101, None);
    assert!(read(&a).contains("Network identity unverified"));
    write(&a, 11, 26972, true, 111, testnet);

    repo.update_node_status(&a, NodeStatus::Stopped, None)
        .unwrap();
    let node = repo.node_by_name_or_id(&a).unwrap();
    let settings = NewNode {
        name: node.name.clone(),
        node_type: node.node_type,
        network: Network::Mainnet,
        binary_path: node.binary_path.clone(),
        args: vec![],
        runtime_version: node.runtime_version.clone(),
        storage_engine: node.storage_engine,
        rpc_port: node.rpc_port,
        p2p_port: node.p2p_port,
        ws_port: None,
    };
    repo.update_node_network(&node, &settings).unwrap();
    repo.update_node_status(&a, NodeStatus::Running, None)
        .unwrap();
    let changed = read(&a);
    assert!(changed.contains("N3 · mainnet · Read only"));
    assert!(changed.contains("The last network reading differs from the selected network"));
    assert!(!changed.contains("Block index"));
    assert!(read(&b).contains("N3 · testnet · Read only"));
    write(&a, 6, 26972, true, 121, Some(860_833_102));
    assert!(read(&a).contains("Block index</dt><dd>120</dd>"));
    repo.save_rpc_health_monitor_policy(RpcHealthMonitorPolicy {
        enabled: false,
        interval_seconds: 30,
    })
    .unwrap();
    let off = read(&a);
    assert!(off.contains("Monitoring is off"));
    assert!(!off.contains("Block index"));
    repo.save_node_health(&neo_nexus::observe::NodeHealth {
        node_id: a.clone(),
        state: HealthState::Healthy,
        since_unix: now - 10,
        evaluated_at_unix: now - 10,
        reason: "Stored verdict".into(),
        scope: None,
        cause: None,
        next: neo_nexus::observe::NextStep::External {
            text: "Review".into(),
        },
    })
    .unwrap();
    let page = get_page(
        &http,
        &session,
        &format!("{}/nodes/{a}?tab=tab-status", server.base_url),
    )
    .into_string()
    .unwrap();
    let health = page
        .split_once(r#"class="node-health""#)
        .unwrap()
        .1
        .split_once("How it got here")
        .unwrap()
        .0;
    assert!(
        !health.contains("private-fixture"),
        "inactive monitor still showed sample details"
    );
}

#[test]
fn live_telemetry_respects_limits_and_only_releases_current_counters() {
    use axum::http::StatusCode;
    use std::sync::{
        atomic::{AtomicU8, Ordering::SeqCst},
        Mutex,
    };

    let server = spawn_server();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let mode = Arc::new(AtomicU8::new(0));
    let fixture = mode.clone();
    let rpc = Router::new().route("/", post(move |Json(req): Json<Value>| {
        let method = req["method"].as_str().unwrap().to_owned();
        seen.lock().unwrap().push(method.clone());
        let mode = fixture.load(SeqCst);
        async move {
            let id = &req["id"];
            let mut status = StatusCode::OK;
            let body = match (mode, method.as_str()) {
                (1, _) => json!({"id":id,"error":{"code":-32603,"message":"fixture-private","data":"z".repeat(262144)}}),
                (2, "getpeers") | (3,"getrawmempool") => {
                    status = StatusCode::TOO_MANY_REQUESTS;
                    json!({"id":null,"error":{"code":-32001,"message":"Too many requests"}})
                }
                (4, "getpeers") | (5,"getrawmempool") => json!({"id":id,"error":{"code":-32001,"message":"Too many requests"}}),
                (_, "getpeers") => json!({"id":id,"result":{"connected":[{"address":"fixture-private","port":123}],"bad":[]}}),
                (_, "getconnectioncount") => json!({"id":id,"result":2}),
                (_, "getrawmempool") => json!({"id":id,"result":{"verified":[],"unverified":["fixture-private"]}}),
                _ => json!({"id":id,"error":{"code":-32601,"message":"unsupported"}}),
            };
            (status, Json(body))
        }
    }));
    let port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, rpc).await.unwrap() });
        port
    });
    let id = create_node(&server.db_path, "telemetry", port);
    let repository = Repository::open(&server.db_path).unwrap();
    repository
        .save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let http = patient_agent();
    let call = |name: &str| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name}});
        let (status, body) = mcp_call(&http, &server.base_url, &id, TOKEN, &req.to_string());
        assert_eq!(status, 200);
        assert!(body.len() < 1024);
        assert!(
            !["fixture-private", "127.0.0.1", "endpoint", "sample_peers"]
                .iter()
                .any(|s| body.contains(s))
        );
        serde_json::from_str::<Value>(&body).unwrap()
    };
    let tools = ["get_peer_health", "get_mempool_status"];
    for name in tools {
        assert_eq!(call(name)["error"]["code"], -32000);
    }
    assert!(calls.lock().unwrap().is_empty());
    repository
        .update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    let view = |name: &str| {
        serde_json::from_str::<Value>(call(name)["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    // An invalid cookie alongside a valid bearer is not the source of authorization.
    let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tools[0]}});
    let mixed = into_response(
        http.post(&format!("{}/api/nodes/{id}/mcp", server.base_url))
            .set("authorization", &format!("Bearer {TOKEN}"))
            .set("cookie", "neonexus_session=expired")
            .set("content-type", "application/json")
            .send_string(&req.to_string()),
    );
    assert_eq!(mixed.status(), 200);
    assert!(mixed.into_string().unwrap().contains("connected_count"));
    let peer = view(tools[0]);
    assert_eq!(peer["connected_count"], 1);
    assert_eq!(peer["bad_count"], 0);
    assert!(peer["unconnected_count"].is_null());
    assert_eq!(peer["connectivity"], "sparse");
    let pool = view(tools[1]);
    assert_eq!(pool["verified_count"], 0);
    assert_eq!(pool["unverified_count"], 1);
    assert_eq!(pool["total_count"], 1);
    mode.store(1, SeqCst);
    for name in tools {
        let error = call(name);
        assert_eq!(error["error"]["code"], -32000);
        assert!(error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("No usable RPC reply"));
    }
    let session = signed_in(&http, &server.base_url);
    let url = format!(
        "{}/nodes/{id}?tab=tab-networking&probe=chain",
        server.base_url
    );
    for case in 2..=5 {
        mode.store(case, SeqCst);
        calls.lock().unwrap().clear();
        let page = get_page(&http, &session, &url).into_string().unwrap();
        let asked = std::mem::take(&mut *calls.lock().unwrap());
        match case {
            2 => assert_eq!(asked, ["getpeers"]),
            3 => assert_eq!(asked, ["getpeers", "getrawmempool"]),
            4 => {
                assert!(asked.starts_with(&[
                    "getpeers".into(),
                    "getconnectioncount".into(),
                    "getrawmempool".into()
                ]));
                assert!(page.contains("connected: 2"));
            }
            _ => {
                assert_eq!(
                    asked
                        .iter()
                        .filter(|m| m.as_str() == "getrawmempool")
                        .count(),
                    1
                );
                assert!(asked.len() > 2);
            }
        }
        if case != 4 {
            assert!(page.contains("RPC request limit reached"));
        }
        if case <= 3 {
            assert!(page.contains("Probe stopped"));
        }
    }
}

#[test]
fn governance_and_designation_stop_at_request_boundaries() {
    use axum::http::StatusCode;
    use std::sync::{
        atomic::{AtomicU8, Ordering::SeqCst},
        mpsc, Mutex,
    };
    use tokio::sync::Notify;
    let server = spawn_server();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let mode = Arc::new(AtomicU8::new(0));
    let fixture = mode.clone();
    let (started, wait) = mpsc::channel();
    let release = Arc::new(Notify::new());
    let gate = release.clone();
    let rpc = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let method = req["method"].as_str().unwrap().to_owned();
            let step = {
                let mut calls = seen.lock().unwrap();
                calls.push(method.clone());
                calls.len()
            };
            let case = fixture.load(SeqCst);
            let gate = gate.clone();
            let started = started.clone();
            async move {
                let id = &req["id"];
                let mut status = StatusCode::OK;
                let body = match (case, method.as_str()) {
                    (_, "getpeers") => json!({"id":id,"result":{"connected":[]}}),
                    (_, "getrawmempool") => json!({"id":id,"result":[]}),
                    (0, "getblockcount") => {
                        status = StatusCode::TOO_MANY_REQUESTS;
                        json!({"id":null,"error":{"code":-32001,"message":"Too many requests"}})
                    }
                    (1, "getblockcount") => {
                        status = StatusCode::UNAUTHORIZED;
                        json!({"id":null,"error":{"code":-600,"message":"Access denied"}})
                    }
                    (2 | 3, "getblockcount") if step == usize::from(case) + 1 => {
                        started.send(()).unwrap();
                        gate.notified().await;
                        json!({"id":id,"result":1})
                    }
                    _ => json!({"id":id,"error":{"code":-32601,"message":"unsupported"}}),
                };
                (status, Json(body))
            }
        }),
    );
    let port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, rpc).await.unwrap() });
        port
    });
    let id = create_node(&server.db_path, "governance-probe", port);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.set_node_role(&id, Some(neo_nexus::roles::NodeRole::Oracle))
        .unwrap();
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    let mut observed = Vec::new();
    for case in 0..=3 {
        mode.store(case, SeqCst);
        let session = signed_in(&agent(), &server.base_url);
        let cookie = session.clone();
        let url = format!(
            "{}/nodes/{id}?tab=tab-networking&probe=chain",
            server.base_url
        );
        let read = std::thread::spawn(move || get_page(&patient_agent(), &cookie, &url));
        if case >= 2 {
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            let logout = format!("{}/logout", server.base_url);
            assert_eq!(post_form_as(&agent(), &session, &logout, "").status(), 303);
            release.notify_one();
        }
        let response = read.join().unwrap();
        assert_eq!(response.status(), if case < 2 { 200 } else { 303 });
        if case == 0 {
            assert!(response
                .into_string()
                .unwrap()
                .contains("RPC request limit reached"));
        }
        let asked = std::mem::take(&mut *calls.lock().unwrap());
        observed.push(asked);
    }
    let short = vec!["getpeers", "getrawmempool", "getblockcount"];
    let mut full = short.clone();
    full.push("getblockcount");
    assert_eq!(observed, [short.clone(), full.clone(), short, full]);
}

#[test]
fn old_journal_text_is_masked_on_every_read_surface_without_rewriting_history() {
    use neo_nexus::events::{EventKind, EventSeverity, NewRuntimeEvent};

    let server = spawn_server();
    let id = create_node(&server.db_path, "journal-target", 0);
    let repo = Repository::open(&server.db_path).unwrap();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let raw = "fixture-disk http://fixture-marker.internal/path\ntoken=fixture-password\n{\"access_token\":\"fixture-inner\"}\nAuthorization:\nBearer fixture-session";
    let event = repo
        .record_event(NewRuntimeEvent {
            node_id: Some(id.clone()),
            node_name: Some("fixture-name.internal".into()),
            kind: EventKind::RpcConsoleCommand,
            severity: EventSeverity::Warning,
            message: raw.into(),
        })
        .unwrap();
    repo.record_event(NewRuntimeEvent {
        node_id: Some(id.clone()),
        node_name: Some("journal-target".into()),
        kind: EventKind::NodeRestarted,
        severity: EventSeverity::Info,
        message: "fixture-restart endpoint=fixture-local:20333".into(),
    })
    .unwrap();
    let read = |path: &str| {
        get_page(&http, &session, &format!("{}{path}", server.base_url))
            .into_string()
            .unwrap()
    };
    let detail = read(&format!("/nodes/{id}?tab=tab-status"));
    // The same command appears in the activity table and the RPC console history.
    assert_eq!(detail.matches("fixture-disk").count(), 2);
    for (surface, page) in [
        ("home", read("/")),
        ("events", read("/events")),
        ("detail", detail),
        (
            "assistant",
            super::super::assistant::Chat::patient(&server, &id).ask("事件记录 4"),
        ),
    ] {
        assert!(
            page.contains("fixture-disk") && page.contains("fixture-restart"),
            "{surface}"
        );
        for marker in [
            "fixture-marker",
            "fixture-name",
            "fixture-password",
            "fixture-inner",
            "fixture-session",
            "fixture-local",
        ] {
            assert!(!page.contains(marker), "{surface}: {marker}");
        }
    }
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let original: String = db
        .query_row(
            "SELECT message FROM runtime_events WHERE id=?1",
            [event.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(original, raw);
}

#[test]
fn refused_console_methods_are_bounded_in_mcp_and_in_the_journal() {
    let server = spawn_server();
    let id = create_node(&server.db_path, "console-refusals", 0);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let http = agent();
    for (index, method) in [
        "sendrawtransaction".into(),
        "x".repeat(240 * 1024),
        "汉".repeat(80 * 1024),
        "host=fixture-node".into(),
        "a\nfixture-note".into(),
    ]
    .into_iter()
    .enumerate()
    {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"query_node_rpc","arguments":{"method":method,
                "params":["x",r#"{"token":"fixture-secret"}"#]}
        }});
        let (status, body) = mcp_call(&http, &server.base_url, &id, TOKEN, &request.to_string());
        assert_eq!(status, 200);
        let response: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(response["error"]["code"], -32000);
        assert!(body.contains("not permitted in the read-only RPC console"));
        let (count, bytes, entry): (usize, usize, String) = db.query_row(
            "SELECT COUNT(*) OVER (), length(CAST(message AS BLOB)), message FROM runtime_events
             WHERE kind='rpc-console-command' AND node_id=?1 ORDER BY id DESC LIMIT 1",
            [&id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        ).unwrap();
        assert_eq!(count, index + 1);
        assert!(entry.contains("refused") && entry.contains("not permitted"));
        assert!(entry.contains("2 parameter(s) omitted"));
        assert_eq!(body.contains("sendrawtransaction"), index == 0);
        assert_eq!(entry.contains("sendrawtransaction"), index == 0);
        assert!(
            bytes < 256 && body.len() < 256,
            "event {bytes}, reply {}",
            body.len()
        );
        assert!(!body.contains("fixture") && !entry.contains("fixture"));
    }
}

#[test]
fn explicit_web_rpc_replies_mask_addresses_keys_and_errors_before_clipping() {
    use axum::http::StatusCode;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let server = spawn_server();
    let limited = Arc::new(AtomicUsize::new(0));
    let calls = limited.clone();
    let rpc = Router::new().route("/", post(move |Json(req): Json<Value>| {
        let calls = calls.clone();
        async move {
            let id = &req["id"];
            let result = match req["method"].as_str().unwrap() {
                "getpeers" => json!({"connected":[{"address":"fixture-peer","port":10333}],
                    "unconnected":[{"address":"fixture-unconnected"}],"count":1}),
                "getversion" => json!({"network":894710606,"host":"fixture-host",
                    "private":["http://fixture-user@fixture-host:30332/path","[fd00::bad]:30332","10.21.42.19"],
                    "fixture-key.internal":"fixture-key-value",
                    "server":{"address":"fixture-host","port":30332}}),
                "getblock" => json!({"address":"public-account", "index":12,
                    "payload":"汉".repeat(12000)}),
                "getblockheader" => json!("汉".repeat(11998)),
                "getblockhash" => return (StatusCode::OK, Json(json!({
                    "jsonrpc":"2.0","id":id,"error":{"code":-32603,"message":"fixture-private-error"}
                }))),
                "getconnectioncount" => {
                    calls.fetch_add(1, Ordering::Relaxed);
                    return (StatusCode::TOO_MANY_REQUESTS, Json(json!({
                        "id":null,"error":{"code":-32001,"message":"Too many requests"}
                    })));
                }
                _ => panic!("unexpected RPC"),
            };
            (StatusCode::OK,Json(json!({"jsonrpc":"2.0","id":id,"result":result})))
        }
    }));
    let port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, rpc).await.unwrap() });
        port
    });
    let id = create_node(&server.db_path, "rpc-privacy", port);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    let http = patient_agent();
    let base = &server.base_url;
    let cookie = signed_in(&http, base);
    let tool = |method: &str| {
        let req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"query_node_rpc","arguments":{"method":method,"params":[]}
        }});
        let (status, reply) = mcp_call(&http, base, &id, TOKEN, &req.to_string());
        assert_eq!(status, 200);
        reply
    };
    let ask = |method: &str| {
        let response = post_form_as(
            &http,
            &cookie,
            &format!("{base}/assistant"),
            &format!("node={id}&question=rpc+{method}"),
        );
        assert_eq!(response.status(), 303);
        let page = get_page(&http, &cookie, &format!("{base}/assistant?node={id}"))
            .into_string()
            .unwrap();
        page.rsplit_once(r#"<pre class="assistant-answer">"#)
            .unwrap()
            .1
            .split_once("</pre>")
            .unwrap()
            .0
            .to_owned()
    };
    let mut leaked = Vec::new();
    for method in ["getpeers", "getversion", "getblockhash", "getblock"] {
        let page = post_form_as(
            &http,
            &cookie,
            &format!("{base}/nodes/{id}/rpc"),
            &format!("method={method}"),
        )
        .into_string()
        .unwrap();
        for (surface, text) in [
            ("MCP", tool(method)),
            ("page", page),
            ("assistant", ask(method)),
        ] {
            if ["fixture-", "fd00::bad", "10.21.42.19"]
                .iter()
                .any(|s| text.contains(s))
            {
                leaked.push((surface, method));
            }
            match method {
                "getblock" => {
                    assert!(text.contains("public-account"), "{surface}");
                    if surface == "assistant" {
                        assert!(text.ends_with("… 已截断，请缩小查询范围。"));
                    }
                }
                "getversion" => assert!(text.contains("894710606"), "{surface}"),
                "getpeers" => assert!(text.contains("connected"), "{surface}"),
                _ => {}
            }
        }
    }
    let exact = ask("getblockheader");
    assert_eq!(exact.matches('汉').count(), 11998);
    assert!(!exact.contains("已截断"));
    let _ = ask("getconnectioncount");
    assert_eq!((leaked, limited.load(Ordering::Relaxed)), (vec![], 1));
}

#[test]
fn large_console_answers_keep_full_redacted_byte_counts_and_journal_warnings() {
    let server = spawn_server();
    let value = json!({"password":"fixture-secret","text":"汉".repeat(32000)});
    let mut expected = value.clone();
    neo_nexus::redaction::redact_rpc_result(&mut expected);
    let bytes = serde_json::to_string_pretty(&expected).unwrap().len();
    let rpc = Router::new().route(
        "/",
        post(move |Json(req): Json<serde_json::Value>| {
            let value = value.clone();
            async move {
                let result = if req["method"] == "getblock" {
                    value
                } else {
                    json!(1)
                };
                Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
            }
        }),
    );
    let port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, rpc).await.unwrap() });
        port
    });
    let id = create_node(&server.db_path, "console-answers", port);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute(
        "UPDATE nodes SET status='running', pid=100 WHERE id=?1",
        [&id],
    )
    .unwrap();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let tool = |method| {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"query_node_rpc","arguments":{"method":method,"params":[]}
        }});
        let (status, body) = mcp_call(&http, &server.base_url, &id, TOKEN, &request.to_string());
        assert_eq!(status, 200);
        let result: serde_json::Value = serde_json::from_str(&body).unwrap();
        result["result"]["content"][0]["text"]
            .as_str()
            .or_else(|| result["error"]["message"].as_str())
            .unwrap()
            .to_string()
    };
    let page = || {
        post_form_as(
            &http,
            &session,
            &format!("{}/nodes/{id}/rpc", server.base_url),
            "method=getblock",
        )
        .into_string()
        .unwrap()
    };
    for answer in [tool("getblock"), page()] {
        assert!(answer.contains(&format!("{bytes} bytes in the rendered answer")));
        assert!(!answer.contains("fixture-secret") && !answer.contains('\u{fffd}'));
    }
    let logged: usize = db.query_row(
        "SELECT COUNT(*) FROM runtime_events WHERE node_id=?1 AND kind='rpc-console-command' AND message LIKE ?2",
        rusqlite::params![id, format!("%answered ({bytes} bytes rendered)")], |row| row.get(0)
    ).unwrap();
    assert_eq!(logged, 2);
    db.execute_batch("CREATE TRIGGER journal_error BEFORE INSERT ON runtime_events
        WHEN NEW.kind='rpc-console-command' BEGIN SELECT RAISE(ABORT, 'fixture-private-journal'); END;").unwrap();
    for reply in [tool("getblockcount"), tool("getblock"), page()] {
        assert!(
            reply.contains("could not be recorded"),
            "no warning in {} bytes",
            reply.len()
        );
        assert!(!reply.contains("fixture-private-journal"));
    }

    // The source can change after the reply, while the audit write waits.
    db.execute_batch(
        "DROP TRIGGER journal_error;
        CREATE TRIGGER switch_during_journal AFTER INSERT ON runtime_events
        WHEN NEW.kind='rpc-console-command' BEGIN
            UPDATE nodes SET network='mainnet' WHERE id=NEW.node_id;
        END;",
    )
    .unwrap();
    let answer = tool("getblock");
    assert!(answer.contains("selection changed"));
    assert!(!answer.contains("rendered answer"));
}

#[test]
fn late_node_reads_never_move_to_a_different_rpc_source() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };
    use tokio::sync::Notify;

    // Hold the actual HTTP exchange across a change in the stored selection.
    // Neither a matching node id nor identical response times establish origin.
    let server = spawn_server();
    let (started, wait) = mpsc::channel();
    let release = Arc::new(Notify::new());
    let gate = release.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let pause_head = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let on_head = pause_head.clone();
    let rpc = Router::new().route(
        "/",
        post(move |Json(request): Json<serde_json::Value>| {
            count.fetch_add(1, Ordering::Relaxed);
            let gate = gate.clone();
            let started = started.clone();
            let pause_head = on_head.load(Ordering::Relaxed);
            async move {
                let method = request["method"].as_str().unwrap();
                if method == "getpeers"
                    || (pause_head && matches!(method, "getblockcount" | "eth_blockNumber"))
                    || (!pause_head && matches!(method, "getversion" | "web3_clientVersion"))
                {
                    started.send(()).unwrap();
                    gate.notified().await;
                }
                let id = &request["id"];
                Json(match method {
                    "getpeers" => json!({"jsonrpc":"2.0","id":id,"result":{
                        "connected":[{"address":"fixture-peer.invalid","port":10333}],
                        "unconnected":[],"bad":[]}}),
                    "getversion" | "web3_clientVersion" => {
                        json!({"jsonrpc":"2.0","id":id,"result":"fixture-old-value"})
                    }
                    "eth_blockNumber" => json!({"jsonrpc":"2.0","id":id,"result":"0xa"}),
                    "getblockcount" => json!({"jsonrpc":"2.0","id":id,"result":1}),
                    _ => json!({"jsonrpc":"2.0","id":id,"error":{
                        "code":-32603,"message":"fixture-private-error"}}),
                })
            }
        }),
    );
    let port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, rpc).await.unwrap() });
        port
    });
    let id = create_node(&server.db_path, "scoped-probe", port);
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let session = signed_in(&agent(), &server.base_url);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    db.execute(
        "UPDATE nodes SET status='running', pid=100 WHERE id=?1",
        [&id],
    )
    .unwrap();
    let (base, target) = (server.base_url.clone(), id.clone());
    let read = std::thread::spawn(move || {
        mcp_call(
            &patient_agent(),
            &base,
            &target,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_status"}}"#,
        )
    });
    wait.recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    db.execute("UPDATE nodes SET pid=200 WHERE id=?1", [&id])
        .unwrap();
    release.notify_one();
    let (status, answer) = read.join().unwrap();
    assert_eq!(status, 200);
    assert!(answer.contains("selection changed"), "{answer}");
    assert!(!answer.contains("Block Height"));

    let query = |method| {
        let request = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
            "name":"query_node_rpc","arguments":{"method":method,"params":[]}
        }});
        let (status, body) = mcp_call(&agent(), &server.base_url, &id, TOKEN, &request.to_string());
        assert_eq!(status, 200);
        serde_json::from_str::<serde_json::Value>(&body).unwrap()
    };
    assert_eq!(query("getblockcount")["result"]["content"][0]["text"], "1");
    let error = query("getblockhash");
    assert!(error["error"]["message"]
        .as_str()
        .unwrap()
        .contains("No usable RPC reply"));
    assert!(!error.to_string().contains("fixture-private"));
    let last_entry = || {
        db.query_row(
            "SELECT message FROM runtime_events WHERE node_id=?1 AND kind='rpc-console-command'
         ORDER BY id DESC LIMIT 1",
            [&id],
            |row| row.get::<_, String>(0),
        )
        .unwrap()
    };
    assert!(!last_entry().contains("fixture-private"));
    db.execute_batch("CREATE TRIGGER no_journal BEFORE INSERT ON runtime_events
        WHEN NEW.kind='rpc-console-command' BEGIN SELECT RAISE(ABORT, 'fixture-private-journal'); END;").unwrap();
    let denied = query("sendrawtransaction");
    assert!(denied["error"]["message"]
        .as_str()
        .unwrap()
        .contains("could not be recorded"));
    assert!(!denied.to_string().contains("fixture-private"));
    db.execute_batch("DROP TRIGGER no_journal;").unwrap();

    let original = repo.node_by_name_or_id(&id).unwrap().node_type;
    for (change, tool) in [
        ("pid", "get_peer_health"),
        ("enrolment", "get_peer_health"),
        ("logout", "get_peer_health"),
        ("network", "query_node_rpc"),
        ("enrolment", "query_node_rpc"),
        ("logout", "query_node_rpc"),
        ("network", "get_node_status"),
        ("enrolment", "get_node_status"),
        ("logout", "get_node_status"),
        ("pid", "get_node_status"),
        ("restart", "get_node_status"),
        ("other", "get_node_status"),
    ] {
        let status_probe = tool == "get_node_status";
        let neox = status_probe && matches!(change, "logout" | "pid");
        let first = status_probe && matches!(change, "network" | "logout" | "restart" | "other");
        let before = calls.load(Ordering::Relaxed);
        if status_probe {
            let kind = if neox {
                NodeType::NeoXGeth
            } else {
                NodeType::NeoRs
            };
            db.execute(
                "UPDATE nodes SET node_type=?1 WHERE id=?2",
                [&kind.to_string(), &id],
            )
            .unwrap();
            // N3 reads the count first, Neo X reads its version first.
            pause_head.store(first != neox, Ordering::Relaxed);
        }
        let base = server.base_url.clone();
        let target = id.clone();
        let cookie = signed_in(&agent(), &base);
        let active = cookie.clone();
        let read = std::thread::spawn(move || {
            let url = format!("{base}/api/nodes/{target}/mcp");
            let mut params = json!({"name":tool});
            if tool == "query_node_rpc" {
                params["arguments"] = json!({"method":"getversion"});
            }
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":params});
            let response = into_response(
                patient_agent()
                    .post(&url)
                    .set("cookie", &cookie)
                    .set("origin", &request_origin(&url))
                    .set("content-type", "application/json")
                    .send_string(&request.to_string()),
            );
            (response.status(), response.into_string().unwrap())
        });
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        match change {
            "network" => {
                db.execute("UPDATE nodes SET network='mainnet' WHERE id=?1", [&id])
                    .unwrap();
            }
            "pid" => {
                db.execute("UPDATE nodes SET pid=201 WHERE id=?1", [&id])
                    .unwrap();
            }
            "restart" | "other" => {
                let kind = if change == "restart" {
                    "node-restarted"
                } else {
                    "rpc-health-changed"
                };
                db.execute("INSERT INTO runtime_events (occurred_at_unix,node_id,node_name,kind,severity,message) VALUES (0,?1,'fixture',?2,'info','same pid')", [&id, &kind.to_string()]).unwrap();
            }
            "enrolment" => {
                let mut guest = repo.load_hermes_agent(&id).unwrap().unwrap();
                guest.enabled = false;
                repo.save_hermes_agent(&guest).unwrap();
            }
            _ => {
                let logout = format!("{}/logout", server.base_url);
                assert_eq!(post_form_as(&agent(), &active, &logout, "").status(), 303);
            }
        }
        release.notify_one();
        let (status, body) = read.join().unwrap();
        if status_probe {
            pause_head.store(false, Ordering::Relaxed);
            db.execute(
                "UPDATE nodes SET node_type=?1 WHERE id=?2",
                [&original.to_string(), &id],
            )
            .unwrap();
            if change == "other" {
                assert!(body.contains("Block Height: 0"));
                assert_eq!(calls.load(Ordering::Relaxed) - before, 2);
                continue;
            }
            assert!(!body.contains("Block Height"), "old status after {change}");
            assert_eq!(
                calls.load(Ordering::Relaxed) - before,
                if first { 1 } else { 2 },
                "status after {change}"
            );
        }
        assert!(!body.contains("fixture-peer") && !body.contains("connected_count"));
        assert!(
            !body.contains("fixture-old-value"),
            "{change} released an old result"
        );
        if tool == "query_node_rpc" {
            let entry = last_entry();
            assert!(entry.contains("getversion") && entry.contains("refused"));
        }
        match change {
            "network" => {
                assert!(body.contains("selection changed"));
                db.execute("UPDATE nodes SET network='testnet' WHERE id=?1", [&id])
                    .unwrap();
            }
            "restart" => assert!(body.contains("selection changed")),
            "pid" => {
                assert!(body.contains("selection changed"));
                db.execute("UPDATE nodes SET pid=200 WHERE id=?1", [&id])
                    .unwrap();
            }
            "enrolment" => {
                assert_eq!(status, 403);
                repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
                    .unwrap();
            }
            _ => assert_eq!(status, 401),
        }
    }

    let (base, target, cookie) = (server.base_url.clone(), id.clone(), session.clone());
    let reading = std::thread::spawn(move || {
        post_form_as(
            &patient_agent(),
            &cookie,
            &format!("{base}/assistant"),
            &format!("node={target}&question=rpc+getversion"),
        )
        .status()
    });
    wait.recv_timeout(Duration::from_secs(5)).unwrap();
    db.execute("UPDATE nodes SET pid=202 WHERE id=?1", [&id])
        .unwrap();
    release.notify_one();
    assert_eq!(reading.join().unwrap(), 303);
    let chat = get_page(
        &agent(),
        &session,
        &format!("{}/assistant?node={id}", server.base_url),
    )
    .into_string()
    .unwrap();
    assert!(!chat.contains("fixture-old-value") && chat.contains("目标节点或会话已变化"));

    // A disconnect drops the handler future while the operator stays signed
    // in. A single blocking worker makes the final barrier deterministic.
    calls.store(0, Ordering::Relaxed);
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap()
        .block_on(async {
            use axum::extract::{Path, RawQuery, State};
            use std::{
                future::Future,
                task::{Context, Waker},
            };

            let mut headers = axum::http::HeaderMap::new();
            headers.insert(axum::http::header::COOKIE, session.parse().unwrap());
            let mut handler = Box::pin(neo_nexus::web::pages::nodes::node_detail(
                State(server.state.clone()),
                Path(id.clone()),
                RawQuery(Some("tab=tab-networking&probe=chain".into())),
                headers,
            ));
            assert!(handler
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending());
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            drop(handler);
            release.notify_one();
            tokio::task::spawn_blocking(|| ()).await.unwrap();
        });
    assert_eq!(
        calls.load(Ordering::Relaxed),
        1,
        "new RPC after cancellation"
    );

    for (change, console) in [
        ("pid = 200", false),
        ("status = 'stopped', pid = NULL", false),
        ("network = 'mainnet'", false),
        ("rpc_port = 0", false),
        ("pid = 200", true),
        ("restart", true),
        ("restart", false),
        ("role", false),
        ("pid = 100", false),
        ("logout", false),
    ] {
        db.execute(
            "UPDATE nodes SET network = 'testnet', rpc_port = ?1, pid = 100, status = 'running'
             WHERE id = ?2",
            rusqlite::params![port, id],
        )
        .unwrap();
        calls.store(0, Ordering::Relaxed);
        let audits = || {
            db.query_row("SELECT COUNT(*) FROM runtime_events WHERE node_id=?1 AND kind='rpc-console-command'", [&id], |row| row.get::<_,i64>(0)).unwrap()
        };
        let before = audits();
        let cookie = session.clone();
        let url = format!("{}/nodes/{id}", server.base_url);
        let read = std::thread::spawn(move || {
            let http = patient_agent();
            if console {
                post_form_as(&http, &cookie, &format!("{url}/rpc"), "method=getversion")
            } else {
                get_page(
                    &http,
                    &cookie,
                    &format!("{url}?tab=tab-networking&probe=chain"),
                )
            }
        });
        wait.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        if change == "logout" {
            let logout = format!("{}/logout", server.base_url);
            assert_eq!(post_form_as(&agent(), &session, &logout, "").status(), 303);
        } else if change == "role" {
            db.execute(
                "INSERT OR REPLACE INTO node_roles(node_id,role) VALUES (?1,'oracle')",
                [&id],
            )
            .unwrap();
        } else if change == "restart" {
            db.execute(
                "INSERT INTO runtime_events(occurred_at_unix,node_id,kind,severity,message)
                        VALUES (0,?1,'node-restarted','info','same PID')",
                [&id],
            )
            .unwrap();
        } else {
            db.execute(&format!("UPDATE nodes SET {change} WHERE id = ?1"), [&id])
                .unwrap();
        }
        release.notify_one();
        let response = read.join().unwrap();
        if change == "logout" {
            assert_eq!(response.status(), 303);
            assert_eq!(response.header("location"), Some("/login?expired=1"));
            assert_eq!(calls.load(Ordering::Relaxed), 1, "new RPC after logout");
            assert!(!response
                .into_string()
                .unwrap()
                .contains("Peer Connectivity"));
            continue;
        }
        assert_eq!(response.status(), 200);
        let page = response.into_string().unwrap();
        let changed = change != "pid = 100";
        if changed {
            assert_eq!(calls.load(Ordering::Relaxed), 1, "new RPC after {change}");
        }
        assert_eq!(
            audits(),
            before + i64::from(console),
            "console journal {change}"
        );
        assert_eq!(page.contains("Results discarded"), changed, "{change}");
        assert_eq!(page.contains("Peer Connectivity"), !changed, "{change}");
        for hidden in [
            "fixture-old-value",
            "fixture-peer.invalid",
            "fixture-private-error",
        ] {
            assert!(!page.contains(hidden), "{change} exposed {hidden}");
        }
    }
}

#[test]
fn health_requests_cannot_trigger_a_live_network_probe() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let server = spawn_server();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let rpc = Router::new().route(
        "/",
        post(move || {
            count.fetch_add(1, Ordering::Relaxed);
            async { Json(json!({"jsonrpc":"2.0", "id":1, "result":null})) }
        }),
    );
    let port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, rpc).await.unwrap() });
        port
    });
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "fixture", port);
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let request = |tab: &str| {
        let url = format!("{}/nodes/{id}?tab={tab}&probe=chain", server.base_url);
        assert_eq!(get_page(&http, &session, &url).status(), 200);
    };
    request("tab-status");
    let ask = post_form_as(
        &http,
        &session,
        &format!("{}/assistant", server.base_url),
        &format!("node={id}&question=node.diagnose"),
    );
    assert_eq!(ask.status(), 303);
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    request("tab-networking");
    assert!(calls.load(Ordering::Relaxed) > 0);
}

#[test]
fn assistant_previews_only_the_selected_nodes_local_plan() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let url = format!("{}/assistant", server.base_url);
    let ask = |id: &str, fields: &str| {
        let response = post_form_as(&http, &session, &url, &format!("node={id}&{fields}"));
        assert_eq!(response.status(), 303);
        let page = get_page(&http, &session, &url).into_string().unwrap();
        assert!(!page.contains("name=\"confirm\""));
        page.rsplit_once(r#"<pre class="assistant-answer">"#)
            .unwrap()
            .1
            .split_once("</pre>")
            .unwrap()
            .0
            .to_owned()
    };
    let test_id = create_node(&server.db_path, "fixture-test", 26984);
    let create = |network, port| {
        repo.create_node(NewNode {
            name: format!("fixture-{network}"),
            network,
            node_type: NodeType::NeoRs,
            binary_path: "./neo-node".into(),
            args: vec![],
            runtime_version: "fixture".into(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: port,
            p2p_port: port + 1,
            ws_port: None,
        })
        .unwrap()
        .id
    };
    let main_id = create(Network::Mainnet, 26986);
    let private_id = create(Network::Private, 26988);
    for (id, field) in [
        (&test_id, "question"),
        (&main_id, "shortcut"),
        (&test_id, "shortcut"),
    ] {
        let page = get_page(
            &http,
            &session,
            &format!("{}/nodes/{id}?tab=tab-status", server.base_url),
        )
        .into_string()
        .unwrap();
        let plan = review(&page)
            .split_once("<pre>")
            .unwrap()
            .1
            .split_once("</pre>")
            .unwrap()
            .0;
        let answer = ask(id, &format!("{field}=node.diagnose"));
        assert!(
            answer.contains(plan),
            "assistant and Health must share a plan"
        );
        for private in [
            id.as_str(),
            "fixture-",
            "http",
            "sample_age_seconds",
            "recommended_checks",
            TOKEN,
        ] {
            assert!(!answer.contains(private));
        }
    }
    assert!(ask("", "question=node.diagnose").contains("选择目标节点"));
    assert!(ask(&private_id, "question=node.diagnose").contains("仅支持"));
    for fields in [
        "question=node.diagnose+restart",
        "question=node.diagnose&confirm=invalid",
        "question=node.diagnose&network=mainnet",
        "question=node.diagnose&shortcut=restart",
        "shortcut=node.diagnose&question=restart",
        "question=node.diagnose&lookup=hash",
        "question=node.diagnose&canExecute=true",
        "question=NODE.DIAGNOSE",
    ] {
        let result = post_form_as(&http, &session, &url, &format!("node={test_id}&{fields}"));
        assert_eq!(
            result.status(),
            400,
            "unexpected control accepted: {fields}"
        );
    }
    assert_eq!(
        repo.node_by_name_or_id(&test_id).unwrap().status,
        NodeStatus::Stopped
    );
}

#[test]
fn diagnosis_preview_is_session_only_and_uses_the_selected_nodes_network() {
    let server = spawn_server();
    let base = &server.base_url;
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "private-diagnosis-fixture", 26980);
    let node = repo.node_by_name_or_id(&id).unwrap();
    let http = agent();
    let url = format!(
        "{base}/nodes/{}?tab=tab-status&network=mainnet&intent=restart&canExecute=true",
        node.id
    );
    let anonymous = into_response(http.get(&url).call());
    assert_eq!(anonymous.status(), 303);
    assert_eq!(anonymous.header("location"), Some("/login"));
    for permission in [
        TokenPermission::ReadFleet,
        TokenPermission::AdminAll,
        TokenPermission::HermesAgent(id.clone()),
    ] {
        let (_, secret) = repo
            .create_api_token(&format!("fixture-{permission:?}"), vec![permission], None)
            .unwrap();
        let denied = into_response(
            http.get(&url)
                .set("authorization", &format!("Bearer {secret}"))
                .call(),
        );
        assert_eq!(denied.status(), 401);
        assert!(!denied.into_string().unwrap().contains("node.diagnose"));
    }
    let public = http
        .get(&format!("{base}/api/public/status"))
        .call()
        .unwrap()
        .into_string()
        .unwrap();
    for private in ["node.diagnose", "private-diagnosis-fixture", &node.id] {
        assert!(!public.contains(private));
    }
    let session = signed_in(&http, base);
    let response = get_page(&http, &session, &url);
    assert_eq!(response.header("cache-control"), Some("no-store"));
    let page = response.into_string().unwrap();
    assert!(page.contains("N3 · testnet · Read only"));
    assert!(page.contains("node.diagnose"));
    assert!(page.contains("&quot;canExecute&quot;: false"));
    assert_eq!(repo.node_by_name_or_id(&node.id).unwrap(), node);
    assert_eq!(
        post_form_as(&http, &session, &format!("{base}/logout"), "").status(),
        303
    );
    let expired = get_page(&http, &session, &url);
    assert_eq!(expired.header("location"), Some("/login"));
    assert!(!expired.into_string().unwrap().contains("node.diagnose"));
}
