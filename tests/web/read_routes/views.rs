use super::super::assistant::Chat;
use super::{replies::cli, *};

const ADDRESS: &str = "NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v";

fn ticket(chat: &Chat) -> String {
    let page = chat.ask("路由回执 group");
    page.split_once("name=\"lookup_ticket\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap()
        .into()
}

#[test]
fn guarded_views_share_one_checkpoint_and_reject_inconsistent_business_replies() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "first", 28701);
    let (b, right) = replica(&server, &repo, "peer", 28702);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    run("--switch-read-route-json", &["group", &b, &a], true);
    run("--route-balance-json", &["group", ADDRESS], false);
    run("--route-governance-json", &["group"], false);
    run("--guard-read-route-json", &["group", &a, &b], true);
    let chat = Chat::new(&server, &a);
    let balance = |ok| run("--route-balance-json", &["group", ADDRESS], ok);
    let incidents = || run("--route-incidents-json", &["group"], true);
    assert_eq!(
        balance(true)["result"],
        json!({"address":ADDRESS,"neo":"17","gas":"7.531"})
    );
    assert!(chat
        .ask(&format!("路由余额 group {ADDRESS}"))
        .contains("17 NEO · 7.531 GAS"));
    for data in [&left, &right] {
        let mut chain = data.lock().unwrap();
        chain.valid_governance = true;
        chain.tip = 12;
    }
    right.lock().unwrap().wrong_balance = true;
    balance(false);
    assert_eq!(run("--read-routes-json", &[], true)[0]["height"], 10);
    assert_eq!(incidents()[0]["field"], "$.gas");
    right.lock().unwrap().bad_votes = true;
    run("--route-governance-json", &["group"], false);
    let rows = incidents();
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert!(rows
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["field"] == "$.candidates[0].votes"));
    right.lock().unwrap().bad_votes = false;
    assert!(chat.ask("路由治理 group").contains("29 票"));
    assert_eq!(incidents().as_array().unwrap().len(), 1);
    right.lock().unwrap().wrong_balance = false;
    assert_eq!(balance(true)["checkpoint"], 12);
    assert_eq!(incidents(), json!([]));
    right.lock().unwrap().mine_on_read = true;
    assert!(balance(false).as_str().unwrap().contains("Chain changed"));
    assert_eq!(incidents(), json!([]));
}

#[test]
fn governance_rejects_two_matching_but_contradictory_replies() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "election", 28747);
    let (b, right) = replica(&server, &repo, "election-peer", 28748);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    for data in [&left, &right] {
        *data.lock().unwrap() = Chain {
            tip: 10,
            valid_governance: true,
            other_member: true,
            ..Default::default()
        };
    }
    let ask = |q| Chat::new(&server, &a).ask(q);
    assert!(!ask("路由治理 group").contains("双节点核验通过"));
    assert_eq!(
        (
            left.lock().unwrap().rpc_reads,
            right.lock().unwrap().rpc_reads
        ),
        (7, 5)
    );
    assert!(!ask("治理概览").contains("29 票"));
    assert_eq!(
        cli(&repo, "--route-incidents-json", &["group"], true),
        json!([])
    );
    left.lock().unwrap().other_member = false;
    assert!(!ask("路由治理 group").contains("双节点核验通过"));
    assert_eq!(
        cli(&repo, "--route-incidents-json", &["group"], true),
        json!([])
    );
    right.lock().unwrap().other_member = false;
    assert!(ask("路由治理 group").contains("双节点核验通过"));
    assert!(ask("治理概览").contains("29 票"));
}

#[test]
fn governance_keeps_unrelated_roles_and_never_echoes_node_errors() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, data) = replica(&server, &repo, "election-identity", 28749);
    let inspect = || cli(&repo, "--node-identity-json", &[&id], true);
    *data.lock().unwrap() = Chain {
        tip: 10,
        valid_governance: true,
        failed_validator_read: true,
        ..Default::default()
    };
    let failed = Chat::new(&server, &id).ask("治理概览");
    assert!(!failed.contains("hidden-origin") && !failed.contains("29 票"));
    let partial = inspect();
    assert_eq!(partial["committee"]["count"], 1);
    assert!(partial["validators"]["count"].is_null());
    data.lock().unwrap().failed_validator_read = false;
    data.lock().unwrap().other_member = true;
    let unknown = inspect();
    for duty in ["committee", "validators"] {
        assert_eq!(
            unknown[duty],
            json!({"count":null, "includes_bound_key":null})
        );
    }
    assert!(unknown["designations"]
        .as_object()
        .unwrap()
        .values()
        .any(|role| role["count"] == 1));
    data.lock().unwrap().other_member = false;
    assert_eq!(inspect()["validators"]["count"], 1);
}

#[test]
fn interactive_comparisons_stop_at_changed_sources_and_ignore_unused_peers() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let (started, wait) = std::sync::mpsc::channel();
    let gate = Arc::new(ReadGate {
        started,
        release: tokio::sync::Notify::new(),
    });
    let source = |name, port| {
        controlled_replica(
            &server,
            &repo,
            name,
            port,
            NodeType::NeoRs,
            Some(gate.clone()),
        )
    };
    let (a, left) = source("first", 28770);
    let (b, right) = source("second", 28771);
    let (c, witness) = source("third", 28772);
    let calls = || [&left, &right, &witness].map(|n| n.lock().unwrap().rpc_reads);
    for (entry, change, pause) in [
        ("核验区间 6 10 second", "peer", [5, 0, 0]),
        ("对比 second", "restart", [0, 5, 0]),
        ("核验交易 10 0 second", "lab", [5, 0, 0]),
        ("定位执行分歧 10 0 second", "restart", [6, 0, 0]),
        ("page", "logout", [1, 0, 0]),
        ("page", "peer", [0, 5, 0]),
        ("mcp", "disabled", [5, 0, 0]),
        ("mcp", "witness", [0, 0, 5]),
        ("mcp", "unused", [5, 0, 0]),
        ("page", "unused", [5, 0, 0]),
    ] {
        db.execute("UPDATE nodes SET network='private' WHERE id=?1", [&b])
            .unwrap();
        repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&a))
            .unwrap();
        for (node, pause_at) in [&left, &right, &witness].into_iter().zip(pause) {
            *node.lock().unwrap() = Chain {
                tip: 10,
                pause_at,
                ..Default::default()
            };
        }
        if change == "witness" {
            right.lock().unwrap().bad_root = Some(7);
        }
        let base = server.base_url.clone();
        let session = signed_in(&agent(), &base);
        let (x, y, cookie) = (a.clone(), b.clone(), session.clone());
        let chat = (!matches!(entry, "page" | "mcp")).then(|| Chat::patient(&server, &a));
        let response = std::thread::spawn(move || {
            if let Some(chat) = chat {
                return (200, chat.ask(entry));
            }
            if entry == "mcp" {
                let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                    "name":"compare_chain_state","arguments":{"peer_id":y,"height":10,"from_height":6}
                }});
                return mcp_call(&patient_agent(), &base, &x, TOKEN, &request.to_string());
            }
            let r = get_page(
                &patient_agent(),
                &cookie,
                &format!("{base}/compare?left={x}&right={y}"),
            );
            (r.status(), r.into_string().unwrap())
        });
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        let before = calls();
        match change {
            "logout" => {
                assert_eq!(
                    post_form_as(
                        &agent(),
                        &session,
                        &format!("{}/logout", server.base_url),
                        ""
                    )
                    .status(),
                    303
                );
            }
            "peer" => {
                db.execute("UPDATE nodes SET network='mainnet' WHERE id=?1", [&b])
                    .unwrap();
            }
            "lab" => {
                db.execute("INSERT INTO lab_members (node_id,magic,position,profile) VALUES (?1,111,0,'{}')",[&a]).unwrap();
            }
            "disabled" => {
                let mut guest = repo.load_hermes_agent(&a).unwrap().unwrap();
                guest.enabled = false;
                repo.save_hermes_agent(&guest).unwrap();
            }
            _ => {
                db.execute(
                    "INSERT INTO runtime_events (occurred_at_unix,node_id,kind,severity,message)
                 VALUES (0,?1,'node-restarted','info','fixture')",
                    [if change == "restart" { &a } else { &c }],
                )
                .unwrap();
            }
        }
        gate.release.notify_one();
        let (status, reply) = response.join().unwrap();
        if change == "lab" {
            db.execute("DELETE FROM lab_members WHERE node_id=?1", [&a])
                .unwrap();
        }
        if change == "unused" {
            assert_eq!(
                calls(),
                if entry == "page" {
                    [5, 5, 0]
                } else {
                    [13, 13, 0]
                }
            );
            assert!(reply.contains(if entry == "page" {
                "Block and state agree"
            } else {
                "structuredContent"
            }));
            continue;
        }
        assert_eq!(calls(), before, "{entry} {change}");
        assert!(
            !reply.contains("structuredContent")
                && !reply.contains("Block and state agree")
                && !reply.contains("Use second node for reads")
                && !reply.contains("一致 5")
                && !reply.contains("block_hash"),
            "{entry} {change}"
        );
        if change == "logout" {
            assert_eq!(status, 303);
            assert!(!reply.contains("Compare nodes"));
        }
    }
}

