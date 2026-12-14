use super::*;
use std::io::{Error, ErrorKind};

#[test]
fn export_directory_state_separates_absence_from_wrong_kind_and_unreadable() {
    let missing = Error::new(ErrorKind::NotFound, "missing");
    assert_eq!(
        classify_export_directory(Err(missing)),
        ExportDirectoryState::Missing
    );

    let denied = Error::new(ErrorKind::PermissionDenied, "access is denied");
    let unreadable = classify_export_directory(Err(denied));
    assert!(
        matches!(unreadable, ExportDirectoryState::Unreadable(_)),
        "{unreadable:?}"
    );
    if let ExportDirectoryState::Unreadable(message) = unreadable {
        assert!(message.contains("access is denied"), "{message}");
    }

    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(
        classify_export_directory(std::fs::metadata(dir.path())),
        ExportDirectoryState::Directory
    );

    let file = dir.path().join("export-file");
    std::fs::write(&file, b"not a directory").expect("write");
    assert_eq!(
        classify_export_directory(std::fs::metadata(&file)),
        ExportDirectoryState::NotADirectory
    );
}
