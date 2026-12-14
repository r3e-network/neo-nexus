use super::*;
use neo_nexus::{
    chain_state::call_read_only_rpc,
    rpc_health::node_rpc_endpoint,
    runtime::{RuntimeInstallation, RuntimePlatform},
};
use serde_json::json;

fn register(repo: &Repository, binary_path: PathBuf) {
    let (sha256, bytes) = neo_nexus::snapshots::sha256_file(&binary_path).unwrap();
    repo.upsert_runtime_installation(&RuntimeInstallation {
        package_id: "test-go".into(),
        label: "neo-go".into(),
        version: "0.122".into(),
        node_type: NodeType::NeoGo,
        platform: RuntimePlatform::current(),
        binary_path,
        bytes,
        sha256,
        signature_verified: false,
        signer_public_key: None,
        installed_at_unix: 1,
    })
    .unwrap();
}

#[test]
fn replica_proposal_rejects_replaced_state_evidence_and_missing_roots() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoGo);
    register(&repo, stub_runtime::stub_runtime_binary());
    let chat = Chat::new(&server, &id);
    assert!(chat.ask("创建验证副本 fresh test-go").contains("尚无缓存"));
    assert!(chat
        .ask("预览验证副本 ../fresh test-go")
        .contains("副本名称"));
    let db = rusqlite::Connection::open(server._home.path().join("n3-blocks.sqlite3")).unwrap();
    db.execute_batch("CREATE TABLE n3_blocks(magic,height,hash,total_bytes,total_transactions);
        CREATE TABLE n3_checkpoints(magic,height,hash,root,source_id,client,version);
        INSERT INTO n3_blocks VALUES(894710606,0,'0x9d3276785e7306daf59a3f3b9e31912c095598bbfb8a4476b821b0e59be4c57a',100,0);
        INSERT INTO n3_blocks VALUES(894710606,1,printf('0x%064x',1),200,0);
        INSERT INTO n3_checkpoints VALUES(894710606,1,printf('0x%064x',1),printf('0x%064x',2),'source','neo-go','v1');").unwrap();
    assert!(chat
        .ask("plan verified replica fresh test-go 1")
        .contains("核对 1 个检查点"));
    let action = chat.propose("创建验证副本 fresh test-go 1");
    assert_eq!(repo.list_nodes().unwrap().len(), 1);
    db.execute("UPDATE n3_checkpoints SET root=printf('0x%064x',3)", [])
        .unwrap();
    assert!(chat.confirm(&action).contains("操作内容已变化"));
    db.execute("UPDATE n3_checkpoints SET root=NULL", [])
        .unwrap();
    assert!(chat
        .ask("create verified replica fresh test-go")
        .contains("缺少有效状态根"));
    assert_eq!(repo.list_nodes().unwrap().len(), 1);
    assert!(!repo
        .list_recent_events(30)
        .unwrap()
        .iter()
        .any(|e| matches!(
            e.kind,
            neo_nexus::events::EventKind::ReplicaVerified
                | neo_nexus::events::EventKind::ReplicaRejected
        )));
}

