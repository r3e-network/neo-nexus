//! A workspace backup has to carry the installed runtime package registry.
//!
//! Runtime package records live in `runtime_installations`, so an archive that
//! omitted them restored a workspace whose runtime list was empty and whose
//! upgrade planning and rollback baseline had no registered packages.

use super::*;

use neo_nexus::runtime::{RuntimeInstallation, RuntimePlatform};

fn installation(package_id: &str, label: &str) -> RuntimeInstallation {
    RuntimeInstallation {
        package_id: package_id.to_string(),
        label: label.to_string(),
        node_type: NodeType::NeoGo,
        version: "3.9.1".to_string(),
        platform: RuntimePlatform {
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
        },
        binary_path: PathBuf::from("/opt/runtime/neo-go.exe"),
        sha256: "a".repeat(64),
        signature_verified: true,
        signer_public_key: Some("02abcdef".to_string()),
        bytes: 12_345,
        installed_at_unix: 1_800_000_000,
    }
}

#[test]
fn runtime_installations_survive_a_backup_round_trip_and_are_counted() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    source
        .upsert_runtime_installation(&installation("pkg-1", "NeoGo 3.9.1"))
        .unwrap();

    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_004_000).unwrap();
    assert_eq!(backup.runtime_installations.len(), 1);
    let exported = &backup.runtime_installations[0];
    assert_eq!(exported.package_id, "pkg-1");
    assert_eq!(exported.label, "NeoGo 3.9.1");
    assert_eq!(exported.node_type, "neo-go");
    assert_eq!(exported.sha256, "a".repeat(64));
    assert!(exported.signature_verified);
    assert_eq!(exported.signer_public_key.as_deref(), Some("02abcdef"));

    let validation = WorkspaceBackupImporter::validate(&backup).unwrap();
    assert_eq!(validation.runtime_installation_count, 1);
    assert!(validation
        .to_cli_text()
        .contains("runtime-installations: 1"));

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.runtime_installation_count, 1);
    let restored = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_004_100).unwrap();
    assert_eq!(restored.runtime_installations, backup.runtime_installations);
}

/// Records the archive does not name stay registered, and a legacy archive
/// without the field still validates and leaves the target records alone.
#[test]
fn importing_runtime_records_keeps_unrelated_records_and_legacy_archives_load() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    source
        .upsert_runtime_installation(&installation("pkg-new", "NeoGo 3.9.1"))
        .unwrap();
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_004_200).unwrap();
    let mut value = serde_json::to_value(&backup).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .remove("runtime_installations");
    let legacy: WorkspaceBackup = serde_json::from_value(value).unwrap();
    assert_eq!(
        WorkspaceBackupImporter::validate(&legacy)
            .unwrap()
            .runtime_installation_count,
        0
    );

    let target = Repository::open(temp.path().join("target.db")).unwrap();
    target
        .upsert_runtime_installation(&installation("pkg-keep", "Kept runtime"))
        .unwrap();
    let imported = WorkspaceBackupImporter::import(&target, &backup).unwrap();
    assert_eq!(imported.runtime_installation_count, 1);
    let merged = WorkspaceBackupExporter::snapshot(&target, "4.4.0", 1_800_004_300).unwrap();
    let ids: Vec<&str> = merged
        .runtime_installations
        .iter()
        .map(|record| record.package_id.as_str())
        .collect();
    assert!(ids.contains(&"pkg-keep"));
    assert!(ids.contains(&"pkg-new"));

    let legacy_target = Repository::open(temp.path().join("legacy-target.db")).unwrap();
    legacy_target
        .upsert_runtime_installation(&installation("pkg-keep", "Kept runtime"))
        .unwrap();
    let imported = WorkspaceBackupImporter::import(&legacy_target, &legacy).unwrap();
    assert_eq!(imported.runtime_installation_count, 0);
    let after = WorkspaceBackupExporter::snapshot(&legacy_target, "4.4.0", 1_800_004_400).unwrap();
    assert_eq!(after.runtime_installations.len(), 1);
    assert_eq!(after.runtime_installations[0].package_id, "pkg-keep");
}

#[test]
fn malformed_or_duplicate_runtime_records_are_refused() {
    let temp = tempfile::tempdir().unwrap();
    let source = Repository::open(temp.path().join("source.db")).unwrap();
    source
        .upsert_runtime_installation(&installation("pkg-1", "NeoGo 3.9.1"))
        .unwrap();
    let backup = WorkspaceBackupExporter::snapshot(&source, "4.4.0", 1_800_004_500).unwrap();

    let mut empty_id = backup.clone();
    empty_id.runtime_installations[0].package_id = "   ".to_string();
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&empty_id).unwrap_err()
    );
    assert!(
        message.contains("runtime package id is empty"),
        "an empty package id must be refused: {message}"
    );

    let mut duplicate = backup.clone();
    let repeated = duplicate.runtime_installations[0].clone();
    duplicate.runtime_installations.push(repeated);
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&duplicate).unwrap_err()
    );
    assert!(
        message.contains("duplicate backup runtime package id"),
        "a duplicated package id must be refused: {message}"
    );

    let mut bad_checksum = backup.clone();
    bad_checksum.runtime_installations[0].sha256 = "not-hex".to_string();
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&bad_checksum).unwrap_err()
    );
    assert!(
        message.contains("invalid checksum"),
        "an invalid checksum must be refused: {message}"
    );

    let mut bad_runtime = backup.clone();
    bad_runtime.runtime_installations[0].node_type = "bogus".to_string();
    let message = format!(
        "{:#}",
        WorkspaceBackupImporter::validate(&bad_runtime).unwrap_err()
    );
    assert!(
        message.contains("invalid runtime"),
        "an unknown runtime must be refused: {message}"
    );
}
