//! A backup has to bring back the duties it was taken with.
//!
//! Node duties and wallet bindings live in their own tables, and the backup
//! schema did not know about them. So an operator who assigned duties, exported
//! a workspace and restored it after a disk loss got their fleet back with every
//! duty erased — and the import summary reported the nodes and plugin states as
//! fully restored, because no counter existed that could come back zero.
//!
//! The loss was not cosmetic: the generators branch on the duty to decide which
//! service sections a config carries, so the restored nodes would regenerate as
//! plain relays and boot with consensus, state and indexer services off.

use super::*;

/// `node_wallets` stores a profile id and has no foreign key to the profile
/// table, so the binding can be asserted without building a real NEP-6 wallet.
///
/// One profile per node, because a wallet profile is leased exclusively: a
/// profile names a NEP-6 wallet, and two nodes holding it are two nodes able to
/// sign with one key. Distinct ids also make the round trip prove more — each
/// node has to come back with *its own* binding, not merely with some binding.
fn wallet_profile_for(index: usize) -> String {
    format!("wallet-profile-{index}")
}

/// The shared `create_node` helper puts every node on 10332, and the backup
/// exporter rejects a port collision, so this fleet needs its own ports.
fn node_on(repo: &Repository, name: &str, node_type: NodeType, offset: u16) -> String {
    repo.create_node(NewNode {
        name: name.to_string(),
        node_type,
        network: Network::Testnet,
        binary_path: PathBuf::from("/usr/local/bin/node"),
        args: Vec::new(),
        runtime_version: "latest".to_string(),
        storage_engine: node_type.default_storage_engine(),
        rpc_port: 10332 + offset * 10,
        p2p_port: 10333 + offset * 10,
        ws_port: Some(10334 + offset * 10),
    })
    .unwrap()
    .id
}

/// Export with duties, import into an empty workspace, and read the duties back
/// out of the target — not out of the backup struct, which would only prove
/// serialisation.
#[test]
fn duties_and_wallet_bindings_survive_a_backup_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();

    let assignments = [
        ("validator-01", NodeType::NeoGo, NodeRole::Consensus),
        ("oracle-01", NodeType::NeoCli, NodeRole::Oracle),
        ("rpc-01", NodeType::NeoRs, NodeRole::RpcApi),
    ];
    let mut ids = Vec::new();
    for (offset, (name, node_type, role)) in assignments.into_iter().enumerate() {
        let id = node_on(&source, name, node_type, offset as u16);
        source.set_node_role(&id, Some(role)).unwrap();
        let wallet = wallet_profile_for(offset);
        source.set_node_wallet(&id, Some(&wallet)).unwrap();
        ids.push((id, role, wallet));
    }
    // One node with no duty, so the restore cannot pass by assigning a duty to
    // everything it sees.
    let plain = node_on(&source, "relay-01", NodeType::NeoGo, 9);

    let backup = WorkspaceBackupExporter::snapshot(&source, "3.2.0", 1_770_000_000).unwrap();
    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();

    assert_eq!(imported.role_count, 3, "three duties were exported");
    assert_eq!(imported.wallet_binding_count, 3);

    for (id, role, wallet) in ids {
        assert_eq!(
            target.load_node_role(&id).unwrap(),
            Some(role),
            "node {id} lost its duty across the round trip",
        );
        assert_eq!(
            target.load_node_wallet(&id).unwrap().as_deref(),
            Some(wallet.as_str()),
            "node {id} came back with the wrong wallet binding",
        );
    }
    assert_eq!(
        target.load_node_role(&plain).unwrap(),
        None,
        "a node with no duty was given one",
    );
}

#[test]
fn a_backup_with_an_unknown_duty_is_refused_instead_of_losing_it() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let id = node_on(&source, "validator-01", NodeType::NeoGo, 0);
    source.set_node_role(&id, Some(NodeRole::RpcApi)).unwrap();
    let backup = WorkspaceBackupExporter::snapshot(&source, "3.2.0", 1_770_000_000).unwrap();
    let mut json = serde_json::to_value(&backup).unwrap();
    json["nodes"][0]["role"] = serde_json::Value::String("future-duty".to_string());
    let broken: WorkspaceBackup = serde_json::from_value(json).unwrap();

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let error = WorkspaceBackupImporter::import(&target, &broken)
        .expect_err("an unknown duty must not restore as no duty");
    let message = error.to_string();
    assert!(message.contains(&id), "{message}");
    assert!(message.contains("future-duty"), "{message}");
    assert!(
        target.list_nodes().unwrap().is_empty(),
        "a refused import must write nothing"
    );
}

/// Re-importing must not accumulate: a second restore of the same backup leaves
/// the same duties, not duplicates or a cleared table.
#[test]
fn a_second_import_leaves_the_same_duties() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let id = create_node(&source, "validator-01", NodeType::NeoGo);
    source
        .set_node_role(&id, Some(NodeRole::Consensus))
        .unwrap();

    let backup = WorkspaceBackupExporter::snapshot(&source, "3.2.0", 1_770_000_000).unwrap();
    let target = Repository::open(temp.path().join("target.db")).unwrap();
    WorkspaceBackupImporter::import(&target, &backup).unwrap();
    let again = WorkspaceBackupImporter::import(&target, &backup).unwrap();

    assert_eq!(again.role_count, 1);
    assert_eq!(
        target.load_node_role(&id).unwrap(),
        Some(NodeRole::Consensus)
    );
}

