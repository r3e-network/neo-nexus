use super::*;
use neo_nexus::runtime::{RuntimeInstallation, RuntimePlatform};
use serde_json::{json, Value};

#[test]
fn chat_and_hermes_version_plans_detect_replaced_files_and_stale_confirmations() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoRs);
    let chat = Chat::new(&server, &id);
    let package = |name: &str, version: &str| {
        let path = server
            .db_path
            .with_file_name(format!("private-local-path-{name}"));
        std::fs::write(&path, name).unwrap();
        let p = RuntimeInstallation {
            package_id: name.into(),
            label: name.into(),
            node_type: NodeType::NeoRs,
            version: version.into(),
            platform: RuntimePlatform::current(),
            binary_path: path,
            sha256: neo_nexus::snapshots::sha256_bytes(name.as_bytes()),
            bytes: name.len() as u64,
            installed_at_unix: 1,
            signature_verified: false,
            signer_public_key: None,
        };
        repo.upsert_runtime_installation(&p).unwrap();
        p
    };
    let first = package("first-rs", "0.20.0");
    let next = package("next-rs", "0.24.0");
    let foreign = RuntimeInstallation {
        package_id: "foreign-go".into(),
        label: "foreign-go".into(),
        node_type: NodeType::NeoGo,
        version: "0.122.0".into(),
        platform: RuntimePlatform::current(),
        binary_path: server.db_path.with_file_name("foreign-local-path"),
        sha256: neo_nexus::snapshots::sha256_bytes(b"foreign-go"),
        bytes: 10,
        installed_at_unix: 1,
        signature_verified: false,
        signer_public_key: None,
    };
    repo.upsert_runtime_installation(&foreign).unwrap();
    let now = || repo.node_by_name_or_id(&id).unwrap().runtime_version;
    let preview = chat.ask("预览版本切换 first-rs");
    assert!(preview.contains(&first.sha256) && preview.contains("本机登记相符"));
    assert!(!preview.contains("private-local-path"));
    assert_eq!(now(), "0.1.0");
    let apply = |command: &str| {
        let key = chat.propose(command);
        assert!(chat.confirm(&key).contains("已应用经用户确认的变更"));
    };
    apply("升级到 first-rs");
    apply("升级到 next-rs");
    let inspect = chat.propose("检查运行包");
    std::fs::write(&next.binary_path, b"replaced").unwrap();
    assert!(chat.confirm(&inspect).contains("已取消检测"));
    std::fs::write(&next.binary_path, "next-rs").unwrap();
    assert!(chat.ask("版本历史").contains("最近一次切换前为 0.20.0"));
    assert!(chat.ask("预览版本回退").contains("本机登记相符"));
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let token = repo
        .create_api_token("version review", vec![TokenPermission::AdminAll], None)
        .unwrap()
        .1;
    let tool = |name: &str, args: Value| {
        let body = json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":name,"arguments":args}});
        let (status, reply) =
            mcp_call(&chat.http, &server.base_url, &id, &token, &body.to_string());
        assert_eq!(status, 200);
        assert!(!reply.contains("private-local-path"));
        assert!(!reply.contains("foreign-local-path"));
        serde_json::from_str::<Value>(&reply).unwrap()["result"]["structuredContent"].clone()
    };
    assert!(tool("get_upgrade_review", json!({}))["review"].is_null());
    let report = tool("get_runtime_history", json!({}));
    assert_eq!(report["changes"].as_array().unwrap().len(), 2);
    assert_eq!(report["current"]["sha256"], next.sha256);
    let compatible = report["compatible_installations"]
        .as_array()
        .expect("compatible installations are listed");
    assert_eq!(compatible.len(), 2, "{report}");
    let ids = compatible
        .iter()
        .map(|package| package["package_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert!(
        ids.contains(&"first-rs") && ids.contains(&"next-rs"),
        "{report}"
    );
    assert!(!ids.contains(&"foreign-go"), "{report}");
    let next_row = compatible
        .iter()
        .find(|package| package["package_id"] == "next-rs")
        .expect("the current package is listed");
    assert_eq!(next_row["version"], "0.24.0", "{next_row}");
    assert_eq!(next_row["sha256"], next.sha256, "{next_row}");
    assert_eq!(next_row["currently_bound"], true, "{next_row}");
    assert_eq!(
        tool("plan_runtime_change", json!({"rollback":true}))["target"]["sha256"],
        first.sha256
    );
    assert_eq!(
        tool("plan_runtime_change", json!({"package_id":"first-rs"}))["digest_matches"],
        true
    );
    assert_eq!(now(), next.version);
    let stale = chat.propose("回退版本");
    let other = Chat::new(&server, &id);
    for command in ["回退版本", "升级到 next-rs"] {
        let key = other.propose(command);
        other.confirm(&key);
    }
    assert_eq!(now(), next.version);
    assert!(chat.confirm(&stale).contains("已变化"));
    assert_eq!(now(), next.version);
    let key = chat.propose("回退版本");
    std::fs::write(&first.binary_path, b"other-rs").unwrap();
    chat.confirm(&key);
    assert_eq!(now(), next.version);
    std::fs::write(&first.binary_path, "first-rs").unwrap();
    apply("rollback version");
    assert_eq!(now(), first.version);
    let report = tool("get_runtime_history", json!({}));
    assert_eq!(report["changes"][0]["operation"], "rollback");
    assert_eq!(report["changes"][1]["current"], false);
    assert_eq!(report["changes"].as_array().unwrap().len(), 5);
    assert_eq!(report["pin"]["reason"], "rollback");
    let detail = get_page(
        &chat.http,
        &chat.session,
        &format!("{}/nodes/{}", server.base_url, id),
    )
    .into_string()
    .unwrap();
    assert!(detail.contains("Version pinned") && detail.contains("Preview rollback"));
    assert!(chat.ask("诊断").contains("该节点已锁定版本"));
    apply("解除版本锁定");
    assert!(tool("get_runtime_history", json!({}))["pin"].is_null());
    apply("锁定版本");
    assert_eq!(
        tool("get_runtime_history", json!({}))["pin"]["reason"],
        "operator"
    );
    assert_eq!(now(), first.version);
}