#[test]
fn group_actions_reject_non_members_and_changes_to_another_member() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let ordinary = node(&repo, NodeType::NeoGo);
    let mut chat = Chat::new(&server, &ordinary);
    assert!(chat.ask("区块库").contains("当前网络没有缓存"));
    assert!(chat.ask("缓存区块 20").contains("请先启动源节点"));
    assert!(chat.ask("回放区块 20").contains("当前网络没有缓存"));
    assert!(chat.ask("verify block cache").contains("当前网络没有缓存"));
    assert!(chat.ask("核验区块库 -1").contains("请输入检查点高度"));
    assert!(chat.ask("区块库巡检记录").contains("没有区块库巡检记录"));
    assert!(chat.ask("巡检区块库").contains("请先启动待巡检节点"));
    assert!(chat.ask("启用自动缓存 0").contains("1 至 65536"));
    let proposal = chat.propose("启用自动缓存 8");
    assert!(chat.ask("区块库").contains("自动缓存已关闭"));
    chat.confirm(&proposal);
    assert!(chat.ask("区块库").contains("自动缓存已关闭"));
    let proposal = chat.propose("启用自动缓存 8");
    assert!(chat.confirm(&proposal).contains("原始区块上限 8 MiB"));
    assert!(chat.ask("block cache").contains("原始区块上限 8 MiB"));
    assert!(chat
        .confirm(&chat.propose("unfollow blocks"))
        .contains("自动缓存已关闭"));
    assert!(chat.ask("私链状态").contains("尚无托管私链"));
    assert!(chat.ask("停止私链").contains("一名托管私链成员"));
    register(&repo, stub_runtime::stub_runtime_binary());
    let runtime = repo.list_runtime_installations().unwrap().remove(0);
    let created = repo
        .create_private_lab(
            &server._home.path().join("nodes"),
            neo_nexus::roles::PrivateNetworkTemplate::SingleValidator,
            &runtime,
        )
        .unwrap();
    chat.id = created[0].id.clone();
    assert!(chat.ask("共识概览").contains("全组已停止"));
    let add = chat.propose("添加私链副本 test-go");
    let response = chat.confirm(&add);
    assert!(response.contains("Started 1 of 1 lab nodes."));
    assert!(chat.ask("私链状态").contains("2 个成员"));
    let overview = chat.ask("共识余量");
    let labs = get_page(
        &chat.http,
        &chat.session,
        &format!("{}/private-network", server.base_url),
    )
    .into_string()
    .unwrap();
    assert!(labs.contains("Validator processes 0/1") && labs.contains("Below threshold"));
    assert!(overview.contains("验证人进程 0/1") && overview.contains("进程数低于门槛"));
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
        .arg("--consensus-overview-json")
        .arg(repo.db_path())
        .output()
        .unwrap();
    assert!(status.status.success());
    let data: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(data[0]["condition"], "below_threshold");
    assert_eq!(data[0]["members"].as_array().unwrap().len(), 1);
    let replica = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|n| n.id != ordinary && n.id != chat.id)
        .unwrap();
    let key = chat.propose("stop lab");
    let other = Chat::new(&server, &replica.id);
    other.confirm(&other.propose("停止"));
    assert!(chat.confirm(&key).contains("操作内容已变化"));
    assert!(repo
        .node_by_name_or_id(&ordinary)
        .unwrap()
        .status
        .is_stopped());
}