#[test]
fn governance_stops_at_the_next_read_when_its_source_changes() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let (started, wait) = std::sync::mpsc::channel();
    let gate = Arc::new(ReadGate {
        started,
        release: tokio::sync::Notify::new(),
    });
    let (id, data) = controlled_replica(
        &server,
        &repo,
        "governance-monitor",
        28767,
        NodeType::NeoRs,
        Some(gate.clone()),
    );
    let other = create_node(&server.db_path, "other-source", 28768);
    for (pause_at, change) in [
        (1, "network"),
        (6, "network"),
        (6, "pid"),
        (1, "restart"),
        (13, "restart"),
        (6, "other"),
        (6, "noise"),
    ] {
        db.execute(
            "UPDATE nodes SET network='private',pid=101 WHERE id=?1",
            [&id],
        )
        .unwrap();
        *data.lock().unwrap() = Chain {
            tip: 10,
            pause_at,
            valid_governance: true,
            ..Default::default()
        };
        let chat = Chat::patient(&server, &id);
        let response = std::thread::spawn(move || chat.ask("治理概览"));
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        match change {
            "network" => db.execute("UPDATE nodes SET network='mainnet' WHERE id=?1", [&id]),
            "pid" => db.execute("UPDATE nodes SET pid=102 WHERE id=?1", [&id]),
            _ => db.execute(
                "INSERT INTO runtime_events (occurred_at_unix,node_id,kind,severity,message)
                 VALUES (0,?1,?2,'info','fixture')",
                rusqlite::params![
                    if change == "other" { &other } else { &id },
                    if change == "noise" {
                        "rpc-health-changed"
                    } else {
                        "node-restarted"
                    },
                ],
            ),
        }
        .unwrap();
        gate.release.notify_one();
        let reply = response.join().unwrap();
        let valid = matches!(change, "other" | "noise");
        assert_eq!(
            data.lock().unwrap().rpc_reads,
            if valid { 13 } else { pause_at },
            "{change} at {pause_at}"
        );
        assert_eq!(reply.contains("29 票"), valid, "{change} at {pause_at}");
    }
}

#[test]
fn governance_stops_at_logout_and_does_not_retry_an_http_gate() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (started, wait) = std::sync::mpsc::channel();
    let gate = Arc::new(ReadGate {
        started,
        release: tokio::sync::Notify::new(),
    });
    let (a, left) = controlled_replica(
        &server,
        &repo,
        "governance-source",
        28750,
        NodeType::NeoGo,
        Some(gate.clone()),
    );
    let (b, right) = replica(&server, &repo, "governance-peer", 28751);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    for (question, peer_reads) in [("治理概览", 0), ("路由治理 group", 5)] {
        for (method, pause_at) in [
            ("getversion", 1),
            ("getcommittee", 6),
            ("getnextblockvalidators", 7),
            ("getcandidates", 8),
        ] {
            for logout in [true, false] {
                *left.lock().unwrap() = Chain {
                    tip: 10,
                    valid_governance: true,
                    pause_at: if logout { pause_at } else { 0 },
                    http_limited: (!logout).then_some(method),
                    ..Default::default()
                };
                *right.lock().unwrap() = Chain {
                    tip: 10,
                    valid_governance: true,
                    ..Default::default()
                };
                if logout {
                    let http = agent();
                    let session = signed_in(&http, &server.base_url);
                    let owner = session.clone();
                    let endpoint = format!("{}/assistant", server.base_url);
                    let form = format!("node={a}&question={}", html::urlencoding_lite(question));
                    let response =
                        std::thread::spawn(move || post_form_as(&http, &owner, &endpoint, &form));
                    wait.recv_timeout(Duration::from_secs(5)).unwrap();
                    assert_eq!(
                        post_form_as(
                            &agent(),
                            &session,
                            &format!("{}/logout", server.base_url),
                            ""
                        )
                        .status(),
                        303
                    );
                    gate.release.notify_one();
                    response.join().unwrap();
                } else {
                    assert!(!Chat::new(&server, &a).ask(question).contains("29 票"));
                }
                assert_eq!(
                    left.lock().unwrap().rpc_reads,
                    pause_at,
                    "{question} {method}"
                );
                assert_eq!(
                    right.lock().unwrap().rpc_reads,
                    if pause_at == 1 { 0 } else { peer_reads }
                );
            }
        }
    }
}

#[test]
fn a_single_n3_receipt_reports_its_scope_and_stops_on_impossible_counts() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, data) = typed_replica(&server, &repo, "single", 28731, NodeType::NeoRs);
    let read = |tip, confirmations, tx: u64, failed_execution| {
        let chat = Chat::new(&server, &id);
        let ticket = chat.receipt_ticket();
        *data.lock().unwrap() = Chain {
            tip,
            confirmations,
            failed_execution,
            ..Default::default()
        };
        let page = chat.submit(&format!("lookup=0x{tx:064x}&lookup_ticket={ticket}"));
        (page, data.lock().unwrap().rpc_reads)
    };
    let max = u64::from(u32::MAX);
    for tip in [max - 1, max + 1] {
        let (page, reads) = read(tip, None, 111, false);
        assert_eq!(reads, 2, "ambiguous or invalid count {}", tip + 1);
        assert!(!page.contains("查询前高度") && !page.contains("执行成功"));
    }
    for count in [max + 2, u64::MAX] {
        let (page, reads) = read(10, Some(count), 111, false);
        assert_eq!(reads, 4);
        assert!(page.contains("交易确认次数无效") && !page.contains("执行成功"));
    }
    // The tip can advance after the identity check.
    for (tip, count) in [(10, 12), (max, max + 1)] {
        let (page, reads) = read(tip, Some(count), 111, false);
        assert_eq!(reads, 5);
        assert!(page.contains(&format!("已确认 {count} 次 · 执行成功")));
        assert!(page.contains("单节点报告") && page.contains("未独立核验区块归属"));
    }
    let (page, reads) = read(10, Some(3), 111, true);
    assert_eq!(reads, 5);
    assert!(page.contains("已确认 3 次 · 执行失败"));
    let (page, reads) = read(10, None, 0, false);
    assert_eq!(reads, 4);
    assert!(page.contains("未找到") && !page.contains("另一笔交易"));
}