#[test]
#[ignore = "uses two local neo-go builds and a disposable validator plus observer"]
fn live_scheduled_observer_change() -> anyhow::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use ed25519_dalek::{Signer, SigningKey};
    use neo_nexus::{
        chain_state::call_read_only_rpc,
        rpc_health::node_rpc_endpoint,
        runtime::{RuntimeCatalogProfile, RuntimePackageManager},
    };
    #[cfg(windows)]
    neo_nexus::supervisor::configure_console_shutdown(PathBuf::from(env!(
        "CARGO_BIN_EXE_neo-nexus"
    )));
    let server = spawn_supervised_server();
    let repo = Repository::open(&server.db_path)?;
    let package = |name: &str, var: &str, version: &str| -> anyhow::Result<RuntimeInstallation> {
        let binary_path = PathBuf::from(std::env::var(var)?).canonicalize()?;
        let (sha256, bytes) = neo_nexus::snapshots::sha256_file(&binary_path)?;
        let p = RuntimeInstallation {
            package_id: name.into(),
            label: name.into(),
            version: version.into(),
            platform: RuntimePlatform::current(),
            node_type: NodeType::NeoGo,
            sha256,
            bytes,
            binary_path,
            signature_verified: false,
            signer_public_key: None,
            installed_at_unix: 1,
        };
        repo.upsert_runtime_installation(&p)?;
        Ok(p)
    };
    let old = package("go-old", "NEONEXUS_TEST_NEO_GO_117", "0.117.0")?;
    let new = package("go-new", "NEONEXUS_TEST_NEO_GO", "0.122.0")?;
    assert_ne!(old.sha256, new.sha256);
    let mut chat = Chat::new(&server, "");
    chat.http = AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(120))
        .build();
    assert!(chat
        .confirm(&chat.propose("创建私链 1 go-new"))
        .contains("Started 1 of 1"));
    let validator = repo.list_nodes()?.remove(0);
    chat.id = validator.id.clone();
    assert!(chat
        .confirm(&chat.propose("添加私链副本 go-old"))
        .contains("Started 1 of 1"));
    let observer = repo
        .list_nodes()?
        .into_iter()
        .find(|n| n.id != validator.id)
        .unwrap();
    let hash = |n: &neo_nexus::types::NodeConfig, h: u64| {
        call_read_only_rpc(
            &node_rpc_endpoint(n),
            n.node_type.family(),
            "getblockhash",
            json!([h]),
            Duration::from_secs(2),
        )
        .ok()
        .filter(|v| v.is_string())
    };
    assert!(wait_until(Duration::from_secs(75), || hash(&observer, 2).is_some()));
    let checkpoint = hash(&validator, 2).unwrap();
    assert_eq!(hash(&observer, 2), Some(checkpoint.clone()));
    let catalog=json!({"schema_version":1,"releases":[{
        "id":new.package_id,"label":new.label,"node_type":"neo-go","version":new.version,
        "platform":{"os":new.platform.os,"arch":new.platform.arch},"url":"https://downloads.example.com/neo-go",
        "file_name":"neo-go","executable_name":"neo-go","expected_sha256":new.sha256
    }]}).to_string();
    let key = SigningKey::from_bytes(&[39; 32]);
    let file = server.db_path.with_file_name("releases.json");
    let sig = file.with_extension("sig");
    std::fs::write(&file, &catalog)?;
    std::fs::write(
        &sig,
        STANDARD.encode(key.sign(catalog.as_bytes()).to_bytes()),
    )?;
    repo.upsert_runtime_catalog_profile(&RuntimeCatalogProfile {
        id: "releases".into(),
        label: "local".into(),
        source: file.display().to_string(),
        signature_source: Some(sig.display().to_string()),
        ed25519_public_key: Some(STANDARD.encode(key.verifying_key().to_bytes())),
        max_bytes: RuntimePackageManager::DEFAULT_CATALOG_MAX_BYTES,
        enabled: true,
        last_loaded_at_unix: None,
        last_signature_verified: None,
        last_bytes: None,
    })?;
    assert!(chat
        .confirm(&chat.propose("启用定时升级 releases 60 1 全天 0"))
        .contains("已应用经用户确认的变更"));
    let finished = wait_until(Duration::from_secs(90), || {
        repo.load_runtime_upgrade_policy()
            .unwrap()
            .last_checked_at_unix
            .is_some()
    });
    if !finished
        || repo
            .load_runtime_upgrade_policy()?
            .last_applied_at_unix
            .is_none()
    {
        for e in repo.list_recent_events(20)? {
            if matches!(
                e.kind,
                neo_nexus::events::EventKind::RuntimeApplied
                    | neo_nexus::events::EventKind::RuntimeUpgradePolicyRun
            ) {
                eprintln!("{}", e.message)
            }
        }
        anyhow::bail!("Maintenance did not complete.");
    }
    assert!(chat
        .confirm(&chat.propose("暂停定时升级"))
        .contains("已应用经用户确认的变更"));
    assert!(!repo.load_runtime_upgrade_policy()?.enabled);
    let upgraded = repo.node_by_name_or_id(&observer.id)?;
    assert!(upgraded.status.is_running());
    assert_ne!(upgraded.pid, observer.pid);
    assert_eq!(upgraded.binary_path, new.binary_path);
    assert_eq!(validator, repo.node_by_name_or_id(&validator.id)?);
    assert!(wait_until(Duration::from_secs(75), || hash(&upgraded, 4).is_some()));
    assert_eq!(hash(&upgraded, 2), Some(checkpoint));
    assert_eq!(hash(&upgraded, 4), hash(&validator, 4));
    chat.id = observer.id;
    let history = chat.ask("版本历史");
    assert!(history.contains("定时升级") && history.contains("最近一次切换前为 0.117.0"));
    assert!(
        wait_until(Duration::from_secs(90), || {
            std::thread::sleep(Duration::from_millis(500));
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
                .arg("--node-version-json")
                .arg(&server.db_path)
                .arg(&chat.id)
                .arg("review")
                .output()
                .unwrap();
            let report = serde_json::from_slice::<Value>(&output.stdout).unwrap();
            report["review"]["status"] == "verified"
                && report["review"]["baseline"]["witness"] == validator.id
        }),
        "{}",
        chat.ask("升级验收")
    );
    let report = chat.ask("升级验收");
    assert!(report.contains("验收通过") && report.contains("双节点核验"));
    eprintln!("Signed observer upgrade verified blocks 2 and 4 and two advances. Validator PID unchanged.");
    server.state.engine_state().shutdown_owned()?;
    Ok(())
}