#[test]
#[ignore = "requires NEONEXUS_TEST_NEO_GO and four isolated local processes"]
fn live_four_node_identity_review_preserves_a_conflicting_reference() {
    #[cfg(windows)]
    neo_nexus::supervisor::configure_console_shutdown(PathBuf::from(env!(
        "CARGO_BIN_EXE_neo-nexus"
    )));
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    register(
        &repo,
        PathBuf::from(std::env::var_os("NEONEXUS_TEST_NEO_GO").unwrap())
            .canonicalize()
            .unwrap(),
    );
    repo.save_rpc_health_monitor_policy(neo_nexus::rpc_health::RpcHealthMonitorPolicy {
        enabled: false,
        interval_seconds: 30,
    })
    .unwrap();
    let mut chat = Chat::new(&server, "");
    chat.http = AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(180))
        .build();
    let created = chat.confirm(&chat.propose("创建私链 4 test-go"));
    assert!(created.contains("Started 4 of 4"));
    let nodes = repo.list_nodes().unwrap();
    assert_eq!(nodes.len(), 4);
    chat.id = nodes[0].id.clone();
    let common = |height: u64| {
        assert!(
            wait_until(Duration::from_secs(90), || {
                let hashes = nodes
                    .iter()
                    .map(|n| {
                        call_read_only_rpc(
                            &node_rpc_endpoint(n),
                            n.node_type.family(),
                            "getblockhash",
                            json!([height]),
                            Duration::from_secs(2),
                        )
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                    })
                    .collect::<Option<Vec<_>>>();
                hashes.is_some_and(|v| v.iter().all(|h| h == &v[0]))
            }),
            "no common block at {height}"
        );
    };
    common(1);
    let trace = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
        .arg("--trace-execution-json")
        .arg(repo.db_path())
        .args([nodes[0].id.as_str(), nodes[1].id.as_str(), "1"])
        .output()
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&trace.stdout).unwrap();
    eprintln!(
        "Local validator transaction comparison {}",
        result["execution"]
    );
    assert_eq!(result["all_transaction_outputs_agree"], true);
    assert_eq!(result["execution"]["outcome"], "page_agrees");
    let command = format!("设置巡检来源 {}", nodes[1].name);
    assert!(chat
        .confirm(&chat.propose(&command))
        .contains("仅用于身份和共识见证核验"));
    let verify = format!("设置身份见证 {}", nodes[2].name);
    assert!(chat
        .confirm(&chat.propose(&verify))
        .contains("设置身份见证"));
    let cli = |flag: &str, exit: i32| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg(flag)
            .arg(repo.db_path())
            .arg(&chat.id)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(exit),
            "{} {}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    // Some roles may not be designated on the private chain. Use the
    // persisted report to inspect the accepted block independently.
    chat.confirm(&chat.propose("巡检身份"));
    let first = cli("--identity-watch-json", 0)["report"].clone();
    assert_eq!(first["witness"]["id"], nodes[2].id);
    let height = first["height"].as_u64().unwrap();
    assert!(height > 0);
    common(height + 1);
    // Inject a bad retained reference only in this test's temporary manager
    // database. No chain store, process configuration or wallet is changed.
    let db = rusqlite::Connection::open(repo.db_path()).unwrap();
    let replace = |hash: &str| {
        assert_eq!(db.execute(
        "UPDATE identity_reports SET report=json_set(report,'$.block_hash',?1) WHERE node_id=?2",
        rusqlite::params![hash,chat.id]).unwrap(),1)
    };
    let invalid = format!("0x{:064x}", 123);
    replace(&invalid);
    let failed = cli("--check-identity-json", 1);
    assert_eq!(failed["assessment"]["sample"], "history_conflict");
    let state = cli("--identity-watch-json", 0);
    let review = &state["failure"]["review"];
    assert_eq!(review["height"], height);
    assert_eq!(review["observed_hash"], first["block_hash"]);
    assert_eq!(review["peer_hash"], first["block_hash"]);
    assert!(
        matches!(
            review["finding"].as_str(),
            Some("both_changed" | "missing_root")
        ),
        "{review}"
    );
    assert_eq!(state["report"]["block_hash"], invalid);
    assert_eq!(state["severity"], "critical");
    assert_eq!(cli("--check-identity-json", 1)["changed"], false);
    replace(first["block_hash"].as_str().unwrap());
    chat.confirm(&chat.propose("巡检身份"));
    let restored = cli("--identity-watch-json", 0);
    assert!(restored["failure"].is_null());
    assert!(restored["report"]["height"].as_u64().unwrap() > height);
    assert_eq!(restored["report"]["source"]["id"], nodes[1].id);
    eprintln!(
        "Four live nodes verified identity recovery from {height} to {} after {}.",
        restored["report"]["height"], review["finding"]
    );
    assert!(chat
        .confirm(&chat.propose("停止私链"))
        .contains("Stopped 4 of 4"));
    assert!(server.state.supervisor().managed_node_ids().is_empty());
}

