//! A workspace backup has to carry each node's identity watch list.
//!
//! Watches live in `identity_watches`, so an archive that omitted them restored
//! a workspace whose identity monitoring had silently stopped watching every
//! selected committee, validator or service identity.

use super::*;

use neo_nexus::repository::{RestoredIdentityWatch, RestoredNodeBundle, WorkspaceBackupRestore};

fn node_on(repo: &Repository, name: &str, offset: u16) -> NodeConfig {
    repo.create_node(NewNode {
        name: name.to_string(),
        node_type: NodeType::NeoGo,
        network: Network::Testnet,
        binary_path: PathBuf::from("/usr/local/bin/node"),
        args: Vec::new(),
        runtime_version: "latest".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 10_332 + offset * 10,
        p2p_port: 10_333 + offset * 10,
        ws_port: None,
    })
    .unwrap()
}

fn watch(duty: &str, fingerprint: &str) -> RestoredIdentityWatch {
    RestoredIdentityWatch {
        duty: duty.to_string(),
        fingerprint: fingerprint.to_string(),
    }
}

fn seed_watches(repo: &Repository, node: &NodeConfig, watches: Vec<RestoredIdentityWatch>) {
    let restore = WorkspaceBackupRestore {
        workspace_settings: Vec::new(),
        remote_servers: Vec::new(),
        runtime_catalog_profiles: Vec::new(),
        runtime_installations: Vec::new(),
        runtime_signer_profiles: Vec::new(),
        neo_wallet_profiles: Vec::new(),
        fast_sync_snapshots: Vec::new(),
        neofs_monitors: Vec::new(),
        n3_cache_sources: Vec::new(),
        nodes: vec![RestoredNodeBundle {
            node: node.clone(),
            plugins: Vec::new(),
            plugin_installations: Vec::new(),
            role: None,
            wallet_profile_id: None,
            signer_key: None,
            agent: None,
            skills: Vec::new(),
            demoted_skill_count: 0,
            labels: Default::default(),
            peers: Vec::new(),
            restart_hold: None,
            runtime_pin: None,
            inspection_source: None,
            identity_witness: None,
            identity_watches: watches,
        }],
        events: Vec::new(),
    };
    repo.restore_workspace_backup(&restore).unwrap();
}

#[test]
fn identity_watches_survive_a_backup_round_trip_and_are_counted() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let reader = node_on(&source, "reader", 0);
    let plain = node_on(&source, "plain", 1);
    let committee = "0123456789abcdef0123456789abcdef";
    let oracle = "fedcba9876543210fedcba9876543210";
    seed_watches(
        &source,
        &reader,
        vec![watch("committee", committee), watch("oracle", oracle)],
    );

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_003_000).unwrap();
    let exported = backup
        .nodes
        .iter()
        .find(|node| node.id == reader.id)
        .unwrap();
    assert_eq!(exported.identity_watches.len(), 2);
    assert_eq!(exported.identity_watches[0].duty, "committee");
    assert_eq!(exported.identity_watches[0].fingerprint, committee);

    let validation = WorkspaceBackupImporter::validate(&backup).unwrap();
    assert_eq!(validation.identity_watch_count, 2);
    assert!(validation.to_cli_text().contains("identity-watches: 2"));

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.identity_watch_count, 2);
    let restored = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_003_100).unwrap();
    let restored_reader = restored
        .nodes
        .iter()
        .find(|node| node.id == reader.id)
        .unwrap();
    let stored: Vec<(&str, &str)> = restored_reader
        .identity_watches
        .iter()
        .map(|watch| (watch.duty.as_str(), watch.fingerprint.as_str()))
        .collect();
    assert_eq!(stored, vec![("committee", committee), ("oracle", oracle)]);
    let restored_plain = restored
        .nodes
        .iter()
        .find(|node| node.id == plain.id)
        .unwrap();
    assert!(restored_plain.identity_watches.is_empty());
}

#[test]
fn a_legacy_archive_without_watches_validates_and_clears_overwritten_watches() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "reader", 0);
    seed_watches(
        &source,
        &node,
        vec![watch("committee", "0123456789abcdef0123456789abcdef")],
    );
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_003_200).unwrap();
    let mut value = serde_json::to_value(&backup).unwrap();
    for entry in value["nodes"].as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("identity_watches");
    }
    let legacy: WorkspaceBackup = serde_json::from_value(value).unwrap();
    let validation = WorkspaceBackupImporter::validate(&legacy).unwrap();
    assert_eq!(validation.identity_watch_count, 0);

    let imported = WorkspaceBackupImporter::import(&source, &legacy).unwrap();
    assert_eq!(imported.identity_watch_count, 0);
    let after = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_003_300).unwrap();
    let restored = after
        .nodes
        .iter()
        .find(|entry| entry.id == node.id)
        .unwrap();
    assert!(
        restored.identity_watches.is_empty(),
        "the overwritten node must follow the archive, not keep its old watches"
    );
}

#[test]
fn invalid_duplicate_or_over_limit_watches_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "reader", 0);
    seed_watches(
        &source,
        &node,
        vec![watch("committee", "0123456789abcdef0123456789abcdef")],
    );
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_003_400).unwrap();

    let mut unknown_duty = backup.clone();
    let entry = unknown_duty
        .nodes
        .iter_mut()
        .find(|entry| entry.id == node.id)
        .unwrap();
    entry.identity_watches[0].duty = "bogus".to_string();
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&unknown_duty).unwrap_err()
    );
    assert!(
        message.contains("invalid identity watch duty"),
        "an unknown duty must be refused: {message}"
    );

    let mut duplicate = backup.clone();
    let entry = duplicate
        .nodes
        .iter_mut()
        .find(|entry| entry.id == node.id)
        .unwrap();
    let repeated = entry.identity_watches[0].clone();
    entry.identity_watches.push(repeated);
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&duplicate).unwrap_err()
    );
    assert!(
        message.contains("duplicate identity watch"),
        "a duplicate watch must be refused: {message}"
    );

    let mut too_many = backup.clone();
    let entry = too_many
        .nodes
        .iter_mut()
        .find(|entry| entry.id == node.id)
        .unwrap();
    entry.identity_watches = (0..33)
        .map(|index| neo_nexus::backup::NodeIdentityWatchBackup {
            duty: "committee".to_string(),
            fingerprint: format!("{index:032x}"),
        })
        .collect();
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&too_many).unwrap_err()
    );
    assert!(
        message.contains("more than 32 identity watches"),
        "more than 32 watches must be refused: {message}"
    );
}
