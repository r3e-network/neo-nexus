use super::*;

#[path = "import/restore_assertions.rs"]
mod restore_assertions;
#[path = "import/source_workspace.rs"]
mod source_workspace;
#[path = "import/validation_assertions.rs"]
mod validation_assertions;

#[test]
fn workspace_backup_imports_nodes_safely_and_updates_existing_records() {
    let temp_dir = tempfile::tempdir().unwrap();
    let (backup, node_id) = source_workspace::backup_with_full_workspace(temp_dir.path());
    let target = Repository::open(temp_dir.path().join("target.db")).unwrap();

    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    restore_assertions::assert_first_import(&target, &imported, &node_id);

    let imported_again = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    restore_assertions::assert_second_import(&target, &imported_again);

    validation_assertions::assert_rejects_unsafe_backup_shapes(&target, &backup);
}

/// A workspace whose nodes have RPC disabled stores port zero on each of
/// them. Zero is the sentinel for "no RPC", not a port that can collide: the
/// archive the workspace exported has to pass the same validator that reads it
/// back, and two such nodes used to fail with a duplicate port report.
#[test]
fn an_archive_of_nodes_with_rpc_disabled_validates_and_restores() {
    let temp_dir = tempfile::tempdir().unwrap();
    let source = Repository::open(temp_dir.path().join("source.db")).unwrap();
    for (name, p2p_port) in [("relay one", 20333_u16), ("relay two", 30333_u16)] {
        source
            .create_node(NewNode {
                name: name.to_string(),
                node_type: NodeType::NeoGo,
                network: Network::Testnet,
                binary_path: PathBuf::from("/usr/local/bin/neo-go"),
                args: Vec::new(),
                runtime_version: "latest".to_string(),
                storage_engine: NodeType::NeoGo.default_storage_engine(),
                rpc_port: 0,
                p2p_port,
                ws_port: None,
            })
            .unwrap();
    }
    let backup = WorkspaceBackupExporter::snapshot(&source, "2.5.3-test", 1_800_000_000).unwrap();
    assert_eq!(backup.nodes.len(), 2);
    assert!(backup.nodes.iter().all(|node| node.rpc_port == 0));

    let validation = WorkspaceBackupImporter::validate(&backup)
        .expect("an archive of nodes with RPC disabled must pass its own validator");
    assert_eq!(validation.node_count, 2);

    let target = Repository::open(temp_dir.path().join("target.db")).unwrap();
    WorkspaceBackupImporter::import(&target, &backup).unwrap();
    let restored = target.list_nodes().unwrap();
    assert_eq!(restored.len(), 2);
    assert!(restored.iter().all(|node| node.rpc_port == 0));
}