#[test]
fn workspace_schedule_is_signed_confirmed_and_bound_to_preview() -> anyhow::Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    use ed25519_dalek::SigningKey;
    use neo_nexus::runtime::{RuntimeCatalogProfile, RuntimePackageManager};

    let server = spawn_server();
    let chat = Chat::new(&server, "");
    let repo = Repository::open(&server.db_path)?;
    let path = server.db_path.with_file_name("local-hidden-catalog.json");
    let mut p = RuntimeCatalogProfile {
        id: "releases".into(),
        label: "test".into(),
        source: path.display().to_string(),
        signature_source: None,
        ed25519_public_key: None,
        max_bytes: RuntimePackageManager::DEFAULT_CATALOG_MAX_BYTES,
        enabled: true,
        last_loaded_at_unix: None,
        last_signature_verified: None,
        last_bytes: None,
    };
    repo.upsert_runtime_catalog_profile(&p)?;
    let initial = chat.ask("定时升级策略");
    assert!(
        initial.contains("已暂停")
            && initial.contains("目录 releases")
            && !initial.contains("local-hidden-catalog")
    );
    let instruction = "启用定时升级 releases 60 1 23:00-02:00 30";
    assert!(chat.ask(instruction).contains("请先在 Runtimes"));
    p.signature_source = Some(path.with_extension("sig").display().to_string());
    p.ed25519_public_key =
        Some(STANDARD.encode(SigningKey::from_bytes(&[53; 32]).verifying_key().to_bytes()));
    repo.upsert_runtime_catalog_profile(&p)?;
    for args in [
        "60 1 24:01-03:00 30",
        "60 1 01:00-01:00 30",
        "0 1 全天 30",
        "60 0 全天 0",
        "60 1 全天",
        "60 1 全天 0 extra",
    ] {
        assert!(!chat
            .ask(&format!("设置定时升级 releases {args}"))
            .contains("name=\"confirm\""));
    }
    let stale = chat.propose(instruction);
    assert!(!repo.load_runtime_upgrade_policy()?.enabled);
    p.source = path.with_extension("changed").display().to_string();
    repo.upsert_runtime_catalog_profile(&p)?;
    chat.confirm(&stale);
    assert!(!repo.load_runtime_upgrade_policy()?.enabled);
    assert!(chat
        .confirm(&chat.propose(instruction))
        .contains("已应用经用户确认的变更"));
    let enabled = repo.load_runtime_upgrade_policy()?;
    assert!(
        enabled.enabled && enabled.require_signed_catalog && enabled.maintenance_window_enabled
    );
    assert_eq!(enabled.maintenance_window_start_minute_utc, 23 * 60);
    assert_eq!(enabled.maintenance_window_end_minute_utc, 2 * 60);
    assert_eq!(
        (
            enabled.interval_minutes,
            enabled.max_nodes_per_run,
            enabled.wave_delay_minutes
        ),
        (60, 1, 30)
    );
    let pause = chat.propose("暂停定时升级");
    let mut expected = enabled.with_applied_at(1234);
    repo.save_runtime_upgrade_policy(&expected)?;
    chat.confirm(&pause);
    assert_eq!(repo.load_runtime_upgrade_policy()?, expected);
    assert!(chat
        .confirm(&chat.propose("暂停定时升级"))
        .contains("已应用经用户确认的变更"));
    expected.enabled = false;
    assert_eq!(repo.load_runtime_upgrade_policy()?, expected);
    assert_eq!(
        repo.list_recent_events(20)?
            .iter()
            .filter(|e| e.kind == neo_nexus::events::EventKind::RuntimeUpgradePolicyUpdated)
            .count(),
        2
    );
    Ok(())
}

