use super::*;

/// A single file is not a chain data directory. Applying one used to copy it
/// beside the node's own bookkeeping, where no client ever reads it, and report
/// an applied snapshot.
#[test]
fn a_snapshot_that_is_a_single_file_is_refused_and_writes_nothing() {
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

    let data_dir = temp_dir
        .path()
        .join("nodes")
        .join(&node.id)
        .join("data/testnet");

    let error = FastSyncSnapshotManager::apply_to_node(&snapshot, &node, &data_dir).unwrap_err();

    assert!(
        error.to_string().contains("single file"),
        "unexpected error: {error}"
    );
    assert!(
        !data_dir.exists(),
        "a refused apply must not create the node data directory"
    );
    assert_eq!(
        neo_nexus::snapshots::snapshot_apply_mode(&snapshot),
        SnapshotImportMode::RawFile
    );
}

/// The node is checked before the archive is opened, and opening one takes
/// minutes. A node started in that window would read a chain data directory
/// that is about to be rewritten underneath it, and the apply would still
/// report success — so the question is asked again immediately before the
/// publish, and a refusal there writes nothing.
#[test]
fn a_node_started_while_the_archive_is_unpacked_is_not_written_to(
) -> Result<(), Box<dyn std::error::Error>> {
    let temp_dir = tempfile::tempdir()?;
    let source = temp_dir.path().join("neo-rs-testnet.tar.gz");
    write_tar_gzip_snapshot(&source, &[("chain/CURRENT", b"manifest pointer")]);
    let (sha256, package_bytes) = sha256_file(&source)?;
    let repo = Repository::open(temp_dir.path().join("neonexus.db"))?;
    let node_id = create_node(&repo, "neo-rs", NodeType::NeoRs);
    let node = repo
        .list_nodes()?
        .into_iter()
        .find(|node| node.id == node_id)
        .ok_or("missing created node")?;
    let cache = FastSyncSnapshotManager::cache(
        &local_snapshot("neo-rs-targz", NodeType::NeoRs, source.clone(), &sha256),
        temp_dir.path().join("cache"),
    )?;
    let snapshot = FastSyncSnapshot {
        cached_path: Some(cache.path),
        verified_sha256: Some(sha256.clone()),
        verified_at_unix: Some(cache.cached_at_unix),
        bytes: Some(package_bytes),
        download_file_name: Some("neo-rs-testnet.tar.gz".to_string()),
        ..local_snapshot("neo-rs-targz", NodeType::NeoRs, source, &sha256)
    };
    let data_dir = temp_dir
        .path()
        .join("nodes")
        .join(&node.id)
        .join("data/testnet");

    let error =
        FastSyncSnapshotManager::apply_to_node_guarded(&snapshot, &node, &data_dir, &|| {
            anyhow::bail!("node 'neo-rs' was started while the snapshot was being prepared")
        })
        .err()
        .ok_or("expected the apply to be refused")?;

    assert!(
        error.to_string().contains("was started while"),
        "unexpected error: {error}"
    );
    assert!(
        !data_dir.join("chain").exists(),
        "nothing from the archive may land in the node's chain data directory"
    );
    Ok(())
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

/// A node that runs on a config file NeoNexus did not write keeps its chain
/// data wherever that file says. Applying an archive into the managed path
/// would write where the node never reads, and still report success.
#[test]
fn snapshot_apply_refuses_a_node_whose_data_directory_is_unknown(
) -> Result<(), Box<dyn std::error::Error>> {
    let temp_dir = tempfile::tempdir()?;
    let source = temp_dir.path().join("chain.acc");
    std::fs::write(&source, "node data package")?;
    let (sha256, bytes) = sha256_file(&source)?;
    let repo = Repository::open(temp_dir.path().join("neonexus.db"))?;
    let node_id = create_node(&repo, "neo-rs-operator-config", NodeType::NeoRs);
    let mut node = repo
        .list_nodes()?
        .into_iter()
        .find(|node| node.id == node_id)
        .ok_or("missing created node")?;
    node.args = vec!["--config".to_string(), "operator.toml".to_string()];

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

    let data_dir = temp_dir
        .path()
        .join("nodes")
        .join(&node.id)
        .join("data/testnet");
    let err = FastSyncSnapshotManager::apply_to_node(&snapshot, &node, &data_dir)
        .err()
        .ok_or("expected the apply to be refused")?;
    assert!(
        err.to_string().contains("did not write"),
        "unexpected error: {err}"
    );
    assert!(
        !data_dir.exists(),
        "a refused apply must not create the managed data directory"
    );

    assert!(!neo_nexus::snapshots::node_data_dir_is_known(&node));
    let mut managed = node.clone();
    managed.args.clear();
    assert!(neo_nexus::snapshots::node_data_dir_is_known(&managed));
    // Neo X decides the directory from the flag, whatever its config file says.
    node.node_type = NodeType::NeoXGeth;
    node.args = vec![
        "--config".to_string(),
        "operator.toml".to_string(),
        "--datadir".to_string(),
        "chain".to_string(),
    ];
    assert!(neo_nexus::snapshots::node_data_dir_is_known(&node));
    Ok(())
}