fn start_receipt(
    server: &Server,
    id: &str,
    question: &str,
) -> (String, std::thread::JoinHandle<ureq::Response>) {
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let endpoint = format!("{}/assistant", server.base_url);
    let form = format!("node={id}&question={}", html::urlencoding_lite(question));
    assert_eq!(
        post_form_as(&http, &session, &endpoint, &form).status(),
        303
    );
    let page = get_page(&http, &session, &format!("{endpoint}?node={id}"))
        .into_string()
        .unwrap();
    let ticket = page
        .split_once("name=\"lookup_ticket\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    let form = format!("node={id}&lookup=0x{:064x}&lookup_ticket={ticket}", 111);
    let owner = session.clone();
    (
        session,
        std::thread::spawn(move || post_form_as(&http, &owner, &endpoint, &form)),
    )
}

#[test]
fn assistant_loads_only_the_chosen_configuration_and_preserves_the_selector() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = create_node(&server.db_path, "selected", 26912);
    let other = create_node(&server.db_path, "unused", 26914);
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute("UPDATE nodes SET name=?1 WHERE id=?2", [&id, &other])
        .unwrap();
    let chat = Chat::new(&server, &id);
    let original = chat.page();
    let long = serde_json::to_string(&vec!["argument".repeat(128); 16]).unwrap();
    db.execute("UPDATE nodes SET args=?1 WHERE id=?2", [&long, &other])
        .unwrap();
    assert!(chat.page() == original);
    db.execute("UPDATE nodes SET args=x'FF' WHERE id=?1", [&other])
        .unwrap();
    assert!(repo.list_nodes().is_err());
    assert!(chat.page().contains("已隐藏不可用的节点"));
    assert!(chat.ask("node.diagnose").contains("neoos.intent.plan/v1"));
    for target in ["selected", &other] {
        assert!(!Chat::new(&server, target)
            .ask("node.diagnose")
            .contains("neoos.intent.plan/v1"));
    }
    db.execute("UPDATE nodes SET args='[]' WHERE id=?1", [&other])
        .unwrap();
    assert!(Chat::new(&server, &other)
        .ask("node.diagnose")
        .contains("neoos.intent.plan/v1"));
    for (column, invalid_value) in [
        ("node_type", "'hidden-invalid-value'"),
        ("network", "'hidden-invalid-value'"),
        ("status", "'hidden-invalid-value'"),
        ("storage_engine", "'hidden-invalid-value'"),
        ("p2p_port", "-1"),
        ("ws_port", "65536"),
        ("binary_path", "x'FF'"),
    ] {
        let old: rusqlite::types::Value = db
            .query_row(
                &format!("SELECT {column} FROM nodes WHERE id=?1"),
                [&other],
                |row| row.get(0),
            )
            .unwrap();
        db.execute(
            &format!("UPDATE nodes SET {column}={invalid_value} WHERE id=?1"),
            [&other],
        )
        .unwrap();
        let page = Chat::new(&server, &id).ask("node.diagnose");
        assert!(page.contains("neoos.intent.plan/v1") && page.contains("已隐藏不可用的节点"));
        assert!(
            !page.contains("hidden-invalid-value")
                && !page.contains(&format!("<option value=\"{other}\""))
        );
        let invalid = Chat::new(&server, &other).ask("node.diagnose");
        assert!(
            invalid.contains("目标节点配置不可用") && !invalid.contains("hidden-invalid-value")
        );
        db.execute(
            &format!("UPDATE nodes SET {column}=?1 WHERE id=?2"),
            rusqlite::params![old, &other],
        )
        .unwrap();
    }
    db.execute("ALTER TABLE nodes RENAME TO missing_choices", [])
        .unwrap();
    let page = chat.page();
    assert!(page.contains("节点列表暂时不可用") && !page.contains("no such table"));
}

#[test]
fn receipt_sources_do_not_parse_an_unrelated_nodes_arguments() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "chosen-source", 28752);
    let (b, right) = replica(&server, &repo, "chosen-peer", 28753);
    let other = create_node(&server.db_path, "unrelated-source", 28754);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute("UPDATE nodes SET args=x'FF' WHERE id=?1", [&other])
        .unwrap();
    let chat = Chat::new(&server, &a);
    let submit =
        |ticket: String| chat.submit(&format!("lookup=0x{:064x}&lookup_ticket={ticket}", 111));
    assert!(submit(chat.receipt_ticket()).contains("单节点报告"));
    assert!(submit(ticket(&chat)).contains("双节点核验通过"));
    let old = chat.receipt_ticket();
    let before = left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    db.execute("UPDATE nodes SET args=x'FF' WHERE id=?1", [&a])
        .unwrap();
    let page = chat.page();
    assert!(
        !page.contains("双节点核验通过")
            && !page.contains("单节点报告")
            && !page.contains("name=\"lookup\"")
    );
    assert!(submit(old).contains("目标节点配置不可用"));
    assert_eq!(
        left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads,
        before
    );
}

#[test]
fn direct_receipts_are_bound_to_one_form_and_one_process() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, data) = replica(&server, &repo, "receipt-scope", 28740);
    let chat = Chat::new(&server, &id);
    let submit =
        |ticket: &str| chat.submit(&format!("lookup=0x{:064x}&lookup_ticket={ticket}", 111));
    let first = chat.receipt_ticket();
    let second = chat.receipt_ticket();
    assert!(!first.is_empty() && first != second);
    assert!(!submit(&first).contains("执行成功"));
    chat.receipt_ticket();
    assert!(!submit("").contains("执行成功"));
    let stale = chat.receipt_ticket();
    repo.update_node_status(&id, NodeStatus::Running, Some(100))
        .unwrap();
    assert!(!chat.page().contains("name=\"lookup\""));
    assert!(!submit(&stale).contains("执行成功"));
    assert_eq!(data.lock().unwrap().rpc_reads, 0);
    let ticket = chat.receipt_ticket();
    let success = submit(&ticket);
    assert!(success.contains("单节点报告") && !success.contains(&ticket));
    assert_eq!(data.lock().unwrap().rpc_reads, 5);
    repo.update_node_status(&id, NodeStatus::Running, Some(101))
        .unwrap();
    assert!(!chat.page().contains("单节点报告"));
    let stale = chat.receipt_ticket();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute("UPDATE nodes SET network='testnet' WHERE id=?1", [&id])
        .unwrap();
    assert!(!submit(&stale).contains("单节点报告"));
    assert_eq!(data.lock().unwrap().rpc_reads, 5);
    submit(&chat.receipt_ticket());
    assert_eq!(
        data.lock().unwrap().rpc_reads,
        6,
        "bad magic must stop before the tip"
    );
}

#[test]
fn receipt_tickets_expire_on_same_pid_lifecycle_events_before_any_disclosure() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "primary", 28774);
    let (b, right) = replica(&server, &repo, "witness", 28775);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let calls = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    let event = |id: &str, kind: &str| {
        db.execute(
            "INSERT INTO runtime_events (occurred_at_unix,node_id,kind,severity,message)
                    VALUES (0,?1,?2,'info','fixture')",
            [id, kind],
        )
        .unwrap();
    };
    for (routed, changed) in [(false, &a), (true, &a), (true, &b)] {
        let chat = Chat::patient(&server, &a);
        let open = || {
            if routed {
                ticket(&chat)
            } else {
                chat.receipt_ticket()
            }
        };
        let submit =
            |ticket: &str| chat.submit(&format!("lookup=0x{:064x}&lookup_ticket={ticket}", 111));
        let before = calls();
        for (kind, refresh) in [
            ("node-started", false),
            ("node-restarted", true),
            ("node-stopped", false),
            ("node-exited", true),
        ] {
            let stale = open();
            event(changed, kind);
            if refresh {
                assert!(!chat.page().contains("name=\"lookup\""));
            }
            submit(&stale);
            assert_eq!(calls(), before, "{routed} {kind}");
        }
        let current = open();
        event(&a, "rpc-health-changed");
        if !routed {
            event(&b, "node-restarted");
        }
        assert!(chat.page().contains("name=\"lookup\""));
        let marker = if routed {
            "双节点核验通过"
        } else {
            "单节点报告"
        };
        assert!(submit(&current).contains(marker));
        assert_eq!(calls() - before, if routed { 32 } else { 5 });
        event(changed, "node-restarted");
        assert!(!chat.page().contains(marker));
    }
}

