use neo_nexus::{
    repository::Repository,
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
fn node_labels_round_trip_filter_validate_and_clear() {
    let home = tempfile::tempdir().expect("workspace");
    let repo = Repository::open(home.path().join("neonexus.db")).expect("open workspace");
    let node = repo
        .create_node(node_input("labelled", 32132))
        .expect("node");
    assert_eq!(
        repo.load_node_labels(&node.id).expect("unlabelled"),
        NodeLabels::default()
    );
    assert!(repo.list_node_labels().expect("empty map").is_empty());

    let labels = NodeLabels::parse(" Production ", " alice ", "validator, EU-west, validator")
        .expect("valid labels");
    repo.save_node_labels(&node.id, &labels).expect("save");
    assert_eq!(repo.load_node_labels(&node.id).expect("read"), labels);
    let all = repo.list_node_labels().expect("map");
    assert_eq!(all.get(&node.id), Some(&labels));
    assert!(labels.matches("production", "ALICE", "#eu-west"));

    let invalid = NodeLabels {
        environment: "Production".to_string(),
        owner: "alice".to_string(),
        tags: vec!["not allowed".to_string()],
    };
    assert!(repo.save_node_labels(&node.id, &invalid).is_err());
    assert_eq!(
        repo.load_node_labels(&node.id).expect("unchanged"),
        labels,
        "a refused write must not replace stored labels"
    );
    assert!(repo
        .save_node_labels("node-missing", &labels)
        .expect_err("unknown node refused")
        .to_string()
        .contains("was not found"));

    repo.save_node_labels(&node.id, &NodeLabels::default())
        .expect("clear");
    assert!(repo.load_node_labels(&node.id).expect("cleared").is_empty());
    assert!(repo.list_node_labels().expect("map").is_empty());
}

#[test]
fn deleting_a_node_removes_its_labels_and_older_workspaces_gain_the_table() {
    let home = tempfile::tempdir().expect("workspace");
    let database = home.path().join("neonexus.db");
    let repo = Repository::open(&database).expect("open workspace");
    let node = repo
        .create_node(node_input("deleted", 32232))
        .expect("node");
    let labels = NodeLabels::parse("staging", "bob", "backup").expect("labels");
    repo.save_node_labels(&node.id, &labels).expect("save");
    repo.delete_node(&node.id).expect("delete node");
    assert!(
        repo.list_node_labels()
            .expect("labels after delete")
            .is_empty(),
        "node labels must not outlive their node"
    );

    let older = Repository::open(&database).expect("reopen workspace");
    drop(older);
    {
        let connection = rusqlite::Connection::open(&database).expect("raw connection");
        connection
            .execute_batch("DROP TABLE node_labels; PRAGMA user_version = 23;")
            .expect("downgrade schema fixture");
    }
    let upgraded = Repository::open(&database).expect("migrate workspace");
    let node = upgraded
        .create_node(node_input("migrated", 32332))
        .expect("node");
    upgraded
        .save_node_labels(&node.id, &labels)
        .expect("labels work after migration");
    assert_eq!(upgraded.load_node_labels(&node.id).expect("read"), labels);
}
