use super::super::*;

#[test]
fn diagnostics_reward_neo_cli_plugin_alignment() {
    let repo = create_repo();
    let node_id = create_node(&repo, "neo-cli", NodeType::NeoCli);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();

    let contexts = ConfigContextSource::new(&repo, None);
    let without_plugins =
        neo_nexus::diagnostics::evaluate_node(&node, std::slice::from_ref(&node), &[], &contexts);

    repo.set_plugin_enabled(&node.id, PluginId::RpcServer, true)
        .unwrap();
    repo.set_plugin_enabled(&node.id, PluginId::RocksDbStore, true)
        .unwrap();
    let plugins = repo.list_plugin_states(&node.id).unwrap();
    let with_plugins = neo_nexus::diagnostics::evaluate_node(
        &node,
        std::slice::from_ref(&node),
        &plugins,
        &contexts,
    );

    assert!(with_plugins.score > without_plugins.score);
    assert!(without_plugins
        .checks
        .iter()
        .any(|check| { check.severity == CheckSeverity::Warning && check.title == "RPC" }));
}

/// RPC is a setting, not a property of the client. A node with `rpc_port == 0`
/// has no listener at all — the console refuses queries for exactly that
/// reason — so a pass there claims a surface the node does not have, and a
/// warning would call a deliberate choice a fault. It is stated as a fact.
#[test]
fn diagnostics_state_that_rpc_is_switched_off_rather_than_passing_it() {
    let repo = create_repo();
    let contexts = ConfigContextSource::new(&repo, None);

    for node_type in [NodeType::NeoRs, NodeType::NeoGo, NodeType::NeoCli] {
        let node = NodeConfig {
            id: format!("{node_type}-rpc-off"),
            name: format!("{node_type} rpc off"),
            node_type,
            network: Network::Testnet,
            binary_path: PathBuf::from("/usr/local/bin/node"),
            args: Vec::new(),
            runtime_version: "latest".to_string(),
            storage_engine: node_type.default_storage_engine(),
            rpc_port: 0,
            p2p_port: 10333,
            ws_port: None,
            status: NodeStatus::Stopped,
            pid: None,
        };

        let diagnostics = neo_nexus::diagnostics::evaluate_node(
            &node,
            std::slice::from_ref(&node),
            &[],
            &contexts,
        );
        let rpc = diagnostics
            .checks
            .iter()
            .find(|check| check.title == "RPC")
            .expect("every client must still report on RPC");

        assert_eq!(
            rpc.severity,
            CheckSeverity::Info,
            "{node_type}: RPC off is a setting, not a pass and not a fault"
        );
        assert!(rpc.detail.contains("rpc_port is 0"), "{node_type}");
    }
}

#[test]
fn diagnostics_accept_neo_rs_builtin_rpc() {
    let repo = create_repo();
    let node_id = create_node(&repo, "neo-rs", NodeType::NeoRs);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();

    let contexts = ConfigContextSource::new(&repo, None);
    let diagnostics =
        neo_nexus::diagnostics::evaluate_node(&node, std::slice::from_ref(&node), &[], &contexts);

    assert!(diagnostics.checks.iter().any(|check| {
        check.severity == CheckSeverity::Pass
            && check.title == "RPC"
            && check.detail.contains("neo-rs")
    }));
}