/// A backup taken before duties existed carries neither field. It must still
/// restore, with no duty rather than an error.
#[test]
fn a_backup_without_duty_fields_still_restores() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let id = create_node(&source, "legacy-01", NodeType::NeoGo);
    source
        .set_node_role(&id, Some(NodeRole::Consensus))
        .unwrap();

    let backup = WorkspaceBackupExporter::snapshot(&source, "3.2.0", 1_770_000_000).unwrap();
    let mut json = serde_json::to_value(&backup).unwrap();
    for node in json["nodes"].as_array_mut().unwrap() {
        node.as_object_mut().unwrap().remove("role");
        node.as_object_mut().unwrap().remove("wallet_profile_id");
    }
    let legacy: WorkspaceBackup = serde_json::from_value(json).unwrap();

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &legacy).unwrap();
    assert_eq!(imported.role_count, 0);
    assert_eq!(target.load_node_role(&id).unwrap(), None);
}

#[test]
fn swapped_wallet_leases_restore_atomically_and_mid_restore_conflict_rolls_back_all_writes() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let n1 = node_on(&source, "validator-a", NodeType::NeoGo, 0);
    let n2 = node_on(&source, "validator-b", NodeType::NeoGo, 1);
    source.set_node_wallet(&n1, Some("wallet-alpha")).unwrap();
    source.set_node_wallet(&n2, Some("wallet-beta")).unwrap();
    let backup = WorkspaceBackupExporter::snapshot(&source, "3.2.0", 1_770_000_000).unwrap();

    // Pre-populate target with swapped wallets (n1 -> beta, n2 -> alpha):
    // importing backup must swap them atomically without transient collision.
    let target = Repository::open(temp.path().join("target.db")).unwrap();
    WorkspaceBackupImporter::import(&target, &backup).unwrap();
    target.set_node_wallet(&n1, None).unwrap();
    target.set_node_wallet(&n2, Some("wallet-alpha")).unwrap();
    target.set_node_wallet(&n1, Some("wallet-beta")).unwrap();
    WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(
        target.load_node_wallet(&n1).unwrap().as_deref(),
        Some("wallet-alpha")
    );
    assert_eq!(
        target.load_node_wallet(&n2).unwrap().as_deref(),
        Some("wallet-beta")
    );

    // Non-restored node holding wallet-alpha conflicts during restore of another workspace:
    // the entire restore (including earlier profile/node writes) must roll back.
    let isolated_target = Repository::open(temp.path().join("rollback.db")).unwrap();
    let untouched = node_on(&isolated_target, "untouched-node", NodeType::NeoGo, 8);
    isolated_target
        .set_node_wallet(&untouched, Some("wallet-alpha"))
        .unwrap();
    let mut conflicting_backup = backup.clone();
    conflicting_backup
        .remote_servers
        .push(neo_nexus::backup::RemoteServerProfileBackup {
            id: "remote-rollback-check".to_string(),
            name: "Rollback Probe".to_string(),
            base_url: "https://rollback.example.com".to_string(),
            description: String::new(),
            enabled: true,
            created_at_unix: 1,
            updated_at_unix: 1,
        });
    assert!(WorkspaceBackupImporter::import(&isolated_target, &conflicting_backup).is_err());
    assert!(
        isolated_target.list_remote_servers().unwrap().is_empty(),
        "mid-restore failure must roll back earlier profile inserts"
    );
    assert!(
        isolated_target
            .list_nodes()
            .unwrap()
            .iter()
            .all(|n| n.id != n1),
        "mid-restore failure must roll back earlier node inserts"
    );

    // Duplicate wallet binding within the same backup fails validation upfront.
    let mut dup_wallet = backup.clone();
    dup_wallet.nodes[1].wallet_profile_id = Some("wallet-alpha".to_string());
    assert!(WorkspaceBackupImporter::import(&target, &dup_wallet).is_err());
}

#[test]
fn latest_backup_discovery_ignores_directories_and_collision_suffixes_win_ties() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let bogus_dir = dir.join("neonexus-backup-9999999999.json");
    std::fs::create_dir_all(&bogus_dir).unwrap();

    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let id = node_on(&source, "node-01", NodeType::NeoGo, 0);
    source.set_node_wallet(&id, Some("wallet-first")).unwrap();
    let first = WorkspaceBackupExporter::write(&source, dir, "3.2.0").unwrap();
    source.set_node_wallet(&id, Some("wallet-second")).unwrap();
    let second = WorkspaceBackupExporter::write(&source, dir, "3.2.0").unwrap();
    assert_ne!(first.path, second.path);

    let latest = neo_nexus::backup::WorkspaceBackupImporter::latest_backup_path(dir)
        .unwrap()
        .unwrap();
    assert_eq!(latest, second.path);

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported =
        neo_nexus::backup::WorkspaceBackupImporter::import_path(&target, latest).unwrap();
    assert_eq!(imported.source_path.as_deref(), Some(second.path.as_path()));
    assert_eq!(
        target.load_node_wallet(&id).unwrap().as_deref(),
        Some("wallet-second")
    );
}

#[test]
fn latest_backup_discovery_rejects_an_input_that_is_not_a_directory() {
    let temp = tempfile::tempdir().unwrap();
    assert!(
        neo_nexus::backup::WorkspaceBackupImporter::latest_backup_path(temp.path().join("missing"))
            .unwrap()
            .is_none()
    );
    let file = temp.path().join("not-a-directory");
    std::fs::write(&file, b"not a directory").unwrap();
    let error = neo_nexus::backup::WorkspaceBackupImporter::latest_backup_path(&file)
        .expect_err("a file is not a backup directory");
    let message = error.to_string();
    assert!(message.contains("is not a directory"), "{message}");
    assert!(!message.contains("no backup"), "{message}");
}