#[test]
fn invalid_schedule_can_be_reset_without_disabling_a_repaired_schedule() -> anyhow::Result<()> {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path)?;
    let chat = Chat::new(&server, "");
    let db = rusqlite::Connection::open(&server.db_path)?;
    db.execute("INSERT OR REPLACE INTO workspace_settings(key,value) VALUES('runtime_upgrade.require_signed_catalog','unexpected')",[])?;
    let settings = format!("{}/settings", server.base_url);
    let html = get_page(&chat.http, &chat.session, &settings).into_string()?;
    assert!(html.contains("Automatic upgrades paused") && html.contains("name=\"reset_invalid\""));
    let reset = || {
        post_form_as(
            &chat.http,
            &chat.session,
            &format!("{settings}/runtime-upgrade"),
            "reset_invalid=true",
        )
    };
    assert_eq!(reset().status(), 303);
    let mut p = repo.load_runtime_upgrade_policy()?;
    assert!(!p.enabled && p.require_signed_catalog);
    p.enabled = true;
    p.catalog_profile_id = Some("releases".into());
    p = p.with_applied_at(121);
    repo.save_runtime_upgrade_policy(&p)?;
    assert_eq!(reset().status(), 200);
    assert_eq!(repo.load_runtime_upgrade_policy()?, p);
    Ok(())
}

