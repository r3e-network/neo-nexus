//! A workspace backup has to carry each node's inspection source and identity
//! witness.
//!
//! Both bindings live in their own tables, so an archive that omitted them
//! restored a workspace whose identity checks had silently fallen back to
//! trusting the node's own RPC while the summary reported everything restored.

use super::*;

use neo_nexus::repository::{RestoredIdentityBinding, RestoredNodeBundle, WorkspaceBackupRestore};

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

fn binding(source_id: &str) -> RestoredIdentityBinding {
    RestoredIdentityBinding {
        source_id: source_id.to_string(),
        magic: 1_234_567,
        genesis: "0xabc123".to_string(),
        generation: "gen-1".to_string(),
    }
}

fn bind(
    repo: &Repository,
    node: &NodeConfig,
    inspection_source: Option<RestoredIdentityBinding>,
    identity_witness: Option<RestoredIdentityBinding>,
) {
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
            inspection_source,
            identity_witness,
            identity_watches: Vec::new(),
        }],
        events: Vec::new(),
    };
    repo.restore_workspace_backup(&restore).unwrap();
}

#[test]
fn inspection_sources_and_identity_witnesses_survive_a_backup_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let reader = node_on(&source, "reader", 0);
    let inspection = node_on(&source, "inspection", 1);
    let witness = node_on(&source, "witness", 2);
    bind(
        &source,
        &reader,
        Some(binding(&inspection.id)),
        Some(binding(&witness.id)),
    );

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_001_400).unwrap();
    let exported = backup
        .nodes
        .iter()
        .find(|node| node.id == reader.id)
        .unwrap();
    assert_eq!(
        exported.inspection_source.as_ref().unwrap().source_id,
        inspection.id
    );
    assert_eq!(
        exported.identity_witness.as_ref().unwrap().source_id,
        witness.id
    );
    assert_eq!(
        exported.inspection_source.as_ref().unwrap().generation,
        "gen-1"
    );

    let validation = WorkspaceBackupImporter::validate(&backup).unwrap();
    assert_eq!(validation.inspection_source_count, 1);
    assert_eq!(validation.identity_witness_count, 1);
    let text = validation.to_cli_text();
    assert!(text.contains("inspection-sources: 1"));
    assert!(text.contains("identity-witnesses: 1"));

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.inspection_source_count, 1);
    assert_eq!(imported.identity_witness_count, 1);
    let restored = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_001_500).unwrap();
    let reader_restored = restored
        .nodes
        .iter()
        .find(|node| node.id == reader.id)
        .unwrap();
    let stored_inspection = reader_restored.inspection_source.as_ref().unwrap();
    assert_eq!(stored_inspection.source_id, inspection.id);
    assert_eq!(stored_inspection.magic, 1_234_567);
    assert_eq!(stored_inspection.genesis, "0xabc123");
    assert_eq!(stored_inspection.generation, "gen-1");
    assert_eq!(
        reader_restored.identity_witness.as_ref().unwrap().source_id,
        witness.id
    );
    let plain = restored
        .nodes
        .iter()
        .find(|node| node.id == inspection.id)
        .unwrap();
    assert!(plain.inspection_source.is_none());
    assert!(plain.identity_witness.is_none());
}

#[test]
fn a_legacy_archive_without_bindings_validates_and_clears_the_overwritten_bindings() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let reader = node_on(&source, "reader", 0);
    let inspection = node_on(&source, "inspection", 1);
    let witness = node_on(&source, "witness", 2);
    bind(
        &source,
        &reader,
        Some(binding(&inspection.id)),
        Some(binding(&witness.id)),
    );
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_001_600).unwrap();
    let mut value = serde_json::to_value(&backup).unwrap();
    for node in value["nodes"].as_array_mut().unwrap() {
        let object = node.as_object_mut().unwrap();
        object.remove("inspection_source");
        object.remove("identity_witness");
    }
    let legacy: WorkspaceBackup = serde_json::from_value(value).unwrap();
    let validation = WorkspaceBackupImporter::validate(&legacy).unwrap();
    assert_eq!(validation.inspection_source_count, 0);
    assert_eq!(validation.identity_witness_count, 0);

    let imported = WorkspaceBackupImporter::import(&source, &legacy).unwrap();
    assert_eq!(imported.inspection_source_count, 0);
    assert_eq!(imported.identity_witness_count, 0);
    let after = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_001_700).unwrap();
    assert!(after
        .nodes
        .iter()
        .find(|node| node.id == reader.id)
        .unwrap()
        .inspection_source
        .is_none());
    assert!(after
        .nodes
        .iter()
        .find(|node| node.id == reader.id)
        .unwrap()
        .identity_witness
        .is_none());
}

#[test]
fn a_binding_that_is_not_an_archive_node_or_names_itself_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let reader = node_on(&source, "reader", 0);
    let inspection = node_on(&source, "inspection", 1);
    let witness = node_on(&source, "witness", 2);
    bind(
        &source,
        &reader,
        Some(binding(&inspection.id)),
        Some(binding(&witness.id)),
    );
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_001_800).unwrap();

    let mut unknown = backup.clone();
    unknown
        .nodes
        .iter_mut()
        .find(|node| node.id == reader.id)
        .unwrap()
        .inspection_source
        .as_mut()
        .unwrap()
        .source_id = "node-missing".to_string();
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&unknown).unwrap_err()
    );
    assert!(
        message.contains("is not a node in this archive"),
        "an unknown source node must be refused: {message}"
    );

    let mut itself = backup.clone();
    itself
        .nodes
        .iter_mut()
        .find(|node| node.id == reader.id)
        .unwrap()
        .inspection_source
        .as_mut()
        .unwrap()
        .source_id = reader.id.clone();
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&itself).unwrap_err()
    );
    assert!(
        message.contains("names itself as its inspection source"),
        "a self-referencing source must be refused: {message}"
    );

    let mut shared = backup.clone();
    let reader_backup = shared
        .nodes
        .iter_mut()
        .find(|node| node.id == reader.id)
        .unwrap();
    reader_backup.identity_witness.as_mut().unwrap().source_id = inspection.id.clone();
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&shared).unwrap_err()
    );
    assert!(
        message.contains("uses the same node"),
        "one node serving both roles must be refused: {message}"
    );

    let mut mismatched = backup.clone();
    mismatched
        .nodes
        .iter_mut()
        .find(|node| node.id == reader.id)
        .unwrap()
        .identity_witness
        .as_mut()
        .unwrap()
        .magic += 1;
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&mismatched).unwrap_err()
    );
    assert!(
        message.contains("disagree on chain identity"),
        "bindings on different chains must be refused: {message}"
    );
}