#[test]
fn private_receipts_follow_registration_and_magic_even_when_the_process_is_unchanged() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "private-receipt", 28776);
    let (b, right) = replica(&server, &repo, "private-witness", 28777);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let calls = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    for (routed, member) in [(false, &a), (true, &a), (true, &b)] {
        let chat = Chat::patient(&server, &a);
        let open = || {
            if routed {
                ticket(&chat)
            } else {
                chat.receipt_ticket()
            }
        };
        let submit =
            |ticket: &str| chat.submit(&format!("lookup=0x{:064x}&lookup_ticket={ticket}", 111));
        let before = calls();
        for magic in [Some(111), Some(112), None] {
            let old = open();
            if let Some(magic) = magic {
                db.execute("INSERT OR REPLACE INTO lab_members(node_id,magic,position,profile) VALUES(?1,?2,0,'{}')",
                    rusqlite::params![member,magic]).unwrap();
            } else {
                db.execute("DELETE FROM lab_members WHERE node_id=?1", [member])
                    .unwrap();
            }
            if magic == Some(112) {
                assert!(!chat.page().contains("name=\"lookup\""));
            }
            submit(&old);
            assert_eq!(calls(), before, "{routed} {magic:?}");
        }
        let fresh = open();
        if !routed {
            db.execute(
                "INSERT INTO lab_members(node_id,magic,position,profile) VALUES (?1,111,1,'{}')",
                [&b],
            )
            .unwrap();
        }
        let marker = if routed {
            "双节点核验通过"
        } else {
            "单节点报告"
        };
        assert!(submit(&fresh).contains(marker));
        assert_eq!(calls() - before, if routed { 32 } else { 5 });
        db.execute(
            "INSERT INTO lab_members(node_id,magic,position,profile) VALUES (?1,111,0,'{}')",
            [member],
        )
        .unwrap();
        assert!(!chat.page().contains(marker));
        db.execute("DELETE FROM lab_members", []).unwrap();
    }
}

#[test]
fn direct_balances_stop_when_the_session_or_source_changes_and_hide_old_results() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let (started, wait) = std::sync::mpsc::channel();
    let gate = Arc::new(ReadGate {
        started,
        release: tokio::sync::Notify::new(),
    });
    for (kind, address, marker, total, port) in [
        (
            NodeType::NeoRs,
            ADDRESS.to_owned(),
            "17 NEO · 7.531 GAS",
            5,
            28760,
        ),
        (
            NodeType::NeoXGeth,
            format!("0x{:040x}", 1),
            "1.000000000000000001 GAS",
            4,
            28761,
        ),
    ] {
        let (id, data) = controlled_replica(
            &server,
            &repo,
            &format!("balance-{port}"),
            port,
            kind,
            Some(gate.clone()),
        );
        let event = |kind: &str| {
            db.execute(
                "INSERT INTO runtime_events (occurred_at_unix,node_id,kind,severity,message)
                 VALUES (0,?1,?2,'info','fixture')",
                [&id, kind],
            )
            .unwrap();
        };
        for (pause_at, change) in [
            (1, "logout"),
            (3, "pid"),
            (1, "restart"),
            (total, "restart"),
            (1, "unrelated"),
            (1, "lab"),
        ] {
            repo.update_node_status(&id, NodeStatus::Running, Some(100))
                .unwrap();
            *data.lock().unwrap() = Chain {
                tip: 10,
                pause_at,
                ..Default::default()
            };
            let http = patient_agent();
            let owner = signed_in(&http, &server.base_url);
            let session = owner.clone();
            let url = format!("{}/assistant", server.base_url);
            let form = format!(
                "node={id}&question={}",
                html::urlencoding_lite(&format!("余额 {address}"))
            );
            let pending = std::thread::spawn(move || post_form_as(&http, &owner, &url, &form));
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            match change {
                "logout" => assert_eq!(
                    post_form_as(
                        &agent(),
                        &session,
                        &format!("{}/logout", server.base_url),
                        ""
                    )
                    .status(),
                    303
                ),
                "pid" => repo
                    .update_node_status(&id, NodeStatus::Running, Some(200))
                    .unwrap(),
                "restart" => event("node-restarted"),
                "lab" => {
                    let magic = if kind == NodeType::NeoRs {
                        111
                    } else {
                        0x12345
                    };
                    db.execute(
                        "INSERT INTO lab_members(node_id,magic,position,profile) VALUES (?1,?2,0,'{}')",
                        rusqlite::params![id, magic],
                    )
                    .unwrap();
                }
                _ => event("note"),
            }
            gate.release.notify_one();
            let _reply = pending.join().unwrap();
            let valid = change == "unrelated";
            assert_eq!(
                data.lock().unwrap().rpc_reads,
                if valid { total } else { pause_at },
                "{kind} {change}"
            );
            if change == "logout" {
                continue;
            }
            repo.update_node_status(&id, NodeStatus::Running, Some(100))
                .unwrap();
            let visible = || {
                get_page(
                    &agent(),
                    &session,
                    &format!("{}/assistant?node={id}", server.base_url),
                )
                .into_string()
                .unwrap()
                .contains(marker)
            };
            assert_eq!(visible(), valid, "{kind} {change}");
            if valid {
                event("node-restarted");
                assert!(!visible());
            }
        }
    }
}

#[test]
fn direct_receipts_stop_after_logout_or_a_replaced_process() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (started, wait) = std::sync::mpsc::channel();
    let gate = Arc::new(ReadGate {
        started,
        release: tokio::sync::Notify::new(),
    });
    let (id, data) = controlled_replica(
        &server,
        &repo,
        "paused-receipt",
        28741,
        NodeType::NeoRs,
        Some(gate.clone()),
    );
    for (pause_at, change) in [
        (1, "logout"),
        (4, "logout"),
        (1, "pid"),
        (4, "pid"),
        (5, "pid"),
        (1, "restart"),
        (4, "restart"),
        (5, "restart"),
        (1, "lab"),
    ] {
        let logout = change == "logout";
        repo.update_node_status(&id, NodeStatus::Running, Some(100))
            .unwrap();
        *data.lock().unwrap() = Chain {
            tip: 10,
            pause_at,
            ..Default::default()
        };
        let (session, response) = start_receipt(&server, &id, "交易回执");
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        if logout {
            assert_eq!(
                post_form_as(
                    &agent(),
                    &session,
                    &format!("{}/logout", server.base_url),
                    ""
                )
                .status(),
                303
            );
        } else if change == "lab" {
            rusqlite::Connection::open(&server.db_path).unwrap().execute("INSERT INTO lab_members(node_id,magic,position,profile) VALUES (?1,111,0,'{}')",[&id]).unwrap();
        } else if change == "restart" {
            rusqlite::Connection::open(&server.db_path)
                .unwrap()
                .execute(
                    "INSERT INTO runtime_events (occurred_at_unix,node_id,kind,severity,message)
                 VALUES (0,?1,'node-restarted','info','same PID')",
                    [&id],
                )
                .unwrap();
        } else {
            repo.update_node_status(&id, NodeStatus::Running, Some(200))
                .unwrap();
        }
        gate.release.notify_one();
        let reply = response.join().unwrap();
        assert!(!reply.into_string().unwrap().contains("执行成功"));
        let reads = data.lock().unwrap().rpc_reads;
        assert_eq!(reads, pause_at, "{change}");
        if !logout {
            repo.update_node_status(&id, NodeStatus::Running, Some(100))
                .unwrap();
            let page = get_page(
                &agent(),
                &session,
                &format!("{}/assistant?node={id}", server.base_url),
            )
            .into_string()
            .unwrap();
            assert!(!page.contains("单节点报告"));
        }
    }
}

