//! A workspace backup has to carry a node's runtime pin.
//!
//! The pin excludes a node from scheduled upgrades. It lives in
//! `node_runtime_pins`, so an archive that omitted it restored a pinned node
//! eligible for the next upgrade wave while the summary reported the node
//! fully restored — the opposite of the operator's decision.

use super::*;

use neo_nexus::repository::{RestoredNodeBundle, WorkspaceBackupRestore};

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

fn pin(repo: &Repository, node: &NodeConfig, reason: &str, at_unix: u64) {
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
            runtime_pin: Some((reason.to_string(), at_unix)),
            inspection_source: None,
            identity_witness: None,
            identity_watches: Vec::new(),
        }],
        events: Vec::new(),
    };
    repo.restore_workspace_backup(&restore).unwrap();
}

#[test]
fn runtime_pins_survive_a_backup_round_trip_and_are_counted() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let pinned = node_on(&source, "pinned", 0);
    let free = node_on(&source, "free", 1);
    pin(&source, &pinned, "operator", 1_800_000_123);

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_200).unwrap();
    let exported = backup
        .nodes
        .iter()
        .find(|node| node.id == pinned.id)
        .unwrap();
    let stored = exported.runtime_pin.as_ref().unwrap();
    assert_eq!(stored.reason, "operator");
    assert_eq!(stored.at_unix, 1_800_000_123);

    let validation = WorkspaceBackupImporter::validate(&backup).unwrap();
    assert_eq!(validation.runtime_pin_count, 1);
    assert!(validation.to_cli_text().contains("pinned-versions: 1"));

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.runtime_pin_count, 1);
    let restored = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_000_300).unwrap();
    let restored_pin = restored
        .nodes
        .iter()
        .find(|node| node.id == pinned.id)
        .unwrap()
        .runtime_pin
        .as_ref()
        .expect("the restored node must stay pinned");
    assert_eq!(restored_pin.reason, "operator");
    assert_eq!(restored_pin.at_unix, 1_800_000_123);
    let restored_free = restored
        .nodes
        .iter()
        .find(|node| node.id == free.id)
        .unwrap();
    assert!(
        restored_free.runtime_pin.is_none(),
        "a node the archive did not pin must not come back pinned"
    );
}

/// An archive written before the field existed still validates, and restoring
/// an archive without a pin clears the pin the overwritten node carried.
#[test]
fn an_archive_without_a_pin_validates_and_clears_the_overwritten_pin() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "pinned", 0);
    pin(&source, &node, "rollback", 1_800_000_400);
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_500).unwrap();
    assert!(
        backup.nodes[0].runtime_pin.is_some(),
        "the source node must start pinned for the clearing assertion to mean anything"
    );
    let mut value = serde_json::to_value(&backup).unwrap();
    for node in value["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("runtime_pin");
    }
    let legacy: WorkspaceBackup = serde_json::from_value(value).unwrap();
    let validation = WorkspaceBackupImporter::validate(&legacy).unwrap();
    assert_eq!(validation.runtime_pin_count, 0);

    let imported = WorkspaceBackupImporter::import(&source, &legacy).unwrap();
    assert_eq!(imported.runtime_pin_count, 0);
    let after = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_600).unwrap();
    assert!(
        after.nodes[0].runtime_pin.is_none(),
        "the overwritten node must follow the archive, not keep its old pin"
    );
}
