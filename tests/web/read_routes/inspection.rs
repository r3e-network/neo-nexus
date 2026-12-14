use super::*;

#[test]
fn dual_identity_checks_full_membership_and_retains_disputes_until_reverified() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, _) = replica(&server, &repo, "subject", 22120);
    let (reader, main) = replica(&server, &repo, "primary-go", 22121);
    let (peer, other) = typed_replica(&server, &repo, "second-rs", 22122, NodeType::NeoRs);
    let chat = super::super::assistant::Chat::new(&server, &id);
    let act = |q: &str| chat.confirm(&chat.propose(q));
    let cli = |flag: &str, args: &[&str], exit: i32| {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg(flag)
            .arg(repo.db_path())
            .arg(&id)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(exit), "{result:?}");
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let status = || cli("--identity-watch-json", &[], 0);
    let check = |exit| cli("--check-identity-json", &[], exit);
    let bind = "设置身份见证 second-rs";
    for s in ["设置身份见证 subject", "设置身份见证"] {
        assert!(!chat.ask(s).contains("name=\"confirm\""));
    }
    other.lock().unwrap().other_genesis = true;
    assert!(!chat.ask(bind).contains("name=\"confirm\""));
    other.lock().unwrap().other_genesis = false;
    assert!(act(bind).contains("设置身份见证"));
    assert!(!chat
        .ask("设置巡检来源 second-rs")
        .contains("name=\"confirm\""));
    act("设置巡检来源 primary-go");
    assert!(!chat
        .ask("设置身份见证 primary-go")
        .contains("name=\"confirm\""));
    repo.update_node_status(&id, NodeStatus::Stopped, None)
        .unwrap();
    act("关闭节点 RPC");
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    assert_eq!(repo.node_by_name_or_id(&id).unwrap().rpc_port, 0);
    for chain in [&main, &other] {
        chain.lock().unwrap().valid_governance = true;
    }
    act(&format!("关注身份 committee {MEMBER}"));
    assert_eq!(cli("--node-identity-json", &[], 0)["paired"], true);
    let query = chat.ask("链上身份");
    assert!(query.contains("区块、名单和状态根一致"));
    assert!(!query.contains("generation"));
    other.lock().unwrap().no_root = true;
    assert!(chat.ask("链上身份").contains("未取得完整的状态根证据"));
    other.lock().unwrap().no_root = false;
    assert!(status()["report"].is_null());
    let first = check(0)["report"].clone();
    assert_eq!(first["source"]["id"], reader);
    assert_eq!(first["witness"]["id"], peer);
    assert_eq!(first["height"], 10);
    main.lock().unwrap().tip = 11;
    let skew = check(1);
    assert!(skew["report"].is_null());
    assert_eq!(skew["assessment"]["sample"], "height_skew");
    assert_eq!(skew["assessment"]["dispute"]["witness_height"], 10);
    other.lock().unwrap().tip = 11;
    other.lock().unwrap().duplicate_committee = true;
    let missing = check(1);
    assert_eq!(missing["assessment"]["sample"], "incomplete_pair");
    assert_eq!(
        missing["assessment"]["dispute"]["unavailable"],
        json!(["committee"])
    );
    other.lock().unwrap().duplicate_committee = false;
    other.lock().unwrap().alternate_block = Some(11);
    let fork = check(1);
    assert_eq!(fork["assessment"]["sample"], "block_mismatch");
    let trace = &fork["assessment"]["dispute"]["trace"];
    assert_eq!(trace["finding"], "different_block");
    assert_eq!(trace["earliest_observed"], 11);
    assert_eq!(trace["previous_agreement"], 10);
    other.lock().unwrap().alternate_block = Some(10);
    assert_eq!(check(1)["assessment"]["sample"], "witness_history_conflict");
    other.lock().unwrap().alternate_block = None;
    other.lock().unwrap().other_member = true;
    other.lock().unwrap().no_root = true;
    assert_eq!(
        check(1)["assessment"]["dispute"]["trace"]["finding"],
        "missing_root"
    );
    other.lock().unwrap().no_root = false;
    let same = check(1);
    assert_eq!(
        same["assessment"]["dispute"]["trace"]["finding"],
        "same_state"
    );
    assert_eq!(same["changed"], true);
    other.lock().unwrap().bad_root = Some(11);
    let conflict = check(1);
    let trace = &conflict["assessment"]["dispute"]["trace"];
    assert_eq!(trace["finding"], "different_state");
    assert_eq!(trace["different_client"], true);
    assert_eq!(trace["earliest_observed"], 11);
    assert_eq!(trace["previous_agreement"], 10);
    assert_eq!(conflict["assessment"]["sample"], "membership_mismatch");
    assert_eq!(
        conflict["assessment"]["dispute"]["different"],
        json!(["committee"])
    );
    assert_eq!(conflict["changed"], true);
    assert_eq!(check(1)["changed"], false);
    assert_eq!(status()["report"], first);
    assert!(chat.ask("诊断").contains("成员名单不一致"));
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let token = repo
        .create_api_token(
            "subject",
            vec![TokenPermission::HermesAgent(id.clone())],
            None,
        )
        .unwrap()
        .1;
    let (code,body)=mcp_call(&agent(),&server.base_url,&id,&token,
        &json!({"jsonrpc":"2.0","id":40,"method":"tools/call","params":{"name":"diagnose_node","arguments":{}}}).to_string());
    assert_eq!(code, 200);
    assert!(body.contains("membership_mismatch"));
    for secret in [
        &peer[..],
        &reader[..],
        "second-rs",
        "primary-go",
        MEMBER,
        "generation",
    ] {
        assert!(!body.contains(secret), "{secret}");
    }
    repo.update_node_status(&peer, NodeStatus::Stopped, None)
        .unwrap();
    assert!(repo.delete_node(&peer).is_err());
    let other_chat = super::super::assistant::Chat::new(&server, &peer);
    assert!(other_chat.ask("关闭节点 RPC").contains("身份见证"));
    assert_eq!(check(1)["changed"], false);
    let failed = status();
    assert_eq!(failed["severity"], "critical");
    assert_eq!(failed["failure"]["last_attempt"], "witness_unavailable");
    assert_eq!(
        failed["failure"]["dispute"],
        conflict["assessment"]["dispute"]
    );
    assert_eq!(failed["report"], first);
    repo.update_node_status(&peer, NodeStatus::Running, None)
        .unwrap();
    other.lock().unwrap().bad_root = None;
    other.lock().unwrap().other_member = false;
    assert_eq!(check(0)["changed"], true);
    assert!(status()["failure"].is_null());
    let after_recovery = status()["report"].clone();
    assert_eq!(after_recovery["height"], 11);
    assert_eq!(after_recovery["state_root_verified"], true);
    main.lock().unwrap().tip = 12;
    other.lock().unwrap().tip = 12;
    other.lock().unwrap().bad_root = Some(12);
    let divergence = check(1);
    assert_eq!(divergence["assessment"]["sample"], "state_mismatch");
    assert_eq!(divergence["assessment"]["state_conflict_height"], 12);
    assert_eq!(
        divergence["assessment"]["dispute"]["trace"]["finding"],
        "different_state"
    );
    // Matching later state roots cannot clear the original conflict.
    main.lock().unwrap().tip = 13;
    other.lock().unwrap().tip = 13;
    assert_eq!(check(1)["assessment"]["last_attempt"], "state_pending");
    other.lock().unwrap().bad_root = None;
    other.lock().unwrap().no_root = true;
    assert_eq!(check(1)["assessment"]["sample"], "state_mismatch");
    assert_eq!(status()["report"], after_recovery);
    other.lock().unwrap().no_root = false;
    other.lock().unwrap().alternate_block = Some(12);
    assert_eq!(check(1)["assessment"]["last_attempt"], "state_pending");
    other.lock().unwrap().alternate_block = None;
    let verified = check(0)["report"].clone();
    assert_eq!(verified["height"], 13);
    assert!(status()["failure"].is_null());
    let pending = chat.propose("巡检身份");
    cli("--inspection-source-json", &["clear-witness"], 0);
    chat.confirm(&pending);
    assert_eq!(status()["report"], verified);
    assert_eq!(status()["assessment"]["witness_unchanged"], false);
    cli("--inspection-source-json", &["witness", "second-rs"], 0);
    other.lock().unwrap().other_member = true;
    check(1);
    act("解除身份见证");
    assert!(check(0)["report"]["witness"].is_null());
    assert!(repo
        .list_recent_events(10)
        .unwrap()
        .iter()
        .any(|e| e.message.contains("单节点采样无法证明")));
}

