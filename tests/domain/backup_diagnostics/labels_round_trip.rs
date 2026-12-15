//! A workspace backup has to bring back the grouping labels an operator
//! assigned.
//!
//! Labels live in their own table, so carrying the node row alone restored a
//! fleet whose instance list had lost every environment, owner and tag while
//! the import summary reported the nodes as fully restored.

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
fn grouping_labels_survive_a_backup_round_trip_and_are_counted() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let labelled = node_on(&source, "labelled", 0);
    let plain = node_on(&source, "plain", 1);
    let labels = NodeLabels::parse("production", "ops-team", "primary, eu-west").unwrap();
    source.save_node_labels(&labelled, &labels).unwrap();

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_000).unwrap();
    let exported = backup
        .nodes
        .iter()
        .find(|node| node.id == labelled)
        .unwrap();
    assert_eq!(exported.labels.environment, "production");
    assert_eq!(exported.labels.owner, "ops-team");
    assert_eq!(exported.labels.tags, vec!["primary", "eu-west"]);

    let validation = WorkspaceBackupImporter::validate(&backup).unwrap();
    assert_eq!(validation.label_count, 1);
    assert!(validation.to_cli_text().contains("grouped-labels: 1"));

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.label_count, 1);
    assert_eq!(target.load_node_labels(&labelled).unwrap(), labels);
    assert!(
        target.load_node_labels(&plain).unwrap().is_empty(),
        "a node the archive did not label must not come back labelled"
    );
}

/// An archive without the field is a legacy archive, not a malformed one: it
/// restores the node and leaves it unlabelled.
#[test]
fn an_archive_written_before_labels_existed_still_validates() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "legacy", 0);
    source
        .save_node_labels(&node, &NodeLabels::parse("staging", "", "old").unwrap())
        .unwrap();
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_000).unwrap();
    let mut value = serde_json::to_value(&backup).unwrap();
    for node in value["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("labels");
    }
    let legacy: WorkspaceBackup = serde_json::from_value(value).unwrap();
    let validation = WorkspaceBackupImporter::validate(&legacy).unwrap();
    assert_eq!(validation.label_count, 0);

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &legacy).unwrap();
    assert_eq!(imported.label_count, 0);
    assert!(target.load_node_labels(&node).unwrap().is_empty());
}

/// An archive that carries a label the form would refuse is refused by the
/// validator with the node named, not written past the label limits.
#[test]
fn an_archive_carrying_an_invalid_label_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    node_on(&source, "labelled", 0);
    let mut backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_000).unwrap();
    backup.nodes[0].labels.tags = vec!["not a tag".to_string()];

    let error = WorkspaceBackupImporter::validate(&backup).unwrap_err();
    let message = format!("{error:#}");
    assert!(
        message.contains("invalid grouping labels"),
        "the refusal must say the labels are invalid: {message}"
    );
    assert!(
        message.contains("tags may contain"),
        "the refusal must carry the reason: {message}"
    );
}

/// A restore of an archive with no labels for a node removes labels the node
/// carried before; the archive is the complete state of the nodes it names.
#[test]
fn a_restore_without_labels_clears_the_overwritten_nodes_labels() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let node = node_on(&source, "labelled", 0);
    source
        .save_node_labels(&node, &NodeLabels::parse("production", "ops", "a").unwrap())
        .unwrap();
    let mut backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_000).unwrap();
    backup.nodes[0].labels = Default::default();

    let imported = WorkspaceBackupImporter::import(&source, &backup).unwrap();
    assert_eq!(imported.label_count, 0);
    assert!(source.load_node_labels(&node).unwrap().is_empty());
}