#[test]
fn n3_receipts_and_comparisons_reject_matching_but_contradictory_logs() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "log-primary", 28758);
    let (b, right) = replica(&server, &repo, "log-witness", 28759);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let http = patient_agent();
    let cookie = signed_in(&http, &server.base_url);
    let compare = format!(
        "{}/compare?left={a}&right={b}&height=3&trace=true",
        server.base_url
    );
    type Change = fn(&mut Value);
    let cases: &[(&str, Change)] = &[
        ("same", |v| {
            v["blockhash"] = json!(format!("0x{:064x}", 3));
            v["txId"] = v["txid"].clone();
        }),
        ("other block", |v| {
            v["blockhash"] = json!(format!("0x{:064x}", 4))
        }),
        ("conflicting aliases", |v| {
            v["blockhash"] = json!(format!("0x{:064x}", 3));
            v["blockHash"] = json!(format!("0x{:064x}", 4));
        }),
        ("other transaction", |v| {
            v["txId"] = json!(format!("0x{:064x}", 112))
        }),
        ("stack", |v| {
            v["executions"][0]["stack"] = json!("hidden-invalid")
        }),
        ("notifications", |v| {
            v["executions"][0]["notifications"] = json!(false)
        }),
        ("gas", |v| v["executions"][0]["gasconsumed"] = json!(-1)),
        ("gas sign", |v| {
            v["executions"][0]["gasconsumed"] = json!("+1")
        }),
        ("minimal", |v| {
            v["executions"][0] = json!({"trigger":"Application","vmstate":"HALT"})
        }),
    ];
    let mut inconsistent = Vec::new();
    for &(name, edit) in cases {
        left.lock().unwrap().edit_log = Some(edit);
        right.lock().unwrap().edit_log = Some(edit);
        for routed in [false, true] {
            let chat = Chat::patient(&server, &a);
            let token = if routed {
                ticket(&chat)
            } else {
                chat.receipt_ticket()
            };
            let page = chat.submit(&format!("lookup=0x{:064x}&lookup_ticket={token}", 111));
            assert!(!page.contains("hidden-invalid"));
            if page.contains("执行成功") != (name == "same" || (!routed && name == "minimal")) {
                inconsistent.push((name, if routed { "route" } else { "direct" }));
            }
        }
        let page = get_page(&http, &cookie, &compare).into_string().unwrap();
        assert!(!page.contains("hidden-invalid"));
        if page.contains("应用日志的交易编号或执行字段无效") != (name != "same") {
            inconsistent.push((name, "compare"));
        }
    }
    assert!(inconsistent.is_empty(), "{inconsistent:?}");
}

#[test]
fn only_application_log_ids_accept_historical_n3_spellings() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "log-source", 28755);
    let (b, _) = replica(&server, &repo, "log-witness", 28756);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let cases: &[(LogTxid, bool)] = &[
        (|id| Some(json!(id.to_ascii_uppercase())), true),
        (|id| Some(json!(&id[2..])), true),
        (|id| Some(json!(id[2..].to_ascii_uppercase())), true),
        (|_| None, false),
        (|_| Some(Value::Null), false),
        (|_| Some(json!(111)), false),
        (|_| Some(json!(format!("0x{:064x}", 112))), false),
        (|id| Some(json!(format!(" {id}"))), false),
        (|id| Some(json!(&id[..65])), false),
        (|id| Some(json!(format!("0y{}", &id[2..]))), false),
    ];
    for (index, &(format_id, valid)) in cases.iter().enumerate() {
        left.lock().unwrap().log_txid = Some(format_id);
        for protected in [false, true] {
            let chat = Chat::new(&server, &a);
            let token = if protected {
                ticket(&chat)
            } else {
                chat.receipt_ticket()
            };
            let page = chat.submit(&format!("lookup=0x{:064x}&lookup_ticket={token}", 111));
            assert_eq!(
                page.contains("执行成功"),
                valid,
                "case {index}, protected {protected}"
            );
        }
    }
    for input in [format!("{:064x}", 111), format!("0X{:064x}", 111)] {
        let before = left.lock().unwrap().rpc_reads;
        for protected in [false, true] {
            let chat = Chat::new(&server, &a);
            let token = if protected {
                ticket(&chat)
            } else {
                chat.receipt_ticket()
            };
            let page = chat.submit(&format!("lookup={input}&lookup_ticket={token}"));
            assert!(!page.contains("执行成功"));
        }
        assert_eq!(left.lock().unwrap().rpc_reads, before);
    }
}

#[test]
fn interactive_n3_receipts_never_retry_an_http_gate() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, data) = replica(&server, &repo, "limited-receipt", 28742);
    for (method, expected) in [
        ("getversion", 1),
        ("getblockcount", 2),
        ("getblockhash", 3),
        ("getrawtransaction", 4),
        ("getapplicationlog", 5),
    ] {
        let chat = Chat::new(&server, &id);
        let ticket = chat.receipt_ticket();
        *data.lock().unwrap() = Chain {
            tip: 10,
            http_limited: Some(method),
            ..Default::default()
        };
        let page = chat.submit(&format!("lookup=0x{:064x}&lookup_ticket={ticket}", 111));
        assert!(!page.contains("执行成功"));
        assert!(
            page.contains("限流") || page.contains("rate limit"),
            "{method}"
        );
        assert_eq!(data.lock().unwrap().rpc_reads, expected, "{method}");
    }
}

#[test]
fn protected_public_routes_reject_local_conflicts_before_any_network_read() {
    use neo_nexus::config::{neox_chain_id, neox_genesis_hash};
    for (client, main, test, method) in [
        (
            NodeType::NeoRs,
            (
                860_833_102_u64,
                "0x1f4d1defa46faa5e7b9b8d3f79a06bec777d7c26c4aa5f6f5899a291daa87c15",
            ),
            (
                894_710_606,
                "0x9d3276785e7306daf59a3f3b9e31912c095598bbfb8a4476b821b0e59be4c57a",
            ),
            "getblockcount",
        ),
        (
            NodeType::NeoXGeth,
            (
                neox_chain_id(Network::Mainnet, None),
                neox_genesis_hash(Network::Mainnet).unwrap(),
            ),
            (
                neox_chain_id(Network::Testnet, None),
                neox_genesis_hash(Network::Testnet).unwrap(),
            ),
            "eth_blockNumber",
        ),
    ] {
        let server = spawn_server();
        let repo = Repository::open(&server.db_path).unwrap();
        let (a, left) = typed_replica(&server, &repo, "pinned-primary", 28760, client);
        let (b, right) = typed_replica(&server, &repo, "pinned-peer", 28761, client);
        let db = rusqlite::Connection::open(&server.db_path).unwrap();
        let configure = |network: Network, chain| {
            db.execute("UPDATE nodes SET network=?1", [network.to_string()])
                .unwrap();
            for data in [&left, &right] {
                data.lock().unwrap().public_chain = Some(chain);
            }
        };
        let reads = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
        let hash = format!("0x{:064x}", 111);
        configure(Network::Testnet, test);
        cli(
            &repo,
            "--create-guarded-route-json",
            &["group", &a, &b],
            true,
        );
        let chat = Chat::new(&server, &a);
        let old = ticket(&chat);
        let before = reads();
        configure(Network::Mainnet, main);
        let submit = |ticket: &str| chat.submit(&format!("lookup={hash}&lookup_ticket={ticket}"));
        assert!(!submit(&old).contains("双节点核验通过"));
        let check = || {
            cli(&repo, "--route-receipt-json", &["group", &hash], false);
            cli(&repo, "--route-query-json", &["group", method], false);
            assert_eq!(reads(), before, "{client}");
            let page = chat.ask("路由回执 group");
            assert!(
                !page.contains("name=\"lookup\"") && page.contains("路由检查点与节点网络不一致")
            );
        };
        check();
        configure(Network::Mainnet, test);
        check();
        configure(Network::Testnet, test);
        for (id, genesis) in [(main.0, test.1), (test.0, main.1), test] {
            db.execute("UPDATE read_routes SET checkpoint=json_set(checkpoint,'$.network_id',?1,'$.genesis',?2) WHERE name='group'", rusqlite::params![id,genesis]).unwrap();
            if (id, genesis) != test {
                check();
            }
        }
        assert!(submit(&ticket(&chat)).contains("双节点核验通过"));
        assert!(reads() > before);
    }
}

