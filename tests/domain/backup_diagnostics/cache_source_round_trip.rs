//! A workspace backup has to carry each network's automatic N3 block-cache
//! source policy.
//!
//! The policy lives in `n3_cache_sources`, so an archive that omitted it
//! restored a workspace whose automatic caching had silently stopped while the
//! summary reported everything restored.

use super::*;

use neo_nexus::repository::{RestoredN3CacheSource, WorkspaceBackupRestore};

fn node_on(repo: &Repository, name: &str, offset: u16, node_type: NodeType) -> NodeConfig {
    repo.create_node(NewNode {
        name: name.to_string(),
        node_type,
        network: Network::Testnet,
        binary_path: PathBuf::from("/usr/local/bin/node"),
        args: Vec::new(),
        runtime_version: "latest".to_string(),
        storage_engine: node_type.default_storage_engine(),
        rpc_port: 10_332 + offset * 20,
        p2p_port: 10_333 + offset * 20,
        ws_port: None,
    })
    .unwrap()
}

fn cache_source(magic: u32, node_id: &str, max_mib: u32) -> RestoredN3CacheSource {
    RestoredN3CacheSource {
        magic,
        node_id: node_id.to_string(),
        max_mib,
    }
}

fn seed_sources(repo: &Repository, sources: Vec<RestoredN3CacheSource>) {
    let restore = WorkspaceBackupRestore {
        workspace_settings: Vec::new(),
        remote_servers: Vec::new(),
        runtime_catalog_profiles: Vec::new(),
        runtime_installations: Vec::new(),
        runtime_signer_profiles: Vec::new(),
        neo_wallet_profiles: Vec::new(),
        fast_sync_snapshots: Vec::new(),
        neofs_monitors: Vec::new(),
        n3_cache_sources: sources,
        nodes: Vec::new(),
        events: Vec::new(),
    };
    repo.restore_workspace_backup(&restore).unwrap();
}

#[test]
fn automatic_cache_sources_survive_a_backup_round_trip_and_are_counted() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "source-node", 0, NodeType::NeoGo);
    seed_sources(&source, vec![cache_source(1_234_567, &node.id, 512)]);

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_002_000).unwrap();
    assert_eq!(backup.n3_cache_sources.len(), 1);
    assert_eq!(backup.n3_cache_sources[0].magic, 1_234_567);
    assert_eq!(backup.n3_cache_sources[0].node_id, node.id);
    assert_eq!(backup.n3_cache_sources[0].max_mib, 512);

    let validation = WorkspaceBackupImporter::validate(&backup).unwrap();
    assert_eq!(validation.n3_cache_source_count, 1);
    assert!(validation.to_cli_text().contains("auto-cache-sources: 1"));

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.n3_cache_source_count, 1);
    let restored = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_002_100).unwrap();
    assert_eq!(restored.n3_cache_sources.len(), 1);
    assert_eq!(restored.n3_cache_sources[0].magic, 1_234_567);
    assert_eq!(restored.n3_cache_sources[0].node_id, node.id);
    assert_eq!(restored.n3_cache_sources[0].max_mib, 512);
}

#[test]
fn malformed_duplicate_or_unknown_cache_sources_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "source-node", 0, NodeType::NeoGo);
    let other = node_on(&source, "neox-node", 1, NodeType::NeoXGeth);
    seed_sources(&source, vec![cache_source(1_234_567, &node.id, 512)]);
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_002_200).unwrap();

    let mut invalid = backup.clone();
    invalid.n3_cache_sources[0].max_mib = 0;
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&invalid).unwrap_err()
    );
    assert!(
        message.contains("outside 1..=65536 MiB"),
        "an out-of-range limit must be refused: {message}"
    );

    let mut unknown = backup.clone();
    unknown.n3_cache_sources[0].node_id = "node-missing".to_string();
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&unknown).unwrap_err()
    );
    assert!(
        message.contains("is not a node in this archive"),
        "an unknown source node must be refused: {message}"
    );

    let mut duplicate_magic = backup.clone();
    duplicate_magic
        .n3_cache_sources
        .push(neo_nexus::backup::N3CacheSourceBackup {
            magic: 1_234_567,
            node_id: node.id.clone(),
            max_mib: 256,
        });
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&duplicate_magic).unwrap_err()
    );
    assert!(
        message.contains("duplicate automatic cache source network"),
        "a duplicated network must be refused: {message}"
    );

    let mut duplicate_node = backup.clone();
    duplicate_node
        .n3_cache_sources
        .push(neo_nexus::backup::N3CacheSourceBackup {
            magic: 1_234_568,
            node_id: node.id.clone(),
            max_mib: 512,
        });
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&duplicate_node).unwrap_err()
    );
    assert!(
        message.contains("as the automatic cache source for two networks"),
        "one node serving two networks must be refused: {message}"
    );

    let mut wrong_family = backup.clone();
    wrong_family.n3_cache_sources[0].node_id = other.id;
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&wrong_family).unwrap_err()
    );
    assert!(
        message.contains("is not a Neo N3 node"),
        "a non-N3 source node must be refused: {message}"
    );
}

/// A legacy archive without the field still validates and leaves the target
/// sources alone; an archive source that reuses a node a kept network already
/// depends on is refused before any row is written.
#[test]
fn legacy_archives_keep_target_sources_and_a_kept_node_conflict_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "source-node", 0, NodeType::NeoGo);
    seed_sources(&source, vec![cache_source(1_234_567, &node.id, 512)]);
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_002_300).unwrap();
    let mut value = serde_json::to_value(&backup).unwrap();
    value.as_object_mut().unwrap().remove("n3_cache_sources");
    let legacy: WorkspaceBackup = serde_json::from_value(value).unwrap();
    let validation = WorkspaceBackupImporter::validate(&legacy).unwrap();
    assert_eq!(validation.n3_cache_source_count, 0);

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let kept = node_on(&target, "kept-node", 2, NodeType::NeoGo);
    seed_sources(&target, vec![cache_source(2_345_678, &kept.id, 256)]);
    let imported = WorkspaceBackupImporter::import(&target, &legacy).unwrap();
    assert_eq!(imported.n3_cache_source_count, 0);
    let after = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_002_400).unwrap();
    assert_eq!(after.n3_cache_sources.len(), 1);
    assert_eq!(after.n3_cache_sources[0].magic, 2_345_678);
    assert_eq!(after.n3_cache_sources[0].node_id, kept.id);

    let conflict = WorkspaceBackupRestore {
        workspace_settings: Vec::new(),
        remote_servers: Vec::new(),
        runtime_catalog_profiles: Vec::new(),
        runtime_installations: Vec::new(),
        runtime_signer_profiles: Vec::new(),
        neo_wallet_profiles: Vec::new(),
        fast_sync_snapshots: Vec::new(),
        neofs_monitors: Vec::new(),
        n3_cache_sources: vec![cache_source(3_456_789, &kept.id, 512)],
        nodes: Vec::new(),
        events: Vec::new(),
    };
    let error = target.restore_workspace_backup(&conflict).unwrap_err();
    let message = format!("{error:#}");
    assert!(
        message.contains("conflicts with workspace network 2345678"),
        "the refusal must name the kept network using that node: {message}"
    );
    let after = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_002_500).unwrap();
    assert_eq!(after.n3_cache_sources.len(), 1);
    assert_eq!(after.n3_cache_sources[0].magic, 2_345_678);
}
