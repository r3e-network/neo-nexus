use super::*;

#[test]
fn repository_persists_fast_sync_snapshot_manifest_and_cache_state() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let source = temp_dir.path().join("snapshot.acc");
    std::fs::write(&source, "cached bytes").unwrap();
    let (sha256, _) = sha256_file(&source).unwrap();

    let snapshot = repo
        .upsert_fast_sync_snapshot(NewFastSyncSnapshot {
            id: "neo-rs-testnet".to_string(),
            label: "Neo RS Testnet".to_string(),
            network: Network::Testnet,
            node_type: NodeType::NeoRs,
            source_path: source,
            source_url: Some("https://snapshots.example.com/neo-rs-testnet.acc".to_string()),
            download_file_name: Some("neo-rs-testnet.acc".to_string()),
            download_max_bytes: 1024 * 1024,
            expected_sha256: sha256.clone(),
        })
        .unwrap();
    let verification = FastSyncSnapshotManager::verify(&snapshot).unwrap();
    let cache = FastSyncSnapshotManager::cache(&snapshot, temp_dir.path().join("cache")).unwrap();

    repo.mark_fast_sync_snapshot_verified(&snapshot.id, &verification)
        .unwrap();
    repo.mark_fast_sync_snapshot_cached(&snapshot.id, &cache)
        .unwrap();

    let snapshots = repo.list_fast_sync_snapshots().unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].id, "neo-rs-testnet");
    assert_eq!(
        snapshots[0].source_url.as_deref(),
        Some("https://snapshots.example.com/neo-rs-testnet.acc")
    );
    assert_eq!(
        snapshots[0].download_file_name.as_deref(),
        Some("neo-rs-testnet.acc")
    );
    assert_eq!(snapshots[0].download_max_bytes, 1024 * 1024);
    assert_eq!(snapshots[0].expected_sha256, sha256);
    assert_eq!(
        snapshots[0].verified_sha256.as_deref(),
        Some(sha256.as_str())
    );
    assert_eq!(snapshots[0].cached_path.as_ref(), Some(&cache.path));
    assert_eq!(snapshots[0].bytes, Some(cache.bytes));
}

#[test]
fn repository_forgets_a_fast_sync_snapshot_without_touching_its_files() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let source = temp_dir.path().join("snapshot.acc");
    std::fs::write(&source, "cached bytes").unwrap();
    let (sha256, _) = sha256_file(&source).unwrap();
    let snapshot = repo
        .upsert_fast_sync_snapshot(NewFastSyncSnapshot {
            id: "forget-me".to_string(),
            label: "Forget Me".to_string(),
            network: Network::Testnet,
            node_type: NodeType::NeoRs,
            source_path: source.clone(),
            source_url: None,
            download_file_name: None,
            download_max_bytes: 1024 * 1024,
            expected_sha256: sha256,
        })
        .unwrap();
    let cache = FastSyncSnapshotManager::cache(&snapshot, temp_dir.path().join("cache")).unwrap();
    repo.mark_fast_sync_snapshot_cached(&snapshot.id, &cache)
        .unwrap();

    assert!(repo.delete_fast_sync_snapshot(&snapshot.id).unwrap());
    assert!(repo.list_fast_sync_snapshots().unwrap().is_empty());
    assert!(source.is_file(), "the source archive went with the record");
    assert!(cache.path.is_file(), "the cached copy went with the record");
    assert!(
        !repo.delete_fast_sync_snapshot(&snapshot.id).unwrap(),
        "a second delete reported removing a snapshot that was already gone"
    );
}

#[test]
fn snapshot_source_that_cannot_be_inspected_is_not_called_missing() {
    let snapshot = local_snapshot(
        "snapshot-uninspectable",
        NodeType::NeoRs,
        "snapshot\0.acc",
        &"a".repeat(64),
    );

    let error = FastSyncSnapshotManager::verify(&snapshot)
        .expect_err("a path with a NUL cannot be inspected");
    let message = error.to_string();
    assert!(message.contains("could not be inspected"), "{message}");
    assert!(!message.contains("was not found"), "{message}");
}

#[test]
fn cached_snapshot_path_that_cannot_be_inspected_is_not_called_missing() {
    let mut snapshot = local_snapshot(
        "snapshot-cached-uninspectable",
        NodeType::NeoRs,
        "snapshot.acc",
        &"a".repeat(64),
    );
    snapshot.cached_path = Some(PathBuf::from("cached\0.acc"));

    let error = FastSyncSnapshotManager::verify(&snapshot)
        .expect_err("a path with a NUL cannot be inspected");
    let message = error.to_string();
    assert!(message.contains("could not be inspected"), "{message}");
    assert!(!message.contains("no longer on disk"), "{message}");
}

#[test]
fn applying_a_cached_snapshot_that_cannot_be_inspected_is_not_called_missing() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-rs", NodeType::NeoRs);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let mut snapshot = local_snapshot(
        "snapshot-apply-uninspectable",
        NodeType::NeoRs,
        "snapshot.acc",
        &"a".repeat(64),
    );
    snapshot.cached_path = Some(PathBuf::from("cached\0.acc"));
    let data_dir = temp_dir
        .path()
        .join("nodes")
        .join(&node.id)
        .join("data/testnet");

    let error = FastSyncSnapshotManager::apply_to_node(&snapshot, &node, &data_dir)
        .expect_err("a path with a NUL cannot be inspected");
    let message = error.to_string();
    assert!(message.contains("could not be inspected"), "{message}");
    assert!(!message.contains("no longer on disk"), "{message}");
    assert!(!data_dir.exists(), "a refused apply must create nothing");
}
