//! A workspace backup has to carry the registered NeoFS monitors.
//!
//! Monitors live in `neofs_monitors`, so an archive that omitted them restored
//! a workspace whose NeoFS monitoring had silently stopped watching every
//! registered service while the summary reported the workspace restored.

use super::*;

use neo_nexus::repository::{RestoredNeoFsMonitor, WorkspaceBackupRestore};

fn seed_monitors(repo: &Repository, monitors: Vec<RestoredNeoFsMonitor>) {
    let restore = WorkspaceBackupRestore {
        workspace_settings: Vec::new(),
        remote_servers: Vec::new(),
        runtime_catalog_profiles: Vec::new(),
        runtime_installations: Vec::new(),
        runtime_signer_profiles: Vec::new(),
        neo_wallet_profiles: Vec::new(),
        fast_sync_snapshots: Vec::new(),
        neofs_monitors: monitors,
        n3_cache_sources: Vec::new(),
        nodes: Vec::new(),
        events: Vec::new(),
    };
    repo.restore_workspace_backup(&restore).unwrap();
}

fn monitor(name: &str, service: &str, port: u16) -> RestoredNeoFsMonitor {
    RestoredNeoFsMonitor {
        name: name.to_string(),
        service: service.to_string(),
        port,
    }
}

#[test]
fn registered_neofs_monitors_survive_a_backup_round_trip_and_are_counted() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    seed_monitors(&source, vec![monitor("storage-a", "storage", 9191)]);

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_700).unwrap();
    assert_eq!(backup.neofs_monitors.len(), 1);
    assert_eq!(backup.neofs_monitors[0].name, "storage-a");
    assert_eq!(backup.neofs_monitors[0].service, "storage");
    assert_eq!(backup.neofs_monitors[0].port, 9191);

    let validation = WorkspaceBackupImporter::validate(&backup).unwrap();
    assert_eq!(validation.neofs_monitor_count, 1);
    assert!(validation.to_cli_text().contains("neofs-monitors: 1"));

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.neofs_monitor_count, 1);
    let restored = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_000_800).unwrap();
    assert_eq!(restored.neofs_monitors.len(), 1);
    assert_eq!(restored.neofs_monitors[0].name, "storage-a");
    assert_eq!(restored.neofs_monitors[0].service, "storage");
    assert_eq!(restored.neofs_monitors[0].port, 9191);
}

/// Monitors the archive does not name stay registered; the archive only adds
/// or replaces the ones it carries.
#[test]
fn importing_monitors_keeps_monitors_the_archive_does_not_name() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    seed_monitors(&source, vec![monitor("storage-a", "storage", 9191)]);
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_000_900).unwrap();

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    seed_monitors(&target, vec![monitor("ir-local", "ir", 9292)]);
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.neofs_monitor_count, 1);

    let restored = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_001_000).unwrap();
    let names: Vec<&str> = restored
        .neofs_monitors
        .iter()
        .map(|monitor| monitor.name.as_str())
        .collect();
    assert_eq!(names, vec!["ir-local", "storage-a"]);
}

/// A port held by a monitor the archive does not replace is refused before any
/// write, rather than silently dropping the kept monitor or half-applying the
/// archive.
#[test]
fn importing_a_monitor_on_a_port_held_by_a_kept_monitor_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    seed_monitors(&source, vec![monitor("storage-a", "storage", 9191)]);
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_001_100).unwrap();

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    seed_monitors(&target, vec![monitor("ir-local", "ir", 9191)]);
    let error = WorkspaceBackupImporter::import(&target, &backup).unwrap_err();
    let message = format!("{error:#}");
    assert!(
        message.contains("conflicts with workspace monitor ir-local"),
        "the refusal must name the port conflict and the kept monitor: {message}"
    );
    let after = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_001_200).unwrap();
    assert_eq!(after.neofs_monitors.len(), 1);
    assert_eq!(after.neofs_monitors[0].name, "ir-local");
}

/// A legacy archive without the field still validates, and a malformed monitor
/// or duplicate name or port is refused by the validator with the entry named.
#[test]
fn malformed_or_duplicate_monitors_are_refused_and_legacy_archives_still_load() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_001_300).unwrap();
    let mut value = serde_json::to_value(&backup).unwrap();
    value.as_object_mut().unwrap().remove("neofs_monitors");
    let legacy: WorkspaceBackup = serde_json::from_value(value).unwrap();
    let validation = WorkspaceBackupImporter::validate(&legacy).unwrap();
    assert_eq!(validation.neofs_monitor_count, 0);

    let mut invalid = backup.clone();
    invalid.neofs_monitors = vec![neo_nexus::backup::NeoFsMonitorBackup {
        name: "not a name".to_string(),
        service: "storage".to_string(),
        port: 9191,
    }];
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&invalid).unwrap_err()
    );
    assert!(
        message.contains("backup NeoFS monitor not a name is invalid"),
        "the refusal must name the invalid monitor: {message}"
    );

    let mut duplicate = backup.clone();
    duplicate.neofs_monitors = vec![
        neo_nexus::backup::NeoFsMonitorBackup {
            name: "Storage-A".to_string(),
            service: "storage".to_string(),
            port: 9191,
        },
        neo_nexus::backup::NeoFsMonitorBackup {
            name: "storage-a".to_string(),
            service: "ir".to_string(),
            port: 9292,
        },
    ];
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&duplicate).unwrap_err()
    );
    assert!(
        message.contains("duplicate backup NeoFS monitor name storage-a"),
        "the refusal must name the duplicated monitor: {message}"
    );

    duplicate.neofs_monitors = vec![
        neo_nexus::backup::NeoFsMonitorBackup {
            name: "first".to_string(),
            service: "storage".to_string(),
            port: 9191,
        },
        neo_nexus::backup::NeoFsMonitorBackup {
            name: "second".to_string(),
            service: "ir".to_string(),
            port: 9191,
        },
    ];
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&duplicate).unwrap_err()
    );
    assert!(
        message.contains("duplicate backup NeoFS monitor port 9191"),
        "the refusal must name the duplicated port: {message}"
    );
}