#[test]
fn independent_inspection_keeps_the_subject_and_refuses_a_different_chain() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, own) = typed_replica(&server, &repo, "validator-a", 22001, NodeType::NeoRs);
    let (peer, chain) = replica(&server, &repo, "reader-a", 22002);
    let (other, backup) = replica(&server, &repo, "reader-b", 22003);
    let chat = super::super::assistant::Chat::new(&server, &id);
    let cli = |flag: &str, args: &[&str]| {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg(flag)
            .arg(repo.db_path())
            .arg("validator-a")
            .args(args)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    let source = || cli("--inspection-source-json", &[])["source"].clone();
    let status = || cli("--identity-watch-json", &[]);
    let act = |q: &str| chat.confirm(&chat.propose(q));
    let bind = "设置巡检来源 reader-a";
    assert!(chat.ask("巡检来源").contains("reader-a"));
    assert!(!chat
        .ask("设置巡检来源 validator-a")
        .contains("name=\"confirm\""));
    chain.lock().unwrap().other_chain = true;
    assert!(!chat.ask(bind).contains("name=\"confirm\""));
    chain.lock().unwrap().other_chain = false;
    chain.lock().unwrap().other_genesis = true;
    assert!(!chat.ask(bind).contains("name=\"confirm\""));
    chain.lock().unwrap().other_genesis = false;
    let stale = chat.propose(bind);
    assert!(source().is_null());
    repo.update_node_status(&peer, NodeStatus::Stopped, None)
        .unwrap();
    chat.confirm(&stale);
    assert!(source().is_null());
    repo.update_node_status(&peer, NodeStatus::Running, None)
        .unwrap();
    act(bind);
    assert_eq!(source()["id"], peer);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))
        .unwrap();
    let token = repo
        .create_api_token(
            "subject",
            vec![TokenPermission::HermesAgent(id.clone())],
            None,
        )
        .unwrap()
        .1;
    for name in [
        "get_consensus_monitor",
        "diagnose_node",
        "inspect_node_identity",
    ] {
        let (code,body)=mcp_call(&agent(),&server.base_url,&id,&token,
            &json!({"jsonrpc":"2.0","id":23,"method":"tools/call","params":{"name":name,"arguments":{}}}).to_string());
        assert_eq!(code, 200);
        let payload =
            serde_json::from_str::<Value>(&body).unwrap()["result"]["structuredContent"].clone();
        assert!(payload.is_object(), "{name} {body}");
        if name != "diagnose_node" {
            assert_eq!(payload["independent_source"], true);
        }
        assert!(
            !body.contains("reader-a") && !body.contains(&peer) && !body.contains("generation"),
            "{name} {body}"
        );
    }
    let reader_chat = super::super::assistant::Chat::new(&server, &peer);
    assert!(reader_chat.ask("巡检来源").contains("validator-a"));
    assert!(reader_chat
        .ask("停止")
        .contains("停机将中断 1 台节点的链上巡检"));
    let admin = repo
        .create_api_token("operations", vec![TokenPermission::AdminAll], None)
        .unwrap()
        .1;
    let (code,body)=mcp_call(&agent(),&server.base_url,&id,&admin,
        &json!({"jsonrpc":"2.0","id":24,"method":"tools/call","params":{"name":"get_inspection_source","arguments":{}}}).to_string());
    assert_eq!(code, 200);
    let overview =
        serde_json::from_str::<Value>(&body).unwrap()["result"]["structuredContent"].clone();
    assert_eq!(overview["source"]["id"], peer);
    assert_eq!(overview["candidates"][0]["id"], other);
    assert!(!body.contains("stamp"));
    act(&format!("关注身份 oracle {MEMBER}"));
    own.lock().unwrap().removed = true;
    assert!(act("巡检身份").contains("oracle（预期） · 在列"));
    assert_eq!(status()["report"]["entries"][0]["present"], true);
    repo.update_node_status(&id, NodeStatus::Stopped, None)
        .unwrap();
    act("关闭节点 RPC");
    assert_eq!(repo.node_by_name_or_id(&id).unwrap().rpc_port, 0);
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    assert_eq!(cli("--node-identity-json", &[])["source"]["id"], peer);
    chain.lock().unwrap().tip = 11;
    chain.lock().unwrap().removed = true;
    act("巡检身份");
    let last = status()["report"].clone();
    assert_eq!(last["height"], 11);
    assert_eq!(last["node_id"], id);
    assert_eq!(last["entries"][0]["lost"], true);
    chain.lock().unwrap().other_genesis = true;
    act("巡检身份");
    assert_eq!(status()["report"], last);
    let failure = status();
    assert_eq!(failure["failure"]["sample"], "source_mismatch");
    assert_eq!(failure["failure"]["source_unchanged"], true);
    assert_eq!(failure["current"], false);
    let (code,body)=mcp_call(&agent(),&server.base_url,&id,&token,
        &json!({"jsonrpc":"2.0","id":25,"method":"tools/call","params":{"name":"diagnose_node","arguments":{}}}).to_string());
    assert_eq!(code, 200);
    assert!(!body.contains("reader-a") && !body.contains(&peer) && !body.contains("generation"));
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["result"]["structuredContent"]
            ["identity_monitor"]["failure"]["sample"],
        "source_mismatch"
    );
    repo.update_node_status(&peer, NodeStatus::Stopped, None)
        .unwrap();
    assert!(repo.delete_node(&peer).is_err());
    assert!(reader_chat
        .ask("关闭节点 RPC")
        .contains("请先为以下节点切换或解除巡检来源"));
    assert_eq!(source()["running"], false);
    assert!(!chat.ask("巡检身份").contains("name=\"confirm\""));
    backup.lock().unwrap().tip = 12;
    backup.lock().unwrap().other_chain = true;
    assert!(!chat
        .ask("设置巡检来源 reader-b")
        .contains("name=\"confirm\""));
    backup.lock().unwrap().other_chain = false;
    assert_eq!(
        cli("--inspection-source-json", &["set", "reader-b"])["source"]["id"],
        other
    );
    assert!(status()["summary"].as_str().unwrap().contains("历史记录"));
    assert_eq!(status()["failure"]["source_unchanged"], false);
    let (witness, third) = typed_replica(&server, &repo, "witness-rs", 22004, NodeType::NeoRs);
    third.lock().unwrap().tip = 13;
    backup.lock().unwrap().alternate_block = Some(11);
    assert!(act("巡检身份").contains("历史区块哈希"));
    assert_eq!(status()["failure"]["sample"], "history_conflict");
    let state = status();
    let trace = &state["failure"]["review"];
    assert_eq!(trace["finding"], "matches_anchor", "{trace}");
    assert_eq!(trace["peer_id"], witness);
    assert_eq!(trace["earliest_observed"], 11);
    assert_eq!(trace["previous_agreement"], 10);
    assert_eq!(trace["peer_hash"], last["block_hash"]);
    assert_eq!(
        state["assessment"]["failure"]["review"]["different_client"],
        true
    );
    assert!(!state["assessment"].to_string().contains(&witness));
    assert_eq!(status()["failure"]["observed_height"], 12);
    assert_eq!(status()["failure"]["anchor_height"], 11);
    assert_eq!(status()["report"], last);
    // Both live clients serve a different history. Agreement between them
    // cannot replace the pinned block, even if their state roots later agree.
    third.lock().unwrap().alternate_block = Some(11);
    third.lock().unwrap().bad_root = Some(11);
    act("巡检身份");
    let divergent = status();
    let details = &divergent["failure"]["review"];
    assert_eq!(details["finding"], "different_state", "{details}");
    assert_ne!(details["reader_state_root"], details["peer_state_root"]);
    assert_eq!(divergent["report"], last);
    third.lock().unwrap().bad_root = None;
    act("巡检身份");
    let both = status();
    assert_eq!(both["failure"]["review"]["finding"], "both_changed");
    assert_eq!(both["severity"], "critical");
    assert_eq!(both["report"], last);
    third.lock().unwrap().alternate_block = None;
    backup.lock().unwrap().alternate_block = None;
    act("巡检身份");
    assert!(status()["failure"].is_null());
    assert_eq!(status()["report"]["height"], 12);
    assert_eq!(status()["report"]["entries"][0]["present"], true);
    let pending = chat.propose("巡检身份");
    assert!(cli("--inspection-source-json", &["clear"])["source"].is_null());
    chat.confirm(&pending);
    assert!(status()["summary"].as_str().unwrap().contains("历史记录"));
    assert_eq!(status()["watch_ids"].as_array().unwrap().len(), 1);
    repo.delete_node(&peer).unwrap();
}

