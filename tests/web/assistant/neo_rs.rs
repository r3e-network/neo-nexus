use super::*;
use neo_nexus::{
    config::ConfigExporter,
    runtime::{RuntimeInstallation, RuntimePlatform},
    types::NodeStatus,
};

#[test]
fn chat_listener_changes_are_explicit_and_cannot_expose_a_native_signer() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let node = repo
        .create_node(NewNode {
            name: "managed-rs".into(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: "neo-node".into(),
            args: vec![],
            runtime_version: "0.24.0".into(),
            storage_engine: NodeType::NeoRs.default_storage_engine(),
            rpc_port: 20332,
            p2p_port: 20333,
            ws_port: Some(20334),
        })
        .unwrap();
    let chat = Chat::new(&server, &node.id);
    let current = || repo.node_by_name_or_id(&node.id).unwrap();
    let refuse = |input: &str| assert!(!chat.ask(input).contains("name=\"confirm\""), "{input}");
    assert!(chat.ask("支持的角色").contains("auditor"));
    let auditor = chat.propose("设置角色 核验");
    assert_eq!(repo.load_node_role(&node.id).unwrap(), None);
    chat.confirm(&auditor);
    assert_eq!(
        repo.load_node_role(&node.id).unwrap(),
        Some(NodeRole::Auditor)
    );
    assert!(repo.load_node_signer_key(&node.id).unwrap().is_none());
    refuse("设置角色 state-validator");
    refuse("设置 RPC 端口 0");
    refuse("设置 RPC 端口 20333");
    refuse("设置 P2P 端口 65536");
    let off = chat.propose("关闭节点 RPC");
    assert_eq!(current(), node);
    chat.confirm(&off);
    assert_eq!((current().rpc_port, current().ws_port), (0, None));
    let role = chat.propose("设置角色 state-validator");
    chat.confirm(&role);
    refuse("设置 RPC 端口 20332");
    assert_eq!(current().rpc_port, 0);
    chat.confirm(&chat.propose("设置角色 observer"));
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = occupied.local_addr().unwrap().port();
    let cmd = format!("设置 RPC 端口 {port}");
    refuse(&cmd);
    drop(occupied);
    let stale = chat.propose(&cmd);
    repo.hold_node_restarts(&node.id, "maintenance", 1).unwrap();
    assert!(chat.confirm(&stale).contains("已变化"));
    assert_eq!(current().rpc_port, 0);
    chat.confirm(&chat.propose(&cmd));
    assert_eq!(current().rpc_port, port);
    let _reserved = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    let p2p = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    chat.confirm(&chat.propose(&format!("设置 P2P 端口 {p2p}")));
    assert_eq!((current().rpc_port, current().p2p_port), (port, p2p));
    assert_eq!(current().status, NodeStatus::Stopped);
}

#[test]
#[ignore = "Requires NEONEXUS_TEST_NEO_RS pointing at a trusted neo-node 0.24.0 with RocksDB"]
fn live_neo_rs_managed_local_services() {
    #[cfg(windows)]
    neo_nexus::supervisor::configure_console_shutdown(PathBuf::from(env!(
        "CARGO_BIN_EXE_neo-nexus"
    )));
    let binary_path = PathBuf::from(std::env::var_os("NEONEXUS_TEST_NEO_RS").unwrap())
        .canonicalize()
        .unwrap();
    let (sha256, bytes) = neo_nexus::snapshots::sha256_file(&binary_path).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let (custody, key) = fixture(temp.path());
    let server = spawn_server_custody(custody);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.upsert_runtime_installation(&RuntimeInstallation {
        package_id: "test-neo-rs".into(),
        label: "neo-node".into(),
        node_type: NodeType::NeoRs,
        version: "0.24.0".into(),
        platform: RuntimePlatform::current(),
        binary_path: binary_path.clone(),
        bytes,
        sha256,
        signature_verified: false,
        signer_public_key: None,
        installed_at_unix: 1,
    })
    .unwrap();
    let p2p_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let node = repo
        .create_node(NewNode {
            name: "rs-wallet".into(),
            node_type: NodeType::NeoRs,
            network: Network::Private,
            binary_path,
            args: vec!["--seed".into(), "127.0.0.1:1".into()],
            runtime_version: "0.24.0".into(),
            storage_engine: NodeType::NeoRs.default_storage_engine(),
            rpc_port: 0,
            p2p_port,
            ws_port: None,
        })
        .unwrap();
    let mut chat = Chat::new(&server, &node.id);
    chat.http = AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(150))
        .build();
    let run = |text: &str| {
        let page = chat.confirm(&chat.propose(text));
        assert!(!page.contains("correct horse battery staple"));
        let last = page
            .split("assistant-answer\">")
            .last()
            .unwrap()
            .split("</pre>")
            .next()
            .unwrap();
        eprintln!("{text} {}", last.chars().take(450).collect::<String>());
        last.to_string()
    };
    assert!(run("检查运行包").contains("已调用 RocksDB 驱动"));
    run("绑定签名器 local-wallet");
    assert_eq!(repo.load_node_signer_key(&node.id).unwrap(), Some(key));
    run("设置角色 state-validator");
    assert_eq!(
        repo.load_node_role(&node.id).unwrap(),
        Some(NodeRole::StateValidator)
    );
    let current = || repo.node_by_name_or_id(&node.id).unwrap();
    run("启动");
    if current().pid.is_none() {
        let path =
            neo_nexus::supervisor::log_path_for(server.state.workspace_child_dir("logs"), &node);
        let log = std::fs::read_to_string(path).unwrap();
        assert!(!log.contains("correct horse battery staple"));
        eprintln!(
            "{}",
            log.lines().rev().take(10).collect::<Vec<_>>().join("\n")
        );
    }
    let pid = current().pid.unwrap();
    let dir = server.state.workspace_child_dir("nodes").join(&node.id);
    let config = ConfigExporter::managed_target_path(&dir, &node);
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(!text.contains("correct horse battery staple") && !text.contains("wallet.json"));
    assert!(text.contains("state_root") && text.contains("auto_verify = true"));
    run("重启");
    assert_ne!(current().pid.unwrap(), pid);
    run("停止");
    assert_eq!(current().status, NodeStatus::Stopped);
    run("设置角色 validator");
    assert_eq!(
        repo.load_node_role(&node.id).unwrap(),
        Some(NodeRole::Consensus)
    );
    let answer = run("启动");
    assert!(answer.contains("验证人名单为空"));
    assert!(repo
        .list_recent_events(20)
        .unwrap()
        .iter()
        .any(|e| e.node_id.as_deref() == Some(&node.id)
            && e.kind == neo_nexus::events::EventKind::NodeStartFailed
            && e.message.contains("验证人名单为空")
            && !e.message.contains("correct horse battery staple")));
    let diagnosis = chat.ask("诊断");
    assert!(diagnosis.contains("最近一次启动日志显示，下一高度的验证人名单为空"));
    assert!(!diagnosis.contains("correct horse battery staple"));
    assert_eq!(current().status, NodeStatus::Error);
    assert!(current().pid.is_none());
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(!text.contains("signer_service") && !text.contains("auto_verify = true"));
    let path = neo_nexus::supervisor::log_path_for(server.state.workspace_child_dir("logs"), &node);
    let log = std::fs::read_to_string(path).unwrap();
    assert!(log.contains("wallet opened for local services"));
    assert!(
        !log.contains("wallet opened for RPC signing")
            && !log.contains("correct horse battery staple")
    );
}