#[test]
fn chat_verifies_the_replacement_before_resuming_a_held_review() -> anyhow::Result<()> {
    use axum::{routing::post, Json, Router};
    use std::sync::atomic::{AtomicU64, Ordering};
    let server = spawn_server();
    let repo = Repository::open(&server.db_path)?;
    let root = Arc::new(AtomicU64::new(3));
    let rpc_root = root.clone();
    let app = Router::new().route(
        "/",
        post(move |Json(q): Json<Value>| {
            let v = rpc_root.load(Ordering::SeqCst);
            async move {
                let result = match q["method"].as_str().unwrap() {
                    "getversion" => json!({"protocol":{"network":1230000}}),
                    "getblockcount" => json!(51),
                    "getblockhash" => json!(format!("0x{:064x}", 1)),
                    "getstateroot" => {
                        json!({"index":q["params"][0],"roothash":format!("0x{v:064x}")})
                    }
                    _ => Value::Null,
                };
                Json(json!({"id":q["id"],"jsonrpc":"2.0","result":result}))
            }
        }),
    );
    let port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, app).await.unwrap() });
        port
    });
    let add = |name: &str, rpc_port, p2p_port| {
        repo.create_node(NewNode {
            name: name.into(),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: "neo-go".into(),
            args: vec![],
            storage_engine: NodeType::NeoGo.default_storage_engine(),
            runtime_version: "0.122.0".into(),
            rpc_port,
            p2p_port,
            ws_port: None,
        })
    };
    let n = add("subject", 12701, 12702)?;
    let peer = add("replacement", port, 12703)?;
    repo.update_node_status(&peer.id, NodeStatus::Running, Some(111))?;
    let db = rusqlite::Connection::open(&server.db_path)?;
    let hash = format!("0x{:064x}", 1);
    let scope = format!("{}/{}/-", n.node_type.family().slug(), n.network);
    let review = json!({"sequence":17,"started_at":123,"checked_at":222,"advanced_at":123,
        "status":"witness_unavailable","required_through":45,
        "baseline":{"scope":scope,"witness":"retired","magic":1230000,"genesis":hash,
            "point":{"height":40,"hash":hash,"root":format!("0x{:064x}",2)}}});
    db.execute(
        "INSERT INTO node_upgrade_reviews(node_id,scope,pending,report) VALUES(?1,?2,1,?3)",
        rusqlite::params![n.id, scope, review.to_string()],
    )?;
    let chat = Chat::new(&server, &n.id);
    let query = || -> anyhow::Result<Value> {
        let row: String = db.query_row(
            "SELECT report FROM node_upgrade_reviews WHERE node_id=?1 AND pending=1",
            [&n.id],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&row)?)
    };
    let proposal = chat.propose("更换升级见证 replacement");
    assert!(chat.confirm(&proposal).contains("新见证未通过核验"));
    assert_eq!(query()?, review);
    root.store(2, Ordering::SeqCst);
    let nonce = chat.propose("更换升级见证 replacement");
    assert_eq!(query()?, review);
    assert!(chat.confirm(&nonce).contains("已应用经用户确认的变更"));
    let saved = query()?;
    assert_eq!(saved["replacement"], peer.id);
    assert_eq!(saved["baseline"], review["baseline"]);
    assert_eq!(saved["required_through"], 45);
    assert_eq!(saved["status"], "pending");
    assert!(chat
        .ask("升级验收")
        .contains(&format!("见证节点 {}", peer.id)));
    Ok(())
}

