use super::super::*;

#[test]
fn preloaded_fleet_duties_and_lab_membership_match_per_node_reads() {
    let repo = create_repo();
    let id = create_node(&repo, "preloaded", NodeType::NeoRs);
    repo.set_node_role(&id, Some(NodeRole::Observer)).unwrap();
    let nodes = repo.list_nodes().unwrap();
    let node = nodes[0].clone();
    let roles: BTreeMap<String, NodeRole> = repo.list_node_roles().unwrap().into_iter().collect();
    let labs = std::collections::HashMap::new();
    let expected_contexts = ConfigContextSource::new(&repo, None);
    let preloaded_contexts = ConfigContextSource::with_fleet_context(&repo, None, &roles, &labs);
    let expected = evaluate_node(&node, &nodes, &[], &expected_contexts);
    let preloaded = evaluate_node(&node, &nodes, &[], &preloaded_contexts);
    assert_eq!(format!("{preloaded:?}"), format!("{expected:?}"));
}

#[test]
fn diagnostics_detect_port_conflicts() {
    let repo = create_repo();
    create_node(&repo, "alpha", NodeType::NeoGo);
    create_node(&repo, "beta", NodeType::NeoGo);
    let nodes = repo.list_nodes().unwrap();
    let contexts = ConfigContextSource::new(&repo, None);
    let diagnostics = evaluate_fleet(&nodes, &BTreeMap::new(), &contexts);

    assert!(diagnostics.critical_count > 0);
    assert!(diagnostics.nodes.iter().any(|node| {
        node.checks
            .iter()
            .any(|check| check.severity == CheckSeverity::Critical && check.title == "Network")
    }));
}

#[test]
fn diagnostics_include_generated_config_validation_for_neo_rs() {
    let temp_dir = tempfile::tempdir().unwrap();
    let binary = temp_dir.path().join("bin").join("neo-node");
    write_fake_executable(&binary);
    let node = NodeConfig {
        id: "neo-rs-1".to_string(),
        name: "neo-rs ready".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: binary,
        args: Vec::new(),
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: Some(10334),
        status: NodeStatus::Stopped,
        pid: None,
    };

    let repo = create_repo();
    let contexts = ConfigContextSource::new(&repo, None);
    let diagnostics = evaluate_node(&node, std::slice::from_ref(&node), &[], &contexts);

    assert!(diagnostics.checks.iter().any(|check| {
        check.title == "Config storage"
            && check.severity == CheckSeverity::Pass
            && check.detail.contains("rocksdb")
    }));
    assert!(diagnostics.checks.iter().any(|check| {
        check.title == "Config RPC"
            && check.severity == CheckSeverity::Pass
            && check.detail.contains("rpc.port")
    }));
}

#[test]
fn diagnostics_warn_when_runtime_args_bypass_managed_config() {
    let temp_dir = tempfile::tempdir().unwrap();
    let binary = temp_dir.path().join("bin").join("neo-node");
    write_fake_executable(&binary);
    let node = NodeConfig {
        id: "neo-rs-custom-config".to_string(),
        name: "neo-rs custom config".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: binary,
        args: vec!["--config".to_string(), "custom.toml".to_string()],
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: Some(10334),
        status: NodeStatus::Stopped,
        pid: None,
    };

    let repo = create_repo();
    let contexts = ConfigContextSource::new(&repo, None);
    let diagnostics = evaluate_node(&node, std::slice::from_ref(&node), &[], &contexts);

    assert!(diagnostics.checks.iter().any(|check| {
        check.title == "Managed config"
            && check.severity == CheckSeverity::Warning
            && check.detail.contains("will not inject")
    }));
}

/// A node whose signer route cannot be resolved has no trustworthy
/// configuration findings, and says so.
///
/// Rendering it as a plain relaying node instead would score it against a file
/// no launch writes, which is the failure this workspace exists to keep
/// visible rather than to smooth over.
#[test]
fn diagnostics_report_a_signing_node_whose_signer_cannot_be_resolved() {
    let repo = create_repo();
    let node_id = create_node(&repo, "signer", NodeType::NeoRs);
    repo.set_node_role(&node_id, Some(NodeRole::Consensus))
        .unwrap();
    repo.set_node_signer_key(
        &node_id,
        Some(&SignerKeyRef::new("missing-backend", "key-1").unwrap()),
    )
    .unwrap();
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let contexts = ConfigContextSource::new(&repo, None);

    let diagnostics = evaluate_node(&node, std::slice::from_ref(&node), &[], &contexts);

    assert!(
        diagnostics.checks.iter().any(|check| {
            check.severity == CheckSeverity::Critical && check.title == "Config context"
        }),
        "an unresolvable signer was scored against a plain render: {:?}",
        diagnostics.checks
    );
}

#[test]
fn launch_readiness_warns_when_runtime_args_bypass_managed_config() {
    let temp_dir = tempfile::tempdir().unwrap();
    let binary = temp_dir.path().join("bin").join("neo-node");
    write_fake_executable(&binary);
    let node = NodeConfig {
        id: "candidate".to_string(),
        name: "candidate neo-rs".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: binary,
        args: vec!["--config=custom.toml".to_string()],
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    };

    let repo = create_repo();
    let contexts = ConfigContextSource::new(&repo, None);
    let readiness = evaluate_launch_readiness_with_port_probe(
        &node,
        std::slice::from_ref(&node),
        &[],
        temp_dir.path().join("generated.toml"),
        temp_dir.path().join("work"),
        &contexts,
        // Inject a port probe that always reports the port as free. This test
        // exercises the managed-config warning path, not port availability —
        // probing a real localhost port makes it flaky on any host that runs an
        // actual node (the exact audience for a node-management app), since an
        // in-use port would flip the result to "blocked" and mask the warning.
        |_port| true,
    );

    assert_eq!(readiness.status_label(), "review");
    assert!(readiness.checks.iter().any(|check| {
        check.title == "Managed config"
            && check.severity == CheckSeverity::Warning
            && check.detail.contains("will not inject")
    }));
    assert!(readiness
        .operator_summary()
        .contains("Managed config: neo-rs runtime args"));
}