#[test]
#[ignore = "requires NEONEXUS_TEST_NEO_GO and seven isolated local processes"]
fn live_seven_node_chat_lab_restarts_and_resumes_a_common_chain() {
    #[cfg(windows)]
    neo_nexus::supervisor::configure_console_shutdown(PathBuf::from(env!(
        "CARGO_BIN_EXE_neo-nexus"
    )));
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    register(
        &repo,
        PathBuf::from(std::env::var_os("NEONEXUS_TEST_NEO_GO").unwrap())
            .canonicalize()
            .unwrap(),
    );
    repo.save_rpc_health_monitor_policy(neo_nexus::rpc_health::RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: 10,
    })
    .unwrap();
    let _engine = neo_nexus::supervision::Engine::start(server.state.engine_state()).unwrap();
    let mut chat = Chat::new(&server, "");
    chat.http = AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(180))
        .build();
    let act = |chat: &Chat, command: &str, expected: &str| {
        let answer = chat.confirm(&chat.propose(command));
        let text = answer
            .split("assistant-answer\">")
            .last()
            .unwrap()
            .split("</pre>")
            .next()
            .unwrap();
        eprintln!("{text}");
        assert!(text.contains(expected));
    };
    act(&chat, "创建私链 7 test-go", "Started 7 of 7");
    let nodes = repo.list_nodes().unwrap();
    assert_eq!(nodes.len(), 7);
    chat.id = nodes[0].id.clone();
    assert!(chat.ask("私链状态").contains("7 个成员"));
    let roles = repo.list_node_roles().unwrap();
    assert_eq!(
        roles
            .values()
            .filter(|r| **r == NodeRole::Consensus)
            .count(),
        4
    );
    let common = |height: u64| {
        let mut hashes = Vec::new();
        let reached = wait_until(Duration::from_secs(90), || {
            hashes = nodes
                .iter()
                .filter_map(|n| {
                    call_read_only_rpc(
                        &node_rpc_endpoint(n),
                        n.node_type.family(),
                        "getblockhash",
                        json!([height]),
                        Duration::from_secs(1),
                    )
                    .ok()?
                    .as_str()
                    .map(str::to_owned)
                })
                .collect();
            hashes.len() == 7 && hashes.iter().all(|hash| hash == &hashes[0])
        });
        assert!(reached, "height {height}, hashes {hashes:?}");
        eprintln!("All seven at {height} agree on {}", hashes[0]);
        hashes[0].clone()
    };
    let first = common(1);
    let validator = nodes
        .iter()
        .find(|n| roles.get(&n.id) == Some(&NodeRole::Consensus))
        .unwrap();
    let member = Chat::new(&server, &validator.id);
    let reader = nodes
        .iter()
        .find(|n| roles.get(&n.id) != Some(&NodeRole::Consensus))
        .unwrap();
    assert!(member.ask("巡检来源").contains(&reader.name));
    act(
        &member,
        &format!("设置巡检来源 {}", reader.name),
        "仅用于身份和共识见证核验",
    );
    let automatic = || {
        let response = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--consensus-monitor-json")
            .arg(repo.db_path())
            .arg(&validator.id)
            .output()
            .unwrap();
        assert!(
            response.status.success(),
            "{}",
            String::from_utf8_lossy(&response.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&response.stdout).unwrap()
    };
    assert!(wait_until(Duration::from_secs(58), || {
        let report = automatic();
        report["current"] == true
            && report["source"]["id"] == reader.id
            && report["evidence"]["independent_source"] == true
            && report["evidence"]["last_verified"]["eligible"]
                .as_u64()
                .is_some_and(|n| n > 0)
    }));
    let evidence = automatic();
    eprintln!("Automatic N3 witness inspection {}", evidence["evidence"]);
    assert!(member.ask("签名巡检").contains("最近通过核验的区间"));
    assert!(member.ask("诊断").contains("witness_monitor"));
    assert!(member
        .ask("链上身份")
        .contains("includes_bound_key&quot;: true"));
    act(&member, "巡检身份", "validator（预期） · 在列");
    assert!(member.ask("身份监控").contains("committee · 在列"));
    assert!(member
        .ask("共识签名 1")
        .contains(&format!("巡检来源 {}", reader.name)));
    act(&member, "解除巡检来源", "后续巡检将读取本节点");
    assert!(member.ask("巡检来源").contains("当前使用本机 RPC"));
    assert!(member
        .ask("治理概览")
        .contains("委员会 4 人 · 下一轮验证人 4 人"));
    let witness = nodes.iter().find(|n| n.id != chat.id).unwrap();
    let bind = format!("设置区块库见证 {}", witness.name);
    assert!(!chat
        .ask(&format!("设置区块库见证 {}", nodes[0].name))
        .contains("name=\"confirm\""));
    act(&chat, &bind, "设置区块库见证");
    assert!(chat.ask("区块库").contains("逐块双节点核验"));
    let witness_chat = Chat::new(&server, &witness.id);
    assert!(witness_chat
        .ask("缓存区块 1")
        .contains("本节点是区块库见证"));
    assert!(witness_chat
        .ask("启用自动缓存 4")
        .contains("不能同时担任区块库见证"));
    act(&chat, "缓存区块 1", "本轮双节点核验 1 块");
    assert!(chat.ask("区块库").contains(&first));
    assert!(chat.ask("核验区块库 1").contains("同一来源复查一致"));
    let witnesses = chat.ask("共识签名 1 1");
    assert!(witnesses.contains("收录 3/4") && witnesses.contains("门槛 3"));
    assert!(witnesses.contains("首块不统计出块间隔"));
    let overview = chat.ask("共识概览");
    assert!(overview.contains("验证人进程 4/4") && overview.contains("门槛 3"));
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &chat.id,
    ))
    .unwrap();
    let token = repo
        .create_api_token("reviewer", vec![TokenPermission::AdminAll], None)
        .unwrap()
        .1;
    let tool = |name: &str, args: serde_json::Value| {
        let body = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":name,"arguments":args}});
        let (status, reply) = mcp_call(
            &chat.http,
            &server.base_url,
            &chat.id,
            &token,
            &body.to_string(),
        );
        assert_eq!(status, 200);
        serde_json::from_str::<serde_json::Value>(&reply).unwrap()["result"]["structuredContent"]
            .clone()
    };
    assert_eq!(
        tool(
            "inspect_consensus_witnesses",
            json!({"count":1,"end_height":1})
        )["blocks"][0]["required"],
        3
    );
    assert_eq!(tool("get_consensus_overview", json!({}))["running"], 4);
    assert_eq!(
        tool("get_consensus_monitor", json!({}))["monitor_enabled"],
        true
    );
    assert_eq!(tool("get_block_cache", json!({}))["hash"], first);
    let bound = tool("get_block_cache", json!({"admission":true}));
    assert_eq!(bound["witness"]["id"], witness.id);
    assert_eq!(bound["latest"]["from"], 1);
    assert_eq!(bound["latest"]["through"], 1);
    assert_eq!(bound["latest"]["cross_client"], false);
    let proposal = tool(
        "plan_verified_replica",
        json!({"name":"checked-observer","package_id":"test-go","height":1}),
    );
    assert_eq!(proposal["manifest"]["checkpoints"], 1, "{proposal}");
    assert_eq!(proposal["tip"]["hash"], first);
    assert!(repo.node_by_name_or_id("checked-observer").is_err());
    assert_eq!(
        tool("get_block_cache", json!({"verify":true}))["verified"],
        false
    );
    assert_eq!(
        tool("get_block_cache", json!({"verify":true}))["verdict"],
        "same_source"
    );
    act(&chat, "启用自动缓存 4", "原始区块上限 4 MiB");
    assert!(wait_until(Duration::from_secs(45), || tool(
        "get_block_cache",
        json!({})
    )["height"]
        .as_u64()
        .is_some_and(|h| h > 1)));
    act(&chat, "关闭自动缓存", "自动缓存已关闭");
    let written = tool("get_block_cache", json!({"admission":true}));
    assert_eq!(written["witness"]["id"], witness.id);
    assert!(written["latest"]["through"].as_u64().unwrap() > 1);
    assert!(chat.ask("区块库补验进度").contains("已记录至高度 0"));
    let mut policy = repo.load_rpc_health_monitor_policy().unwrap();
    policy.enabled = false;
    repo.save_rpc_health_monitor_policy(policy).unwrap();
    {
        let db = rusqlite::Connection::open(server._home.path().join("n3-blocks.sqlite3")).unwrap();
        let original: String = db
            .query_row("SELECT root FROM n3_checkpoints WHERE height=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        let set = |value: &str| {
            assert_eq!(
                db.execute("UPDATE n3_checkpoints SET root=?1 WHERE height=1", [value])
                    .unwrap(),
                1
            )
        };
        set(&format!("0x{}", "dd".repeat(32)));
        let denial = chat.confirm(&chat.propose("补验区块库 1"));
        set(&original);
        assert!(denial.contains("原始状态根与两端结果不同"));
        assert!(chat.ask("诊断").contains("本地状态根"));
        assert!(witness_chat.ask("区块库巡检记录").contains("本地状态根"));
        assert_eq!(
            tool("diagnose_node", json!({}))["cache_conflict"],
            json!({"height":1,"problem":"state_root","live_pair_agrees":true})
        );
        assert_eq!(tool("get_block_cache_review", json!({}))["blocked"], true);
        assert_eq!(
            tool("get_block_cache", json!({"backfill":true}))["first_conflict"]["live_root"],
            original
        );
        act(&chat, "巡检区块库", "本轮检查点");
        assert_eq!(tool("get_block_cache_review", json!({}))["blocked"], true);
    }
    act(&chat, "启动区块库补验 1", "达到目标即停止");
    let diagnosis = tool("diagnose_node", json!({}))["cache_backfill"].clone();
    assert_eq!(diagnosis["status"], "paused");
    assert_eq!(diagnosis["through"], 0);
    assert_eq!(diagnosis["remaining"], 1);
    assert!(!diagnosis.to_string().contains(&witness.id));
    assert!(chat.ask("诊断").contains("历史补验暂停"));
    policy.enabled = true;
    repo.save_rpc_health_monitor_policy(policy).unwrap();
    assert!(wait_until(Duration::from_secs(48), || {
        let state = tool("get_block_cache", json!({"backfill":true}));
        state["through"] == 1 && state["job"].is_null() && state["blocked"] == false
    }));
    assert!(chat.ask("区块库补验进度").contains("已记录至高度 1"));
    act(&chat, "补验区块库 2", "历史补验通过");
    assert_eq!(
        tool("get_block_cache", json!({"backfill":true}))["through"],
        2
    );
    act(&chat, "解除区块库见证", "允许单个来源追加");
    let after = tool("get_block_cache", json!({"admission":true}));
    assert!(after["witness"].is_null());
    assert_eq!(after["latest"], written["latest"]);
    assert!(wait_until(Duration::from_secs(35), || tool(
        "get_block_cache_review",
        json!({})
    )["self_matches"]
        .as_u64()
        .is_some_and(|n| n >= 1)));
    act(&chat, "巡检区块库", "本轮检查点");
    assert!(chat.ask("区块库巡检记录").contains("同源复查"));
    assert_eq!(tool("get_block_cache_review", json!({}))["blocked"], false);
    assert!(tool("get_identity_monitor", json!({}))["monitor_enabled"]
        .as_bool()
        .unwrap());
    let db = rusqlite::Connection::open(repo.db_path()).unwrap();
    assert!(
        wait_until(Duration::from_secs(40), || {
            db.query_row("SELECT count(*) FROM identity_reports r WHERE json_extract(r.report,'$.configured_role')='validator'
            AND EXISTS(SELECT 1 FROM json_each(r.report,'$.entries') e WHERE json_extract(e.value,'$.duty')='validator'
              AND json_extract(e.value,'$.required')=1 AND json_extract(e.value,'$.present')=1)",[],|r|r.get::<_,usize>(0)).unwrap()==4
        }),
        "Expected all four validator reports to confirm membership"
    );
    drop(db);
    let local = chat.ask("核验区块库 1");
    assert!(local.contains("同一来源复查一致") && local.contains("历史补验见证 neo-go"));
    {
        let db = rusqlite::Connection::open(server._home.path().join("n3-blocks.sqlite3")).unwrap();
        let root: String = db
            .query_row(
                "SELECT root FROM n3_checkpoints WHERE height=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let change = |value: &str| {
            assert_eq!(
                db.execute("UPDATE n3_checkpoints SET root=?1 WHERE height=1", [value])
                    .unwrap(),
                1
            )
        };
        change(&format!("0x{}", "ff".repeat(32)));
        let report = || tool("get_block_cache_review", json!({}));
        assert!(wait_until(Duration::from_secs(45), || report()["blocked"] == true));
        let alert = report();
        assert_eq!(alert["issues"][0]["problem"], "conflicting_records");
        assert_eq!(alert["issues"][0]["rechecked_root"], root);
        assert_eq!(alert["issues"][0]["actual_root"], root);
        assert_ne!(alert["issues"][0]["expected_root"], root);
        assert_eq!(alert["corroboration"]["finding"], "live_pair_agrees");
        assert!(chat.ask("诊断").contains("同块状态根不一致"));
        assert!(repo.list_recent_events(120).unwrap().iter().any(|e| e.kind
            == neo_nexus::events::EventKind::BlockCacheReviewed
            && e.severity == EventSeverity::Critical
            && e.node_id.as_ref() == Some(&chat.id)));
        change(&root);
        assert!(wait_until(Duration::from_secs(45), || report()["blocked"] == false));
        eprintln!("Automatic checkpoint review detected a state conflict and released the hold after rechecking the original height.");
    }
    let check = format!("立即补验 {}", nodes[1].id);
    act(&chat, &check, "本轮覆盖的区块一致");
    assert!(chat.ask("核验进度").contains("待补验 0"));
    let validators = nodes
        .iter()
        .filter(|n| roles.get(&n.id) == Some(&NodeRole::Consensus))
        .take(2)
        .collect::<Vec<_>>();
    let alarm = |severity, needle: &str| {
        assert!(
            wait_until(Duration::from_secs(38), || repo
                .list_recent_events(120)
                .unwrap()
                .iter()
                .any(|event| {
                    event.kind == neo_nexus::events::EventKind::ConsensusHealthChanged
                        && event.severity == severity
                        && event.message.contains(needle)
                })),
            "missing quorum alert {needle}"
        );
        eprintln!("Verified quorum alert {needle}");
    };
    let other = Chat::new(&server, &validators[1].id);
    let pending = other.propose("停止");
    assert!(other.page().contains("停机期间预计运行 3/4"));
    for (i, n) in validators.iter().enumerate() {
        chat.id = n.id.clone();
        if i == 1 {
            assert!(other.confirm(&pending).contains("操作内容已变化"));
            assert!(other.ask("停止").contains("低于门槛，可能中断出块"));
        }
        act(&chat, "停止", " stopped");
        if n.id == validator.id {
            assert_eq!(automatic()["current"], false);
        }
        let (severity, needle) = if i == 0 {
            (EventSeverity::Warning, "已无进程余量")
        } else {
            (EventSeverity::Critical, "进程数低于门槛")
        };
        assert!(chat.ask("共识概览").contains(needle));
        alarm(severity, needle);
    }
    for n in validators {
        chat.id = n.id.clone();
        act(&chat, "启动", "launched");
    }
    chat.id = nodes[0].id.clone();
    common(2);
    let mut latest = String::new();
    assert!(
        wait_until(Duration::from_secs(42), || {
            let reply = chat.ask("共识概览");
            latest = reply
                .split("assistant-answer\">")
                .last()
                .unwrap()
                .split("</pre>")
                .next()
                .unwrap()
                .to_owned();
            latest.contains("采样高度接近")
        }),
        "Latest quorum sample: {latest}"
    );
    assert!(chat.ask("共识概览").contains("验证人进程 4/4"));
    let next_height = || {
        nodes
            .iter()
            .map(|node| {
                call_read_only_rpc(
                    &node_rpc_endpoint(node),
                    node.node_type.family(),
                    "getblockcount",
                    json!([]),
                    Duration::from_secs(2),
                )
                .unwrap()
                .as_u64()
                .unwrap()
            })
            .max()
            .unwrap()
    };
    let before_stop = next_height();
    act(&chat, "停止私链", "Stopped 7 of 7");
    assert!(repo
        .list_nodes()
        .unwrap()
        .iter()
        .all(|n| n.status.is_stopped() && n.pid.is_none()));
    act(&chat, "启动私链", "Started 7 of 7");
    assert_eq!(common(1), first);
    common(before_stop.max(next_height()));
    act(&chat, &check, "本轮覆盖的区块一致");
    let progress = chat.ask("核验进度");
    let last = progress.split("assistant-answer\">").last().unwrap();
    assert!(last.contains("待补验 0") && !last.contains("共同高度回退"));
    act(&chat, "停止私链", "Stopped 7 of 7");
    let preview = chat.ask("预览验证副本 checked-observer test-go 1");
    assert!(preview.contains("核对 1 个检查点"));
    assert!(repo.node_by_name_or_id("checked-observer").is_err());
    act(
        &chat,
        "创建验证副本 checked-observer test-go 1",
        "已创建验证副本 checked-observer",
    );
    let checked = repo.node_by_name_or_id("checked-observer").unwrap();
    assert!(checked.status.is_stopped() && checked.pid.is_none());
    assert_eq!(
        repo.load_node_role(&checked.id).unwrap(),
        Some(NodeRole::Observer)
    );
    assert!(repo.load_node_signer_key(&checked.id).unwrap().is_none());
    let dir = server._home.path().join("nodes").join(&checked.id);
    assert!(!dir.join("lab-wallet.json").exists() && !dir.join("lab-password").exists());
    assert!(dir.join("data").is_dir());
    chat.id = checked.id;
    assert!(chat
        .ask("副本报告")
        .contains("创建时的检查点清单与当前缓存一致"));
    act(&chat, "启动", "launched");
    assert!(wait_until(Duration::from_secs(25), || chat
        .ask("核验区块库 1")
        .contains("两个节点的检查点一致")));
    act(&chat, "停止", "stopped");
    assert!(server.state.supervisor().managed_node_ids().is_empty());
}