#[test]
fn named_web_reads_mask_locations_and_reject_unverifiable_methods_locally() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "local-reader", 28765);
    let (b, right) = replica(&server, &repo, "other-reader", 28766);
    cli(&repo, "--switch-read-route-json", &["plain", &b, &a], true);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    left.lock().unwrap().location_fields = true;
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&a))
        .unwrap();
    let http = patient_agent();
    let chat = Chat::patient(&server, &a);
    let tool = |route: &str, method: &str| {
        let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"query_read_route","arguments":{"route":route,"method":method,"params":[]}
        }});
        let (status, raw) = mcp_call(&http, &server.base_url, &a, TOKEN, &request.to_string());
        assert_eq!(status, 200);
        assert!(!raw.contains("fixture-location"));
        serde_json::from_str::<Value>(&raw).unwrap()["result"].clone()
    };
    for (method, key, count) in [("getversion", "version", 127), ("getpeers", "count", 2)] {
        let local = cli(&repo, "--route-query-json", &["plain", method], true);
        assert!(local["result"].to_string().contains("fixture-location"));
        let web = tool("plain", method);
        assert_eq!(web["structuredContent"]["result"][key], count);
        let page = chat.ask(&format!("路由查询 plain {method}"));
        assert!(page.contains(&format!("{key}&quot;: {count}")));
        assert!(!page.contains("fixture-location"));
    }
    let reads = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    let before = reads();
    for method in ["getversion", "getpeers", "unlisted_method"] {
        let web = tool("group", method);
        assert!(web["structuredContent"].is_null());
        let page = chat.ask(&format!("路由查询 group {method}"));
        assert!(!page.contains("paired_checkpoint"));
    }
    assert_eq!(reads(), before);
    assert_eq!(
        tool("group", "getblockcount")["structuredContent"]["result"],
        11
    );
    assert!(reads() > before);
}

#[test]
fn assistant_named_reads_bind_the_primary_and_only_used_witnesses_to_history() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "primary-reader", 28762);
    let (b, right) = replica(&server, &repo, "reading-witness", 28763);
    let z = create_node(&server.db_path, "other-network", 28764);
    cli(&repo, "--switch-read-route-json", &["plain", &b, &a], true);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    for chain in [&left, &right] {
        chain.lock().unwrap().valid_governance = true;
    }
    let http = patient_agent();
    let session = signed_in(&http, &server.base_url);
    let url = format!("{}/assistant", server.base_url);
    let page = |id: &str| {
        get_page(&http, &session, &format!("{url}?node={id}"))
            .into_string()
            .unwrap()
    };
    let ask = |id: &str, text: &str| {
        let form = format!("node={id}&question={}", html::urlencoding_lite(text));
        assert_eq!(post_form_as(&http, &session, &url, &form).status(), 303);
    };
    let reads = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    let before = reads();
    let balance = format!("路由余额 group {ADDRESS}");
    let questions = [
        (balance.as_str(), "17 NEO · 7.531 GAS"),
        ("路由治理 group", "29 票"),
        ("路由查询 group getblockcount", "paired_checkpoint"),
        ("路由查询 plain getblockcount", "single_checkpoint"),
    ];
    for other in [&b, &z] {
        for (text, _) in questions {
            ask(other, text);
            assert!(page(other).contains("请选择路由主节点或工作区"));
        }
    }
    assert_eq!(reads(), before);
    for (text, marker) in questions {
        ask("", text);
        assert!(page(&a).contains(marker), "{text}");
        assert!(!page(&b).contains(marker));
        assert!(!page(&z).contains(marker));
    }
    let restart = |id: &str| {
        rusqlite::Connection::open(&server.db_path)
            .unwrap()
            .execute(
                "INSERT INTO runtime_events (occurred_at_unix,node_id,kind,severity,message)
             VALUES (0,?1,'node-restarted','info','same PID')",
                [id],
            )
            .unwrap();
    };
    restart(&b);
    let after = page(&a);
    for &(_, marker) in &questions[..3] {
        assert!(!after.contains(marker));
    }
    assert!(after.contains("single_checkpoint"));
    restart(&a);
    assert!(!page("").contains("single_checkpoint"));
    ask(&a, &balance);
    assert!(page(&a).contains(questions[0].1));
}

#[test]
fn protected_receipt_drafts_follow_the_real_primary_across_selections() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "primary-source", 28757);
    let (b, right) = replica(&server, &repo, "separate-witness", 28758);
    let z = create_node(&server.db_path, "different-network", 28759);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let endpoint = format!("{}/assistant", server.base_url);
    let page = |id: &str| {
        get_page(&http, &session, &format!("{endpoint}?node={id}"))
            .into_string()
            .unwrap()
    };
    let ask = |id: &str| {
        let form = format!(
            "node={id}&question={}",
            html::urlencoding_lite("路由回执 group")
        );
        assert_eq!(
            post_form_as(&http, &session, &endpoint, &form).status(),
            303
        );
    };
    let reads = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    let before = reads();
    ask("");
    for id in [&b, &z] {
        let hidden = page(id);
        assert!(!hidden.contains("name=\"lookup\"") && !hidden.contains("双节点回执核验"));
    }
    for id in ["", &a] {
        let visible = page(id);
        assert!(visible.contains("name=\"lookup\""));
        let answer = visible
            .split_once(r#"<pre class="assistant-answer">"#)
            .unwrap()
            .1
            .split_once("</pre>")
            .unwrap()
            .0;
        assert!(
            answer.contains("primary-source")
                && answer.contains("separate-witness")
                && answer.contains(&Network::Private.to_string())
                && answer.contains("111")
        );
    }
    let draft = page("");
    let ticket = draft
        .split_once("name=\"lookup_ticket\" value=\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    assert_eq!(reads(), before);
    let form = format!("node={a}&lookup=0x{:064x}&lookup_ticket={ticket}", 111);
    assert_eq!(
        post_form_as(&http, &session, &endpoint, &form).status(),
        303
    );
    assert!(page(&a).contains("双节点核验通过"));
    assert!(!page(&z).contains("双节点核验通过"));
    assert_eq!(reads(), before + 32);
    for id in [&b, &z] {
        ask(id);
        let rejected = page(id);
        assert!(
            rejected.contains("请选择路由主节点或工作区") && !rejected.contains("name=\"lookup\"")
        );
        assert!(!page("").contains("name=\"lookup\""));
    }
    ask(&a);
    assert!(page(&a).contains("name=\"lookup\""));
    assert!(!page(&z).contains("name=\"lookup\""));
    // Reject an unrelated selection before even decoding a damaged witness.
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute("UPDATE nodes SET args=x'FF' WHERE id=?1", [&b])
        .unwrap();
    let rejected = Chat::new(&server, &z).ask("路由回执 group");
    assert!(rejected.contains("请选择路由主节点或工作区"));
    let broken = Chat::new(&server, &a).ask("路由回执 group");
    assert!(!broken.contains("name=\"lookup\"") && broken.contains("保护成员配置不可用"));
    assert!(!broken.contains("failed to load node"));
    cli(
        &repo,
        "--route-receipt-json",
        &["group", &format!("0x{:064x}", 111)],
        false,
    );
    assert_eq!(reads(), before + 32);
}

#[test]
fn protected_receipt_drafts_require_an_independent_witness() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "primary", 28762);
    let (b, right) = replica(&server, &repo, "witness", 28763);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let reads = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    let before = reads();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute(
        "UPDATE nodes SET rpc_port=(SELECT rpc_port FROM nodes WHERE id=?1) WHERE id=?2",
        [&a, &b],
    )
    .unwrap();
    let draft = || Chat::new(&server, &a).ask("路由回执 group");
    let shared_port = draft();
    db.execute(
        "UPDATE read_routes SET checkpoint=json_set(checkpoint,'$.guard.witness_id',node_id)
         WHERE name='group'",
        [],
    )
    .unwrap();
    for page in [shared_port, draft()] {
        assert!(!page.contains("name=\"lookup\"") && page.contains("独立节点和 RPC 端口"));
    }
    assert_eq!(reads(), before);
}

