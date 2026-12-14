use super::*;

pub(super) fn cli(repo: &Repository, flag: &str, args: &[&str], ok: bool) -> Value {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
        .arg(flag)
        .arg(repo.db_path())
        .args(args)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.success(), ok, "{flag} {err}");
    if ok {
        serde_json::from_slice(&out.stdout).unwrap()
    } else {
        assert!(out.stdout.is_empty());
        assert!(!err.contains("hidden-"));
        json!(err)
    }
}

#[test]
fn guarded_reply_disagreement_does_not_advance_or_leak() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "target", 28401);
    let (b, right) = replica(&server, &repo, "peer", 28402);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    run("--switch-read-route-json", &["team", &b, &a], true);
    let chat = super::super::assistant::Chat::new(&server, &a);
    let key = chat.propose("启用路由保护 team peer");
    assert!(chat.confirm(&key).contains("已应用"));
    assert!(chat
        .ask("路由查询 team getblockcount")
        .contains("paired_checkpoint"));
    left.lock().unwrap().tip = 11;
    right.lock().unwrap().tip = 11;
    right.lock().unwrap().wrong_balance = true;
    let query = |success| {
        run(
            "--route-query-json",
            &["team", "getnep17balances", r#"["hidden-account"]"#],
            success,
        )
    };
    let incidents = || run("--route-incidents-json", &["team"], true);
    for _ in 0..2 {
        assert!(query(false)
            .as_str()
            .unwrap()
            .contains("$.balance[0].amount"));
    }
    assert_eq!(run("--read-routes-json", &[], true)[0]["height"], 10);
    let list = incidents();
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert!(!list.to_string().contains("hidden-"));
    assert_eq!(list[0]["field"], "$.balance[0].amount");
    assert_eq!(list[0]["height"], 11);
    run("--handoff-read-route-json", &["team", &a, &b], false);
    assert_eq!(run("--read-routes-json", &[], true)[0]["node_id"], a);
    assert!(chat.ask("路由异常 team").contains("$.balance[0].amount"));
    let diagnosis = chat.ask("诊断");
    assert!(diagnosis.contains("资产索引进度") && diagnosis.contains("路由异常 team"));
    assert!(!diagnosis.contains("hidden-"));
    let events = repo.list_recent_events(80).unwrap();
    assert!(events.iter().all(|e| !e.message.contains("hidden-")));
    assert_eq!(
        events
            .iter()
            .filter(|e| e.severity == EventSeverity::Critical && e.message.contains("$.balance"))
            .count(),
        1
    );
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&a))
        .unwrap();
    let token = repo
        .create_api_token("team-admin", vec![TokenPermission::AdminAll], None)
        .unwrap()
        .1;
    let call = |name: &str, args: Value| {
        let (status,reply)=mcp_call(&agent(),&server.base_url,&a,&token,&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string());
        assert_eq!(status, 200, "{reply}");
        serde_json::from_str::<Value>(&reply).unwrap()["result"]["structuredContent"].clone()
    };
    assert_eq!(call("get_route_incidents", json!({"route":"team"})), list);
    let report = call(
        "verify_route_view",
        json!({"route":"team","view":"balance","subject":"NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v"}),
    );
    assert!(report.is_null());
    right.lock().unwrap().wrong_balance = false;
    let report = call(
        "verify_route_view",
        json!({"route":"team","view":"balance","subject":"NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v"}),
    );
    assert_eq!(report["result"]["neo"], "17");
    assert_eq!(report["witness"], b);
    assert_eq!(
        call(
            "query_read_route",
            json!({"route":"team","method":"getblockhash","params":[10]})
        )["query_height"],
        10
    );
    run(
        "--routed-rpc-json",
        &["team", "getnep17balances", r#"["different"]"#],
        true,
    );
    assert_eq!(incidents(), list);
    assert_eq!(query(true)["assurance"], "paired_stable_tip");
    assert_eq!(incidents(), json!([]));
    let preview = call(
        "plan_route_handoff",
        json!({"route":"team","target":"peer"}),
    );
    assert_eq!(preview["witness"]["id"], a);
    assert_eq!(preview["target"]["id"], b);
    assert_eq!(preview["requires_live_verification"], true);
    assert!(repo
        .list_recent_events(30)
        .unwrap()
        .iter()
        .any(|e| e.message.contains("same request now agrees")));
    right.lock().unwrap().wrong_balance = true;
    right.lock().unwrap().mine_on_read = true;
    assert!(query(false).as_str().unwrap().contains("Chain changed"));
    assert_eq!(incidents(), json!([]));
    for (method, params) in [
        ("sendrawtransaction", "[]"),
        ("getblockhash", "[12]"),
        ("getpeers", "[]"),
        ("getblockcount", "[1]"),
    ] {
        run("--routed-rpc-json", &["team", method, params], false);
    }
    assert_eq!(
        run("--routed-rpc-json", &["team", "getblockcount"], true),
        12
    );
}

#[test]
fn guarded_neox_queries_pin_latest_and_reject_different_receipts() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, _) = typed_replica(&server, &repo, "geth", 28411, NodeType::NeoXGeth);
    let (b, right) = typed_replica(&server, &repo, "reth", 28412, NodeType::NeoXReth);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    run("--switch-read-route-json", &["x", &b, &a], true);
    run("--guard-read-route-json", &["x", &a, &a], false);
    run("--guard-read-route-json", &["x", &a, &b], true);
    right.lock().unwrap().tip = 12;
    run("--handoff-read-route-json", &["x", &a, &b], false);
    for (tag, expected) in [("latest", "0xa"), ("earliest", "0x0"), ("0x9", "0x9")] {
        let reply = run(
            "--route-query-json",
            &["x", "eth_getBalance", &format!(r#"["addr","{tag}"]"#)],
            true,
        );
        assert_eq!(reply["result"], expected);
        assert_eq!(reply["assurance"], "paired_indexed");
    }
    for tag in ["pending", "0xb", "safe"] {
        run(
            "--routed-rpc-json",
            &["x", "eth_getBalance", &format!(r#"["addr","{tag}"]"#)],
            false,
        );
    }
    right.lock().unwrap().tip = 10;
    let changed = run("--handoff-read-route-json", &["x", &a, &b], true);
    assert_eq!(changed["guard"]["witness_id"], a);
    assert_eq!(changed["node_id"], b);
    assert_eq!(
        run("--route-query-json", &["x", "eth_chainId"], true)["target"],
        b
    );
    run("--handoff-read-route-json", &["x", &b, &a], true);
    let receipt = |id: u32, ok| {
        run(
            "--routed-rpc-json",
            &[
                "x",
                "eth_getTransactionReceipt",
                &json!([format!("0x{id:064x}")]).to_string(),
            ],
            ok,
        )
    };
    receipt(112, false);
    assert_eq!(receipt(111, true)["status"], "0x1");
    right.lock().unwrap().wrong_balance = true;
    receipt(111, false);
    assert_eq!(
        run("--route-incidents-json", &["x"], true)[0]["field"],
        "$.status"
    );
    run("--unguard-read-route-json", &["x", &a], true);
    assert_eq!(
        run("--route-query-json", &["x", "eth_blockNumber"], true)["assurance"],
        "single_checkpoint"
    );
    run("--remove-read-route-json", &["x", &a], true);
    run("--switch-read-route-json", &["x", &b, &a], true);
    assert_eq!(run("--route-incidents-json", &["x"], true), json!([]));
}
