//! A workspace backup has to carry a node's restart hold.
//!
//! The hold is the operator's per-node exemption from automatic restart, kept
//! in its own table. An archive that omitted it brought a held node back
//! eligible for the watchdog while the summary reported the node fully
//! restored — the opposite of the decision the operator had recorded.

use super::*;

use neo_nexus::types::NodeLabels;

fn node_on(repo: &Repository, name: &str, offset: u16) -> String {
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
    .id
}

#[test]
fn restart_holds_survive_a_backup_round_trip_and_are_counted() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let held = node_on(&source, "held", 0);
    let free = node_on(&source, "free", 1);
    source
        .hold_node_restarts(&held, "rolling key rotation", 1_800_000_123)
        .unwrap();

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_200).unwrap();
    let exported = backup.nodes.iter().find(|node| node.id == held).unwrap();
    let hold = exported.restart_hold.as_ref().unwrap();
    assert_eq!(hold.held_at_unix, 1_800_000_123);
    assert_eq!(hold.reason, "rolling key rotation");

    let validation = WorkspaceBackupImporter::validate(&backup).unwrap();
    assert_eq!(validation.restart_hold_count, 1);
    assert!(validation.to_cli_text().contains("restart-holds: 1"));

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.restart_hold_count, 1);
    assert_eq!(
        target.node_restart_hold(&held).unwrap(),
        Some((1_800_000_123, "rolling key rotation".to_string()))
    );
    assert_eq!(
        target.node_restart_hold(&free).unwrap(),
        None,
        "a node the archive did not hold must not come back held"
    );
}

/// An archive without the field is a legacy archive, not a malformed one, and
/// restoring an archive with no hold releases the hold the overwritten node
/// carried.
#[test]
fn an_archive_without_a_restart_hold_validates_and_clears_the_overwritten_hold() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "held", 0);
    source
        .hold_node_restarts(&node, "inspecting", 1_800_000_300)
        .unwrap();
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_400).unwrap();
    let mut value = serde_json::to_value(&backup).unwrap();
    for node in value["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("restart_hold");
    }
    let legacy: WorkspaceBackup = serde_json::from_value(value).unwrap();
    let validation = WorkspaceBackupImporter::validate(&legacy).unwrap();
    assert_eq!(validation.restart_hold_count, 0);

    let imported = WorkspaceBackupImporter::import(&source, &legacy).unwrap();
    assert_eq!(imported.restart_hold_count, 0);
    assert_eq!(
        source.node_restart_hold(&node).unwrap(),
        None,
        "the overwritten node must follow the archive, not keep its old hold"
    );
}

/// Labels and holds are independent node-level records; restoring one must
/// not disturb the other.
#[test]
fn labels_and_restart_holds_round_trip_together() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "both", 0);
    source
        .save_node_labels(
            &node,
            &NodeLabels::parse("production", "ops", "primary").unwrap(),
        )
        .unwrap();
    source
        .hold_node_restarts(&node, "awaiting maintenance", 1_800_000_500)
        .unwrap();

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_600).unwrap();
    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.label_count, 1);
    assert_eq!(imported.restart_hold_count, 1);
    assert_eq!(
        target.load_node_labels(&node).unwrap(),
        NodeLabels::parse("production", "ops", "primary").unwrap()
    );
    assert_eq!(
        target.node_restart_hold(&node).unwrap(),
        Some((1_800_000_500, "awaiting maintenance".to_string()))
    );
}
