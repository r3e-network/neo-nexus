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
fn matching_invalid_nep17_replies_cannot_resolve_a_recorded_disagreement() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "balance-main", 28413);
    let (b, right) = replica(&server, &repo, "balance-peer", 28414);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["pair", &a, &b],
        true,
    );
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&a))
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let incidents = || {
        db.query_row(
            "SELECT COUNT(*) FROM route_incidents WHERE route='pair'",
            [],
            |row| row.get::<_, usize>(0),
        )
        .unwrap()
    };
    let http = patient_agent();
    let request=json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":{
        "name":"query_read_route","arguments":{"route":"pair","method":"getnep17balances","params":["NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v"]}
    }}).to_string();
    let reads = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    let query = |x: &'static str, y: &'static str| {
        left.lock().unwrap().nep17_reply = Some(x);
        right.lock().unwrap().nep17_reply = Some(y);
        let (status, raw) = mcp_call(&http, &server.base_url, &a, TOKEN, &request);
        assert_eq!(status, 200);
        assert!(!raw.contains("hidden-reply"));
        serde_json::from_str::<Value>(&raw).unwrap()["result"]["structuredContent"].clone()
    };
    let empty = r#"{"balance":[]}"#;
    let valid = r#"{"balance":[{"amount":"12"}]}"#;
    assert!(query(valid, empty).is_null());
    assert_eq!(incidents(), 1);
    for invalid in [
        "null",
        "{}",
        r#"{"balance":[],"address":"synthetic-mismatch"}"#,
        r#"{"balance":[],"address":null}"#,
        r#"{"balance":null}"#,
        r#"{"balance":0}"#,
        r#"{"balance":[null]}"#,
        r#"{"balance":[{}]}"#,
        r#"{"balance":[{"amount":""}]}"#,
        r#"{"balance":[{"amount":"hidden-reply"}]}"#,
        r#"{"balance":[{"amount":"-1"}]}"#,
        r#"{"balance":[{"amount":" 1"}]}"#,
        r#"{"balance":[{"amount":"1e8"}]}"#,
        r#"{"balance":[{"amount":true}]}"#,
        r#"{"balance":[{"amount":0.1}]}"#,
        r#"{"balance":[{"amount":"1","lastupdatedblock":-1}]}"#,
        r#"{"balance":[{"amount":"1","lastupdatedblock":11}]}"#,
        r#"{"balance":[{"amount":"1","lastupdatedblock":"9"}]}"#,
        r#"{"balance":[{"amount":"1","error":"hidden-reply"}]}"#,
        r#"{"error":{"code":-1,"message":"hidden-reply"},"balance":[]}"#,
    ] {
        let before = reads();
        assert!(query(invalid, invalid).is_null(), "{invalid}");
        assert_eq!(incidents(), 1);
        assert_eq!(reads() - before, 12);
    }
    // Differences, including malformed values on only one side, stay visible.
    assert!(query(valid, r#"{"balance":[{"amount":"hidden-reply"}]}"#).is_null());
    assert_eq!(incidents(), 1);
    for good in [
        empty,
        valid,
        r#"{"balance":[],"address":"NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v"}"#,
        r#"{"balance":[],"address":"0x3385d9a741308f0694913f116a574e7fd4dd6d91"}"#,
        r#"{"balance":[{"amount":0,"lastupdatedblock":0}]}"#,
        r#"{"balance":[{"amount":"0","lastupdatedblock":10}],"error":null}"#,
        r#"{"balance":[{"amount":"18446744073709551616000000000000000000000000000000000000000"}]}"#,
    ] {
        let before = reads();
        let report = query(good, good);
        assert_eq!(report["assurance"], "paired_stable_tip");
        assert_eq!(
            report["result"],
            serde_json::from_str::<Value>(good).unwrap()
        );
        assert_eq!(incidents(), 0);
        assert_eq!(reads() - before, 22);
    }
}

#[test]
fn invalid_matching_n3_objects_cannot_clear_a_guarded_read_incident() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "detail-main", 28417);
    let (b, right) = replica(&server, &repo, "detail-peer", 28418);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["pair", &a, &b],
        true,
    );
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&a))
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let incidents = || {
        db.query_row(
            "SELECT COUNT(*) FROM route_incidents WHERE route='pair'",
            [],
            |row| row.get::<_, usize>(0),
        )
        .unwrap()
    };
    let http = patient_agent();
    let reads = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    let query = |method: &str, params: &Value, x: &'static str, y: &'static str| {
        left.lock().unwrap().n3_object_reply = Some(x);
        right.lock().unwrap().n3_object_reply = Some(y);
        let request = json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":{
            "name":"query_read_route","arguments":{"route":"pair","method":method,"params":params}
        }})
        .to_string();
        let (status, raw) = mcp_call(&http, &server.base_url, &a, TOKEN, &request);
        assert_eq!(status, 200);
        assert!(!raw.contains("hidden-reply"));
        serde_json::from_str::<Value>(&raw).unwrap()["result"]["structuredContent"].clone()
    };
    let good = r#"{"index":10,"hash":"0x000000000000000000000000000000000000000000000000000000000000000a"}"#;
    let wrong = r#"{"index":9,"hash":"0x0000000000000000000000000000000000000000000000000000000000000009"}"#;
    let encoded = r#""AAEC""#;
    for (method, arg, assurance) in [
        ("getblock", json!(10), "paired_indexed"),
        ("getblockheader", json!(10), "paired_indexed"),
        (
            "getrawtransaction",
            json!(format!("0x{:064x}", 10)),
            "paired_stable_tip",
        ),
    ] {
        let detailed = json!([arg, true]);
        assert!(query(method, &detailed, good, wrong).is_null());
        assert_eq!(incidents(), 1);
        for bad in [encoded, "null", wrong, r#""<html>hidden-reply</html>""#] {
            let before = reads();
            assert!(
                query(method, &detailed, bad, bad).is_null(),
                "{method} {bad}"
            );
            assert_eq!(reads() - before, 12);
            assert_eq!(incidents(), 1);
        }
        assert_eq!(query(method, &detailed, good, good)["assurance"], assurance);
        assert_eq!(incidents(), 0);
    }
    let uppercase = format!("0X{:064X}", 10);
    let tx = "getrawtransaction";
    for flag in [json!(false), json!(null), json!(0), json!(0.0), json!("")] {
        assert_eq!(
            query(tx, &json!([uppercase, flag]), encoded, encoded)["assurance"],
            "paired_stable_tip"
        );
    }
    for flag in [json!(true), json!(1), json!("false")] {
        let args = json!([uppercase, flag]);
        assert!(query(tx, &args, encoded, encoded).is_null());
        assert_eq!(
            query(tx, &args, good, good)["assurance"],
            "paired_stable_tip"
        );
    }
    let check_live = |method: &str,
                      args: Value,
                      first: &'static str,
                      second: &'static str,
                      invalid: &[&'static str]| {
        assert!(query(method, &args, first, second).is_null());
        assert_eq!(incidents(), 1);
        for &bad in invalid {
            let before = reads();
            assert!(query(method, &args, bad, bad).is_null(), "{method} {bad}");
            assert_eq!(incidents(), 1);
            assert_eq!(reads() - before, 12);
        }
        for valid in [first, second] {
            assert_eq!(
                query(method, &args, valid, valid)["assurance"],
                "paired_stable_tip"
            );
            assert_eq!(incidents(), 0);
        }
    };
    check_live(
        "gettransactionheight",
        json!([uppercase]),
        "0",
        "10",
        &["-1", "11", "null", r#""10""#],
    );
    check_live(
        "getapplicationlog",
        json!([uppercase, "Application"]),
        r#"{"txid":"0x000000000000000000000000000000000000000000000000000000000000000a","executions":[]}"#,
        r#"{"txid":"0x000000000000000000000000000000000000000000000000000000000000000a","blockhash":"0x000000000000000000000000000000000000000000000000000000000000000b","executions":[{"trigger":"Application","vmstate":"FAULT"}]}"#,
        &[
            r#"{"txid":"0x000000000000000000000000000000000000000000000000000000000000000a","executions":null}"#,
            r#"{"txid":"0x000000000000000000000000000000000000000000000000000000000000000b","executions":[]}"#,
            r#"{"executions":[]}"#,
            r#"{"txid":"0x000000000000000000000000000000000000000000000000000000000000000a","txId":"0x000000000000000000000000000000000000000000000000000000000000000b","executions":[]}"#,
            r#"{"blockhash":"0x000000000000000000000000000000000000000000000000000000000000000a","blockHash":"0x000000000000000000000000000000000000000000000000000000000000000b","executions":[]}"#,
            r#"{"blockhash":"0x000000000000000000000000000000000000000000000000000000000000000a","txid":"0x000000000000000000000000000000000000000000000000000000000000000b","executions":[]}"#,
            r#"{"txid":"0x000000000000000000000000000000000000000000000000000000000000000a","blockhash":false,"executions":[]}"#,
            r#"{"txid":"0x000000000000000000000000000000000000000000000000000000000000000a","executions":[false]}"#,
        ],
    );
    let block_log = r#"{"blockhash":"0x000000000000000000000000000000000000000000000000000000000000000a","executions":[{"trigger":"OnPersist"},{"trigger":"PostPersist"}]}"#;
    assert_eq!(
        query(
            "getapplicationlog",
            &json!([uppercase]),
            block_log,
            block_log
        )["assurance"],
        "paired_stable_tip"
    );
    for (method, args) in [
        ("invokefunction", json!(["neo", "test"])),
        ("invokescript", json!(["AAEC"])),
    ] {
        check_live(
            method,
            args,
            r#"{"state":"HALT","stack":[]}"#,
            r#"{"state":"FAULT","stack":["error: Circular reference.",{}]}"#,
            &[
                r#"{"state":"HALT"}"#,
                r#"{"state":"FAULT","stack":"bad"}"#,
                r#"{"state":"BREAK","stack":[]}"#,
                r#"{"state":"HALT","stack":[],"exception":"hidden-reply"}"#,
                r#"{"state":"HALT","stack":[],"error":{"message":"hidden-reply"}}"#,
            ],
        );
    }
    for raw in [json!([10]), json!([10, false])] {
        for bad in [
            r#""""#,
            r#""AA A""#,
            r#""AB==""#,
            r#""<html>hidden-reply</html>""#,
        ] {
            assert!(query("getblock", &raw, bad, bad).is_null(), "{bad}");
        }
        for valid in [encoded, r#""AA==""#, r#""AAE=""#] {
            assert_eq!(
                query("getblock", &raw, valid, valid)["assurance"],
                "paired_indexed"
            );
        }
    }
}

