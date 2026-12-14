use std::fs;
use std::io::{Cursor, Error, ErrorKind};
use std::path::Path;

use anyhow::Result;

use super::super::tracker::ArchiveImportTracker;
use super::{copy_archive_file, ensure_import_target_absent};

#[test]
fn a_target_held_by_a_dangling_link_is_not_treated_as_free() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("snapshot.tar");
    if link_symlink(&dir.path().join("never-written.tar"), &target).is_err() {
        return Ok(());
    }
    let mut tracker = ArchiveImportTracker::new();
    let error = copy_archive_file(&mut Cursor::new(b"data"), &target, &mut tracker)
        .expect_err("a dangling link at the target must not be replaced");
    assert!(
        error.to_string().contains("already exists"),
        "the refusal names the existing target: {error}"
    );
    assert!(
        fs::symlink_metadata(&target)?.file_type().is_symlink(),
        "the link must still be there"
    );
    Ok(())
}

#[test]
fn a_dangling_link_at_the_temporary_name_is_not_followed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("snapshot.tar");
    let temp = dir.path().join("snapshot.tar.neonexus-import");
    let outside = dir.path().join("never-written-outside.txt");
    if link_symlink(&outside, &temp).is_err() {
        return Ok(());
    }
    let mut tracker = ArchiveImportTracker::new();
    copy_archive_file(&mut Cursor::new(b"data"), &target, &mut tracker)?;
    assert_eq!(fs::read(&target)?, b"data");
    assert!(
        !fs::symlink_metadata(&target)?.file_type().is_symlink(),
        "the published file must not be the planted link"
    );
    assert!(
        !outside.exists(),
        "the planted link target must not be written"
    );
    Ok(())
}

#[test]
fn an_uninspectable_target_is_not_read_as_free() -> Result<()> {
    let allowed = ensure_import_target_absent(
        Path::new("imports/snapshot.tar"),
        Err(Error::from(ErrorKind::NotFound)),
    );
    assert!(allowed.is_ok());

    let error = ensure_import_target_absent(
        Path::new("imports/snapshot.tar"),
        Err(Error::new(ErrorKind::PermissionDenied, "access denied")),
    )
    .err()
    .map(|error| format!("{error:#}"))
    .unwrap_or_default();
    assert!(
        error.contains("failed to inspect import target"),
        "unexpected error: {error}"
    );
    assert!(error.contains("access denied"), "unexpected error: {error}");
    Ok(())
}

#[cfg(unix)]
fn link_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn link_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}