#[test]
fn identity_anchor_and_incident_survive_worker_restarts_until_the_original_block_is_checked() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, chain) = replica(&server, &repo, "history-reader", 22020);
    repo.update_node_status(&id, NodeStatus::Running, Some(std::process::id()))
        .unwrap();
    repo.save_rpc_health_monitor_policy(neo_nexus::rpc_health::RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: 30,
    })
    .unwrap();
    let chat = super::super::assistant::Chat::new(&server, &id);
    chat.confirm(&chat.propose(&format!("关注身份 oracle {MEMBER}")));
    let db = rusqlite::Connection::open(repo.db_path()).unwrap();
    let status = || {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--identity-watch-json")
            .arg(repo.db_path())
            .arg(&id)
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let round = |revision: u64, failures: u64| {
        let engine = neo_nexus::supervision::Engine::start(server.state.engine_state()).unwrap();
        let observed = wait_until(Duration::from_secs(12), || {
            db.query_row("SELECT r.revision,COALESCE(json_extract(f.failure,'$.consecutive'),0)
            FROM identity_reports r LEFT JOIN identity_failures f ON f.node_id=r.node_id WHERE r.node_id=?1",
                [&id],|row|Ok((row.get::<_,u64>(0)?,row.get::<_,u64>(1)?)))
                .is_ok_and(|pair|pair==(revision,failures))
        });
        drop(engine);
        assert!(observed, "round {revision}, failures {failures}");
        status()
    };
    let first = round(1, 0);
    assert_eq!(first["current"], true);
    chain.lock().unwrap().tip = 20;
    chain.lock().unwrap().alternate_block = Some(10);
    let bad = round(1, 1);
    assert_eq!(bad["severity"], "critical");
    assert_eq!(bad["failure"]["review"]["finding"], "no_peer");
    assert_eq!(bad["current"], false);
    assert_eq!(bad["report"], first["report"]);
    assert_eq!(round(1, 2)["failure"]["sample"], "history_conflict");
    chain.lock().unwrap().alternate_block = None;
    chain.lock().unwrap().absent_block = Some(10);
    let missing = round(1, 3);
    assert_eq!(missing["failure"]["sample"], "history_conflict");
    assert_eq!(missing["failure"]["last_attempt"], "anchor_unavailable");
    assert_eq!(
        missing["failure"]["first_at_unix"],
        bad["failure"]["first_at_unix"]
    );
    assert_eq!(missing["severity"], "critical");
    assert_eq!(missing["report"], first["report"]);
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let page = get_page(&http, &session, &format!("{}/nodes/{id}", server.base_url))
        .into_string()
        .unwrap();
    assert!(page.contains("历史区块哈希与上次记录冲突"));
    assert!(chat.ask("诊断").contains("上次严重告警尚未解除"));
    chain.lock().unwrap().absent_block = None;
    let recovered = round(2, 0);
    assert_eq!(recovered["current"], true);
    assert_eq!(recovered["report"]["height"], 20);
    assert!(recovered["failure"].is_null());
    let events = repo
        .list_recent_events(100)
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == neo_nexus::events::EventKind::IdentityStatusChanged)
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 2);
    assert!(events[0].message.contains("身份采样恢复"));
    assert_eq!(events[0].severity, EventSeverity::Info);
    assert_eq!(events[1].severity, EventSeverity::Critical);
}