#[test]
fn protected_receipt_binds_both_processes_and_obeys_the_http_gate() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "receipt-source", 28743);
    let (b, right) = replica(&server, &repo, "receipt-witness", 28744);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let reads = || left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
    let submit = |chat: &Chat, ticket: &str| {
        chat.submit(&format!("lookup=0x{:064x}&lookup_ticket={ticket}", 111))
    };
    for id in [&a, &b] {
        let chat = Chat::new(&server, &a);
        let old = ticket(&chat);
        let before = reads();
        repo.update_node_status(id, NodeStatus::Running, Some(201))
            .unwrap();
        assert!(!submit(&chat, &old).contains("双节点核验通过"));
        assert_eq!(reads(), before);
        assert!(submit(&chat, &ticket(&chat)).contains("双节点核验通过"));
        assert_eq!(reads(), before + 32);
        let old = ticket(&chat);
        repo.update_node_status(id, NodeStatus::Running, Some(202))
            .unwrap();
        let page = chat.page();
        assert!(!page.contains("双节点核验通过") && !page.contains("name=\"lookup\""));
        submit(&chat, &old);
        assert_eq!(reads(), before + 32);
    }
    for (method, expected) in [
        ("getversion", 1),
        ("getblockcount", 2),
        ("getrawtransaction", 11),
        ("getapplicationlog", 16),
    ] {
        let chat = Chat::new(&server, &a);
        left.lock().unwrap().http_limited = Some(method);
        let before = reads();
        let page = submit(&chat, &ticket(&chat));
        assert!(!page.contains("双节点核验通过"));
        assert!(
            page.contains("限流") || page.contains("rate limit"),
            "{method}"
        );
        assert_eq!(reads() - before, expected, "{method}");
    }
}

#[test]
fn interrupted_route_queries_never_publish_or_advance_the_checkpoint() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (started, wait) = std::sync::mpsc::channel();
    let gate = Arc::new(ReadGate {
        started,
        release: tokio::sync::Notify::new(),
    });
    let (a, left) = controlled_replica(
        &server,
        &repo,
        "primary-read",
        28763,
        NodeType::NeoGo,
        Some(gate.clone()),
    );
    let (b, right) = replica(&server, &repo, "witness-read", 28764);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["pair", &a, &b],
        true,
    );
    cli(&repo, "--switch-read-route-json", &["plain", &b, &a], true);
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let target = neo_nexus::agents::HermesAgentAssociation::enrolled(&a);
    let tip = || {
        db.query_row(
            "SELECT json_extract(checkpoint,'$.height') FROM read_routes WHERE name='pair'",
            [],
            |row| row.get::<_, u64>(0),
        )
        .unwrap()
    };
    let incidents = || {
        db.query_row("SELECT COUNT(*) FROM route_incidents", [], |row| {
            row.get::<_, usize>(0)
        })
        .unwrap()
    };
    let root_query = json!({"route":"pair","method":"getstateroot","params":[3]});
    let receipt = json!({"route":"pair","view":"receipt","subject":format!("0x{:064x}",111)});
    for (tool, args, change) in [
        ("query_read_route", root_query.clone(), "logout"),
        ("query_read_route", root_query.clone(), "disabled"),
        ("verify_route_view", receipt.clone(), "witness"),
        ("verify_route_view", receipt.clone(), "restart"),
        ("verify_route_view", receipt.clone(), "disabled"),
        ("verify_route_view", receipt.clone(), "logout"),
        (
            "query_read_route",
            json!({"route":"plain","method":"getstateroot","params":[3]}),
            "logout",
        ),
        ("assistant", root_query.clone(), "logout"),
    ] {
        repo.save_hermes_agent(&target).unwrap();
        repo.update_node_status(&b, NodeStatus::Running, Some(100))
            .unwrap();
        // 10 -> 11 verifies the old pin after the two five-call tip reads.
        // The first business query is number eight on the primary.
        let single = args["route"] == "plain";
        *left.lock().unwrap() = Chain {
            tip: 11,
            pause_at: if single { 1 } else { 8 },
            ..Default::default()
        };
        *right.lock().unwrap() = Chain {
            tip: 11,
            bad_root: (change == "disabled").then_some(3),
            ..Default::default()
        };
        let session = signed_in(&agent(), &server.base_url);
        let (cookie, base, node) = (session.clone(), server.base_url.clone(), a.clone());
        let task = std::thread::spawn(move || {
            let client = patient_agent();
            if tool == "assistant" {
                let form = format!(
                    "node={node}&question={}",
                    html::urlencoding_lite("路由查询 pair getstateroot [3]")
                );
                return post_form_as(&client, &cookie, &format!("{base}/assistant"), &form);
            }
            let path = format!("{base}/api/nodes/{node}/mcp");
            let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":tool,"arguments":args}});
            into_response(
                client
                    .post(&path)
                    .set("cookie", &cookie)
                    .set("origin", &request_origin(&path))
                    .set("content-type", "application/json")
                    .send_string(&request.to_string()),
            )
        });
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        match change {
            "logout" => assert_eq!(
                post_form_as(
                    &agent(),
                    &session,
                    &format!("{}/logout", server.base_url),
                    ""
                )
                .status(),
                303
            ),
            "disabled" => {
                let mut guest = target.clone();
                guest.enabled = false;
                repo.save_hermes_agent(&guest).unwrap();
            }
            "restart" => {
                db.execute("INSERT INTO runtime_events (occurred_at_unix,node_id,node_name,kind,severity,message) VALUES (0,?1,'witness','node-started','info','same pid')",[&b]).unwrap();
            }
            _ => repo
                .update_node_status(&b, NodeStatus::Running, Some(101))
                .unwrap(),
        }
        gate.release.notify_one();
        let response = task.join().unwrap();
        let code = response.status();
        let body = response.into_string().unwrap();
        assert!(!body.contains("structuredContent") && !body.contains("roothash"));
        if tool != "assistant" {
            assert_eq!(
                code,
                match change {
                    "logout" => 401,
                    "disabled" => 403,
                    _ => 200,
                }
            );
        }
        let reads = left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
        assert_eq!(reads, if single { 1 } else { 15 }, "{tool} / {change}");
        assert_eq!((tip(), incidents()), (10, 0));
    }
    // A corrupt bystander cannot block either valid member. A real difference
    // still opens an incident and only the matching retry advances the pin.
    let other = create_node(&server.db_path, "irrelevant-entry", 26958);
    db.execute(
        "UPDATE nodes SET node_type='fixture-invalid' WHERE id=?1",
        [&other],
    )
    .unwrap();
    let ask = |name: &str, arguments: &Value| {
        let body = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        let (code, text) = mcp_call(
            &patient_agent(),
            &server.base_url,
            &a,
            TOKEN,
            &body.to_string(),
        );
        assert_eq!(code, 200);
        serde_json::from_str::<Value>(&text).unwrap()
    };
    right.lock().unwrap().bad_root = Some(3);
    assert!(ask("query_read_route", &root_query)["error"].is_object());
    assert_eq!((tip(), incidents()), (10, 1));
    right.lock().unwrap().bad_root = None;
    assert!(ask("query_read_route", &root_query)["result"]["structuredContent"].is_object());
    assert_eq!((tip(), incidents()), (11, 0));
    assert!(ask("verify_route_view", &receipt)["result"]["structuredContent"].is_object());
}

