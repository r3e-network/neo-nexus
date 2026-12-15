use neo_nexus::{
    agents::HermesAgentAssociation,
    repository::Repository,
    roles::NodeRole,
    rpc_health::{RpcHealthReport, RpcHealthStatus},
    types::{Network, NewNode, NodeLabels, NodeType, StorageEngine},
};

fn node_input(name: &str, rpc_port: u16) -> NewNode {
    NewNode {
        name: name.to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: std::path::PathBuf::from("./neo-node"),
        args: Vec::new(),
        runtime_version: "0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port,
        p2p_port: rpc_port + 1,
        ws_port: None,
    }
}

#[test]
fn workspace_node_inventory_returns_every_fact_for_the_fleet() {
    let home = tempfile::tempdir().expect("workspace");
    let repo = Repository::open(home.path().join("neonexus.db")).expect("open workspace");
    let first = repo
        .create_node(node_input("first", 32632))
        .expect("first node");
    let second = repo
        .create_node(node_input("second", 32642))
        .expect("second node");
    repo.set_node_role(&first.id, Some(NodeRole::Consensus))
        .expect("role saved");
    let labels = NodeLabels::parse("production", "ops", "alpha,beta").expect("labels");
    repo.save_node_labels(&first.id, &labels)
        .expect("labels saved");
    let mut agent = HermesAgentAssociation::enrolled(&first.id);
    agent.autonomous_healing = true;
    agent.last_heartbeat_unix = Some(1_800_000_000);
    agent.agent_version = "0.4.2".to_string();
    repo.save_hermes_agent(&agent).expect("agent saved");
    repo.hold_node_restarts(&first.id, "maintenance", 1_800_000_001)
        .expect("hold saved");
    let report = RpcHealthReport {
        endpoint: "http://127.0.0.1:32632".to_string(),
        status: RpcHealthStatus::Healthy,
        version: Some("neo-rs-test".to_string()),
        block_count: Some(12),
        methods: Vec::new(),
    };
    repo.record_rpc_health_at(&first, &report, 1_800_000_002)
        .expect("rpc health saved");

    let inventory = repo.workspace_node_inventory().expect("inventory");
    assert_eq!(inventory.nodes.len(), 2);
    assert!(inventory.nodes.iter().any(|node| node.id == first.id));
    assert!(inventory.nodes.iter().any(|node| node.id == second.id));
    assert_eq!(inventory.roles.get(&first.id), Some(&NodeRole::Consensus));
    assert_eq!(inventory.labels.get(&first.id), Some(&labels));
    assert_eq!(inventory.hermes_agents.get(&first.id), Some(&agent));
    assert!(!inventory.hermes_agents.contains_key(&second.id));
    assert_eq!(
        inventory.restart_holds.get(&first.id),
        Some(&(1_800_000_001, "maintenance".to_string()))
    );
    assert_eq!(
        inventory
            .latest_rpc_health
            .get(&first.id)
            .map(|record| record.status),
        Some(RpcHealthStatus::Healthy)
    );
    assert!(!inventory.latest_rpc_health.contains_key(&second.id));
    assert!(inventory.node_wallets.is_empty());
    assert!(inventory.signer_bindings.is_empty());
    assert!(inventory.runtime_pins.is_empty());
    assert!(inventory.health.is_empty());
    assert!(inventory.lab_groups.is_empty());
}