#[test]
fn invalid_guarded_parameters_do_not_probe_either_chain() {
    for (kind, invalid, method, params) in [
        (
            NodeType::NeoRs,
            vec![
                ("getblockcount", json!([0])),
                ("getbestblockhash", json!([true])),
                ("getblockhash", json!([])),
                ("getblockhash", json!([-1])),
                ("getstateroot", json!([1.5])),
                ("getstateroot", json!([1, true])),
                ("getblock", json!(["latest"])),
                ("getblockheader", json!([10, 1])),
            ],
            "getblockhash",
            json!([11]),
        ),
        (
            NodeType::NeoXGeth,
            vec![
                ("eth_chainId", json!([true])),
                ("eth_getBlockByNumber", json!(["latest", 1])),
                ("eth_getBalance", json!(["fixture", "pending"])),
                ("eth_getBalance", json!(["fixture", null])),
                ("eth_getTransactionReceipt", json!(["0x1"])),
            ],
            "eth_getBalance",
            json!(["fixture", "0xb"]),
        ),
    ] {
        let server = spawn_server();
        let repo = Repository::open(&server.db_path).unwrap();
        let (a, left) = typed_replica(&server, &repo, "read-a", 28415, kind);
        let (b, right) = typed_replica(&server, &repo, "read-b", 28416, kind);
        cli(
            &repo,
            "--create-guarded-route-json",
            &["pair", &a, &b],
            true,
        );
        repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&a))
            .unwrap();
        let http = patient_agent();
        let ask = |method: &str, params: Value| {
            let request = json!({"id":1,"jsonrpc":"2.0","method":"tools/call","params":{
                "name":"query_read_route","arguments":{"route":"pair","method":method,"params":params}
            }});
            let (status, raw) = mcp_call(&http, &server.base_url, &a, TOKEN, &request.to_string());
            assert_eq!(status, 200);
            serde_json::from_str::<Value>(&raw).unwrap()
        };
        let reads = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
        let before = reads();
        for (method, args) in invalid {
            assert!(ask(method, args)["error"].is_object(), "{method}");
            assert_eq!(reads(), before, "{method}");
        }
        if kind == NodeType::NeoRs {
            for method in [
                "getrawtransaction",
                "getapplicationlog",
                "gettransactionheight",
            ] {
                for args in [
                    json!([]),
                    json!([null]),
                    json!([42]),
                    json!(["0xabc", true]),
                    json!(["0".repeat(65)]),
                    json!(["g".repeat(64)]),
                    json!([format!(" {:064x}", 10)]),
                ] {
                    assert!(ask(method, args)["error"].is_object(), "{method}");
                    assert_eq!(reads(), before, "{method}");
                }
            }
        }
        // A syntactically valid request beyond the old pin needs fresh tips.
        assert!(ask(method, params.clone())["error"].is_object());
        assert!(reads() > before);
        left.lock().unwrap().tip = 11;
        right.lock().unwrap().tip = 11;
        assert_eq!(
            ask(method, params)["result"]["structuredContent"]["query_height"],
            11
        );
    }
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
