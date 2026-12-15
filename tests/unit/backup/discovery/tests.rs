use std::io::{Error, ErrorKind};
use std::path::Path;

use anyhow::Result;

use super::{backup_file_is_listable, inspection_error, BackupArchiveError};

#[test]
fn an_archive_that_cannot_be_inspected_is_not_reported_as_missing() {
    let missing = inspection_error("neonexus-backup-1.json", Error::from(ErrorKind::NotFound));
    assert!(
        matches!(missing, BackupArchiveError::Refused(_)),
        "a missing archive is refused, not a read failure: {missing:?}"
    );

    let denied = inspection_error(
        "neonexus-backup-2.json",
        Error::new(ErrorKind::PermissionDenied, "access denied"),
    );
    assert!(
        matches!(
            &denied,
            BackupArchiveError::Unreadable(message)
                if message.contains("could not be inspected")
                    && message.contains("access denied")
        ),
        "a permission failure is a read failure, not a missing archive: {denied:?}"
    );
}

#[test]
fn a_backup_entry_that_cannot_be_inspected_is_not_silently_skipped() -> Result<()> {
    let missing = backup_file_is_listable(
        Path::new("backups/neonexus-backup-1.json"),
        Err(Error::from(ErrorKind::NotFound)),
    )?;
    assert!(!missing);

    let error = backup_file_is_listable(
        Path::new("backups/neonexus-backup-2.json"),
        Err(Error::new(ErrorKind::PermissionDenied, "access denied")),
    )
    .err()
    .map(|error| format!("{error:#}"))
    .unwrap_or_default();
    assert!(
        error.contains("could not be inspected"),
        "unexpected error: {error}"
    );
    assert!(error.contains("access denied"), "unexpected error: {error}");
    Ok(())
}