#[test]
fn an_unfinishable_acceptance_can_be_abandoned_without_claiming_verification() -> anyhow::Result<()>
{
    let server = spawn_server();
    let repo = Repository::open(&server.db_path)?;
    let n = repo.create_node(NewNode {
        name: "subject".into(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: "neo-go".into(),
        args: vec![],
        storage_engine: NodeType::NeoGo.default_storage_engine(),
        runtime_version: "0.122.0".into(),
        rpc_port: 12801,
        p2p_port: 12802,
        ws_port: None,
    })?;
    let db = rusqlite::Connection::open(&server.db_path)?;
    let hash = format!("0x{:064x}", 1);
    let scope = format!("{}/{}/-", n.node_type.family().slug(), n.network);
    let review = json!({"sequence":21,"started_at":123,"checked_at":222,"advanced_at":123,
        "status":"different_state","required_through":45,
        "conflict":{"kind":"different_state","expected":{"height":43,"hash":hash,"root":hash},
            "observed":{"height":43,"hash":hash,"root":format!("0x{:064x}", 9)}},
        "baseline":{"scope":scope,"witness":null,"magic":1230000,"genesis":hash,
            "point":{"height":40,"hash":hash,"root":hash}}});
    db.execute(
        "INSERT INTO node_upgrade_reviews(node_id,scope,pending,report) VALUES(?1,?2,1,?3)",
        rusqlite::params![n.id, scope, review.to_string()],
    )?;
    let chat = Chat::new(&server, &n.id);
    let detail = get_page(
        &chat.http,
        &chat.session,
        &format!("{}/nodes/{}", server.base_url, n.id),
    )
    .into_string()?;
    assert!(detail.contains("Abandon upgrade checks"));

    let proposal = chat.propose("放弃升级验收");
    assert!(chat.confirm(&proposal).contains("已应用经用户确认的变更"));
    let row: String = db.query_row(
        "SELECT report FROM node_upgrade_reviews WHERE node_id=?1",
        [&n.id],
        |r| r.get(0),
    )?;
    let saved: Value = serde_json::from_str(&row)?;
    assert_eq!(saved["status"], "abandoned");
    assert_eq!(saved["conflict"]["expected"]["height"], 43);
    let pending: i64 = db.query_row(
        "SELECT pending FROM node_upgrade_reviews WHERE node_id=?1",
        [&n.id],
        |r| r.get(0),
    )?;
    assert_eq!(pending, 0);

    let answer = chat.ask("升级验收");
    assert!(answer.contains("验收已放弃") && !answer.contains("验收通过"));
    let again = chat.ask("放弃升级验收");
    assert!(again.contains("没有待验收") && !again.contains("name=\"confirm\""));
    let after = get_page(
        &chat.http,
        &chat.session,
        &format!("{}/nodes/{}", server.base_url, n.id),
    )
    .into_string()?;
    assert!(!after.contains("Abandon upgrade checks"));
    Ok(())
}
