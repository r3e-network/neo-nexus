use super::*;

#[test]
fn persists_rpc_health_records_and_deletes_with_node() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repository = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node = repository
        .create_node(NewNode {
            name: "rpc node".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: "/usr/local/bin/neo-node".into(),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 10332,
            p2p_port: 10333,
            ws_port: None,
        })
        .unwrap();

    let first = RpcHealthReport {
        endpoint: "http://127.0.0.1:10332".to_string(),
        status: RpcHealthStatus::Unreachable,
        version: None,
        block_count: None,
        methods: Vec::new(),
    };
    repository
        .record_rpc_health_at(&node, &first, 1_800_000_001)
        .unwrap();
    let second = RpcHealthReport {
        endpoint: "http://127.0.0.1:10332".to_string(),
        status: RpcHealthStatus::Healthy,
        version: Some("neo-rs-test".to_string()),
        block_count: Some(42),
        methods: Vec::new(),
    };
    let persisted = repository
        .record_rpc_health_at(&node, &second, 1_800_000_002)
        .unwrap();

    assert_eq!(persisted.status, RpcHealthStatus::Healthy);
    assert_eq!(persisted.block_count, Some(42));
    assert!(persisted.message.contains("neo-rs-test"));

    let latest = repository.latest_rpc_health(&node.id).unwrap().unwrap();
    assert_eq!(latest.id, persisted.id);
    let history = repository.list_rpc_health(&node.id, 10).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].status, RpcHealthStatus::Healthy);
    assert_eq!(history[1].status, RpcHealthStatus::Unreachable);

    repository.delete_node(&node.id).unwrap();

    assert!(repository.latest_rpc_health(&node.id).unwrap().is_none());
    assert!(repository.list_rpc_health(&node.id, 10).unwrap().is_empty());
}

#[test]
fn prunes_rpc_health_history_per_node() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repository = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let first_node = repository
        .create_node(NewNode {
            name: "rpc primary".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: "/usr/local/bin/neo-node".into(),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 10332,
            p2p_port: 10333,
            ws_port: None,
        })
        .unwrap();
    let second_node = repository
        .create_node(NewNode {
            name: "rpc standby".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: "/usr/local/bin/neo-node".into(),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 10342,
            p2p_port: 10343,
            ws_port: None,
        })
        .unwrap();

    for index in 0..4 {
        let report = RpcHealthReport {
            endpoint: "http://127.0.0.1:10332".to_string(),
            status: if index % 2 == 0 {
                RpcHealthStatus::Healthy
            } else {
                RpcHealthStatus::Degraded
            },
            version: Some(format!("primary-{index}")),
            block_count: Some(100 + index),
            methods: Vec::new(),
        };
        repository
            .record_rpc_health_at(&first_node, &report, 1_800_000_100 + index)
            .unwrap();
    }
    for index in 0..3 {
        let report = RpcHealthReport {
            endpoint: "http://127.0.0.1:10342".to_string(),
            status: RpcHealthStatus::Unreachable,
            version: None,
            block_count: None,
            methods: Vec::new(),
        };
        repository
            .record_rpc_health_at(&second_node, &report, 1_800_000_200 + index)
            .unwrap();
    }

    let removed = repository.prune_rpc_health_keep_recent_per_node(2).unwrap();
    let first_history = repository.list_rpc_health(&first_node.id, 10).unwrap();
    let second_history = repository.list_rpc_health(&second_node.id, 10).unwrap();

    assert_eq!(removed, 3);
    assert_eq!(first_history.len(), 2);
    assert_eq!(first_history[0].checked_at_unix, 1_800_000_103);
    assert_eq!(first_history[1].checked_at_unix, 1_800_000_102);
    assert_eq!(second_history.len(), 2);
    assert_eq!(second_history[0].checked_at_unix, 1_800_000_202);
    assert_eq!(second_history[1].checked_at_unix, 1_800_000_201);
}

#[test]
fn lists_the_latest_rpc_probe_for_each_node_in_one_read() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repository = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let report = |status, block_count| RpcHealthReport {
        endpoint: "http://127.0.0.1:10332".to_string(),
        status,
        version: Some("neo-rs-test".to_string()),
        block_count,
        methods: Vec::new(),
    };
    let first = repository
        .create_node(NewNode {
            name: "rpc first".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: "/usr/local/bin/neo-node".into(),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 10332,
            p2p_port: 10333,
            ws_port: None,
        })
        .unwrap();
    let second = repository
        .create_node(NewNode {
            name: "rpc second".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: "/usr/local/bin/neo-node".into(),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 10342,
            p2p_port: 10343,
            ws_port: None,
        })
        .unwrap();
    let idle = repository
        .create_node(NewNode {
            name: "rpc idle".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: "/usr/local/bin/neo-node".into(),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 10352,
            p2p_port: 10353,
            ws_port: None,
        })
        .unwrap();
    repository
        .record_rpc_health_at(
            &first,
            &report(RpcHealthStatus::Unreachable, None),
            1_800_000_001,
        )
        .unwrap();
    repository
        .record_rpc_health_at(
            &first,
            &report(RpcHealthStatus::Unreachable, None),
            1_800_000_003,
        )
        .unwrap();
    let newest = repository
        .record_rpc_health_at(
            &first,
            &report(RpcHealthStatus::Healthy, Some(7)),
            1_800_000_003,
        )
        .unwrap();
    repository
        .record_rpc_health_at(
            &second,
            &report(RpcHealthStatus::Degraded, None),
            1_800_000_002,
        )
        .unwrap();

    let latest = repository.list_latest_rpc_health().unwrap();
    assert_eq!(latest.len(), 2);
    let first_latest = latest.get(&first.id).unwrap();
    assert_eq!(first_latest.id, newest.id);
    assert_eq!(first_latest.status, RpcHealthStatus::Healthy);
    assert_eq!(
        latest.get(&second.id).unwrap().status,
        RpcHealthStatus::Degraded
    );
    assert!(!latest.contains_key(&idle.id));

    // A departed node's history still belongs in this inventory, while older
    // malformed rows must not mask a newer valid reading at the same time.
    let db = rusqlite::Connection::open(temp_dir.path().join("neonexus.db")).unwrap();
    db.execute(
        "UPDATE rpc_health_checks SET node_id='departed' WHERE node_id=?1",
        [&second.id],
    )
    .unwrap();
    db.execute(
        "UPDATE rpc_health_checks SET status='invalid' WHERE node_id=?1 AND id<>?2",
        rusqlite::params![first.id, newest.id],
    )
    .unwrap();
    let latest = repository.list_latest_rpc_health().unwrap();
    assert_eq!(latest.len(), 2);
    assert_eq!(latest[&first.id].id, newest.id);
    assert_eq!(latest["departed"].status, RpcHealthStatus::Degraded);
    db.execute(
        "UPDATE rpc_health_checks SET status='invalid' WHERE id=?1",
        [newest.id],
    )
    .unwrap();
    assert!(repository.list_latest_rpc_health().is_err());
}