#[test]
fn protected_receipt_stops_on_logout_or_before_disclosing_to_a_changed_witness() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (started, wait) = std::sync::mpsc::channel();
    let gate = Arc::new(ReadGate {
        started,
        release: tokio::sync::Notify::new(),
    });
    let (a, left) = controlled_replica(
        &server,
        &repo,
        "paused-source",
        28745,
        NodeType::NeoGo,
        Some(gate.clone()),
    );
    let (b, right) = replica(&server, &repo, "paused-witness", 28746);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    for change in ["logout", "pid", "lab"] {
        for (pause_at, expected) in [(1, 1), (6, 11), (11, 16)] {
            db.execute("DELETE FROM lab_members", []).unwrap();
            repo.update_node_status(&b, NodeStatus::Running, Some(100))
                .unwrap();
            *left.lock().unwrap() = Chain {
                tip: 10,
                pause_at,
                ..Default::default()
            };
            right.lock().unwrap().rpc_reads = 0;
            let (session, response) = start_receipt(&server, &a, "路由回执 group");
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
            if change == "logout" {
                assert_eq!(
                    post_form_as(
                        &agent(),
                        &session,
                        &format!("{}/logout", server.base_url),
                        ""
                    )
                    .status(),
                    303
                );
            } else if change == "lab" {
                db.execute("INSERT INTO lab_members(node_id,magic,position,profile) VALUES (?1,111,0,'{}')",[&b]).unwrap();
            } else {
                repo.update_node_status(&b, NodeStatus::Running, Some(101))
                    .unwrap();
            }
            gate.release.notify_one();
            response.join().unwrap();
            let reads = left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
            assert_eq!(reads, expected);
        }
    }
}

#[test]
fn guarded_n3_receipts_stop_at_the_first_contradiction_and_recheck_success() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "first", 28733);
    let (b, right) = replica(&server, &repo, "peer", 28734);
    cli(
        &repo,
        "--create-guarded-route-json",
        &["group", &a, &b],
        true,
    );
    let id = format!("0x{:064x}", 111);
    let read = |fixture: Chain, ok| {
        *left.lock().unwrap() = Chain { tip: 10, ..fixture };
        right.lock().unwrap().rpc_reads = 0;
        let result = cli(&repo, "--route-receipt-json", &["group", &id], ok);
        let reads = left.lock().unwrap().rpc_reads + right.lock().unwrap().rpc_reads;
        (result, reads)
    };
    // Ten reads pin the two nodes. An impossible confirmation count
    // needs just the transaction; a plausible one also needs its height.
    for (count, expected) in [(0, 11), (12, 11), (u64::MAX, 11), (7, 12)] {
        let (_, reads) = read(
            Chain {
                confirmations: Some(count),
                ..Default::default()
            },
            false,
        );
        assert_eq!(reads, expected, "confirmations {count}");
    }
    let (_, reads) = read(
        Chain {
            alternate_block: Some(3),
            ..Default::default()
        },
        false,
    );
    assert_eq!(reads, 13);
    for code in [-101, -109] {
        let (_, reads) = read(
            Chain {
                absent_block: Some(3),
                missing_hash_code: Some(code),
                ..Default::default()
            },
            false,
        );
        assert_eq!(reads, 13, "missing block error {code}");
    }
    let (result, reads) = read(Chain::default(), true);
    assert_eq!(result["result"]["status"], "success");
    assert_eq!(reads, 10 + 2 * 6 + 10, "pin, both receipts, recheck");
}

#[test]
fn guarded_receipts_bind_form_transaction_block_and_execution() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, _) = replica(&server, &repo, "first", 28711);
    let (b, right) = replica(&server, &repo, "peer", 28712);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    run("--create-guarded-route-json", &["group", &a, &b], true);
    let id = format!("0x{:064x}", 111);
    let chat = Chat::new(&server, &a);
    let submit = |ticket: &str| chat.submit(&format!("lookup={id}&lookup_ticket={ticket}"));
    for (tx, status) in [(0, "not_found"), (113, "unconfirmed")] {
        let r = run(
            "--route-receipt-json",
            &["group", &format!("0x{tx:064x}")],
            true,
        );
        assert_eq!(r["result"]["status"], status);
        assert!(!r["summary"].as_str().unwrap().contains("执行成功"));
    }
    right.lock().unwrap().invalid_log = true;
    run("--route-receipt-json", &["group", &id], false);
    let single = Chat::new(&server, &b);
    let single_ticket = single.receipt_ticket();
    let conflict = single.submit(&format!("lookup={id}&lookup_ticket={single_ticket}"));
    assert!(conflict.contains("交易状态与执行日志矛盾") && !conflict.contains("执行成功"));
    right.lock().unwrap().invalid_log = false;
    let old = ticket(&chat);
    let page = submit(&old);
    assert!(
        page.contains("已确认 8 次")
            && page.contains("执行成功")
            && !page.contains("hidden-original")
    );
    assert!(submit(&old).contains("请先选择节点"));
    let stale = ticket(&chat);
    run("--handoff-read-route-json", &["group", &a, &b], true);
    assert!(submit(&stale).contains("路由成员或网络已变化"));
    run(
        "--route-receipt-json",
        &["group", &format!("0x{:064x}", 112)],
        false,
    );
    right.lock().unwrap().wrong_event = true;
    run("--route-receipt-json", &["group", &id], false);
    let incident = run("--route-incidents-json", &["group"], true);
    assert_eq!(incident[0]["field"], "$.logs[0].state");
    assert!(repo
        .list_recent_events(50)
        .unwrap()
        .iter()
        .all(|row| !row.message.contains("hidden-") && !row.message.contains(&id)));
    right.lock().unwrap().wrong_event = false;
    let receipt = run("--route-receipt-json", &["group", &id], true);
    assert_eq!(receipt["result"]["eventCount"], 1);
    assert_eq!(receipt["result"]["blockNumber"], 3);
    assert_eq!(receipt["result"]["status"], "success");
    assert!(!receipt.to_string().contains("hidden-"));
}

#[test]
fn guarded_neox_views_check_inclusion_and_render_exact_wei() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = typed_replica(&server, &repo, "geth", 28721, NodeType::NeoXGeth);
    let (b, right) = typed_replica(&server, &repo, "reth", 28722, NodeType::NeoXReth);
    let run = |flag: &str, args: &[&str], ok| cli(&repo, flag, args, ok);
    run("--create-guarded-route-json", &["group", &a, &b], true);
    let address = format!("0x{:040x}", 1);
    run("--route-governance-json", &["group"], false);
    run("--route-balance-json", &["group"], false);
    right.lock().unwrap().tip = 12;
    let data = run("--route-balance-json", &["group", &address], true);
    assert_eq!(data["result"]["wei"], "10");
    assert_eq!(data["result"]["gas"], "0.00000000000000001");
    assert_eq!(data["checkpoint"], 10);
    right.lock().unwrap().tip = 10;
    let check = |id: u32, ok| {
        run(
            "--route-receipt-json",
            &["group", &format!("0x{id:064x}")],
            ok,
        )
    };
    assert_eq!(check(0, true)["result"]["status"], "not_found");
    for data in [&left, &right] {
        data.lock().unwrap().invalid_log = true;
    }
    check(111, false);
    let args = json!([format!("0x{:064x}", 111)]).to_string();
    run(
        "--route-query-json",
        &["group", "eth_getTransactionReceipt", &args],
        false,
    );
    for data in [&left, &right] {
        data.lock().unwrap().invalid_log = false;
    }
    check(112, false);
    let tx = check(111, true);
    assert_eq!(tx["result"]["gasUsed"], "21000");
    assert_eq!(tx["result"]["confirmations"], 8);
    right.lock().unwrap().wrong_balance = true;
    check(111, false);
    assert_eq!(
        run("--route-incidents-json", &["group"], true)[0]["field"],
        "$.status"
    );
    left.lock().unwrap().wrong_balance = true;
    let failed = check(111, true);
    assert_eq!(failed["result"]["status"], "failed");
    assert!(failed["summary"].as_str().unwrap().contains("执行失败"));
    assert_eq!(run("--route-incidents-json", &["group"], true), json!([]));
}
