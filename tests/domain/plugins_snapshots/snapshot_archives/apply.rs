use super::*;

#[test]
fn fast_sync_snapshot_manager_applies_cached_snapshot_to_node_data_dir() {
    let temp_dir = tempfile::tempdir().unwrap();
    let source = temp_dir.path().join("chain.acc");
    std::fs::write(&source, "node data package").unwrap();
    let (sha256, bytes) = sha256_file(&source).unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-rs", NodeType::NeoRs);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let cache = FastSyncSnapshotManager::cache(
        &local_snapshot("testnet-rocksdb", NodeType::NeoRs, source.clone(), &sha256),
        temp_dir.path().join("cache"),
    )
    .unwrap();
    let snapshot = FastSyncSnapshot {
        cached_path: Some(cache.path),
        verified_sha256: Some(sha256.clone()),
        verified_at_unix: Some(cache.cached_at_unix),
        bytes: Some(bytes),
        ..local_snapshot("testnet-rocksdb", NodeType::NeoRs, source, &sha256)
    };

    let application = FastSyncSnapshotManager::apply_to_node(
        &snapshot,
        &node,
        temp_dir
            .path()
            .join("nodes")
            .join(&node.id)
            .join("data/testnet"),
    )
    .unwrap();

    assert_eq!(application.sha256, sha256);
    assert_eq!(application.bytes, bytes);
    assert_eq!(application.import_mode, SnapshotImportMode::RawFile);
    assert_eq!(application.imported_files, 1);
    assert_eq!(application.expanded_bytes, bytes);
    assert_eq!(
        std::fs::read_to_string(&application.snapshot_path).unwrap(),
        "node data package"
    );
    let manifest = std::fs::read_to_string(&application.manifest_path).unwrap();
    assert!(manifest.contains("\"snapshot_id\": \"testnet-rocksdb\""));
    assert!(manifest.contains(&node.id));
}

#[test]
fn snapshot_apply_rejects_running_node_and_resolves_per_runtime_data_dirs(
) -> Result<(), Box<dyn std::error::Error>> {
    let temp_dir = tempfile::tempdir()?;
    let source = temp_dir.path().join("chain.acc");
    std::fs::write(&source, "node data package")?;
    let (sha256, bytes) = sha256_file(&source)?;
    let repo = Repository::open(temp_dir.path().join("neonexus.db"))?;
    let node_id = create_node(&repo, "neo-rs-running", NodeType::NeoRs);
    let mut running_node = repo
        .list_nodes()?
        .into_iter()
        .find(|n| n.id == node_id)
        .ok_or("missing created node")?;
    running_node.status = NodeStatus::Running;

    let cache = FastSyncSnapshotManager::cache(
        &local_snapshot("testnet-rocksdb", NodeType::NeoRs, source.clone(), &sha256),
        temp_dir.path().join("cache"),
    )?;
    let snapshot = FastSyncSnapshot {
        cached_path: Some(cache.path),
        verified_sha256: Some(sha256.clone()),
        verified_at_unix: Some(cache.cached_at_unix),
        bytes: Some(bytes),
        ..local_snapshot("testnet-rocksdb", NodeType::NeoRs, source, &sha256)
    };

    let err = FastSyncSnapshotManager::apply_to_node(
        &snapshot,
        &running_node,
        temp_dir.path().join("nodes").join(&running_node.id),
    )
    .err()
    .ok_or("expected running node snapshot apply to fail")?;
    assert!(
        err.to_string().contains("Stop") || err.to_string().contains("running"),
        "unexpected error: {err}"
    );

    let ws = Path::new("/tmp/ws/nodes/n1");
    let mut check_dir = running_node.clone();
    check_dir.network = Network::Testnet;
    assert_eq!(
        neo_nexus::snapshots::resolve_node_data_dir(&check_dir, ws),
        ws.join("data/testnet")
    );
    check_dir.node_type = NodeType::NeoGo;
    assert_eq!(
        neo_nexus::snapshots::resolve_node_data_dir(&check_dir, ws),
        ws.join("data/testnet")
    );
    check_dir.node_type = NodeType::NeoXGeth;
    assert_eq!(
        neo_nexus::snapshots::resolve_node_data_dir(&check_dir, ws),
        ws.join("data")
    );
    check_dir.node_type = NodeType::NeoCli;
    assert_eq!(
        neo_nexus::snapshots::resolve_node_data_dir(&check_dir, ws),
        ws.join("Data_LevelDB_894710606")
    );
    Ok(())
}
