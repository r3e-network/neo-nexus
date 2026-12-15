use super::*;
use crate::snapshots::cached_file_state;
use std::io::{Error, ErrorKind};

/// An inspection that failed for a reason other than absence used to be
/// folded into "no longer on disk", on both the inventory row and the page
/// that confirms an apply.
#[test]
fn an_unreadable_cached_path_is_not_reported_as_missing() {
    let denied = Error::new(ErrorKind::PermissionDenied, "access is denied");
    let state = cached_file_state(Some(Err(denied)));
    assert!(matches!(state, CachedFileState::Unreadable(_)), "{state:?}");
    let inventory = cached_file_inventory_note(&state).expect("note for unreadable path");
    assert!(inventory.contains("could not be read"), "{inventory}");
    assert!(inventory.contains("access is denied"), "{inventory}");
    assert!(!inventory.contains("no longer on disk"), "{inventory}");
    let refusal = cached_file_refusal(&state).expect("refusal for unreadable path");
    assert!(refusal.contains("could not be read"), "{refusal}");
    assert!(!refusal.contains("no longer on disk"), "{refusal}");
}

#[test]
fn cached_file_state_separates_absence_from_other_contents() {
    let missing = Error::new(ErrorKind::NotFound, "missing");
    assert_eq!(
        cached_file_state(Some(Err(missing))),
        CachedFileState::Missing
    );
    assert_eq!(cached_file_state(None), CachedFileState::NoPath);

    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(
        cached_file_state(Some(std::fs::metadata(dir.path()))),
        CachedFileState::NotAFile
    );
    let note = cached_file_inventory_note(&CachedFileState::NotAFile).expect("note");
    assert!(note.contains("not a regular file"), "{note}");
    assert!(!note.contains("no longer on disk"), "{note}");
    let refusal = cached_file_refusal(&CachedFileState::NotAFile).expect("refusal");
    assert!(refusal.contains("not a regular file"), "{refusal}");
    assert!(!refusal.contains("no longer on disk"), "{refusal}");

    let file = dir.path().join("archive.tar.gz");
    std::fs::write(&file, b"data").expect("write");
    assert_eq!(
        cached_file_state(Some(std::fs::metadata(&file))),
        CachedFileState::File
    );
    assert_eq!(cached_file_inventory_note(&CachedFileState::File), None);
    assert_eq!(cached_file_refusal(&CachedFileState::File), None);
    assert_eq!(cached_file_inventory_note(&CachedFileState::NoPath), None);
    assert_eq!(cached_file_refusal(&CachedFileState::NoPath), None);
    assert_eq!(
        cached_file_inventory_note(&CachedFileState::Missing),
        Some(
            "The cached file is no longer on disk — cache the snapshot again before applying it"
                .to_string()
        )
    );
    assert_eq!(
        cached_file_refusal(&CachedFileState::Missing),
        Some("The cached file is no longer on disk. Cache the snapshot again first.".to_string())
    );
}
fn snapshot_fixture() -> FastSyncSnapshot {
    FastSyncSnapshot {
        id: "snap-1".to_string(),
        label: "mainnet 100".to_string(),
        network: Network::Mainnet,
        node_type: NodeType::NeoGo,
        source_path: std::path::PathBuf::from("snap.acc"),
        source_url: None,
        download_file_name: None,
        download_max_bytes: 1024,
        expected_sha256: "00".repeat(32),
        cached_path: None,
        verified_sha256: None,
        verified_at_unix: None,
        bytes: None,
    }
}

/// A filtered view that matches nothing is not an empty snapshot inventory.
#[test]
fn an_empty_filtered_snapshot_table_does_not_claim_none_are_registered() {
    let snapshot = snapshot_fixture();
    let filtered = snapshot_table(&[], std::slice::from_ref(&snapshot), &[]);
    assert!(
        filtered.contains("No snapshot matches these filters"),
        "{filtered}"
    );
    assert!(!filtered.contains("No snapshots registered"), "{filtered}");
    let empty = snapshot_table(&[], &[], &[]);
    assert!(empty.contains("No snapshots registered"), "{empty}");
}
