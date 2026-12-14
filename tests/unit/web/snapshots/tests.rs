use super::*;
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
