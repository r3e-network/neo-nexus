use std::fs;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::verify_cached_snapshot_file;

#[test]
fn a_cached_snapshot_that_cannot_be_inspected_is_not_called_a_non_file() -> Result<()> {
    let error = verify_cached_snapshot_file(
        Path::new("cache/snapshot.tar"),
        PathBuf::from("cache/snapshot.tar"),
        Err(Error::new(ErrorKind::PermissionDenied, "access denied")),
    )
    .err()
    .map(|error| error.to_string())
    .unwrap_or_default();
    assert!(
        error.contains("could not be inspected"),
        "unexpected error: {error}"
    );
    assert!(error.contains("access denied"), "unexpected error: {error}");
    assert!(
        !error.contains("is not a file"),
        "unexpected error: {error}"
    );
    assert!(
        !error.contains("no longer on disk"),
        "unexpected error: {error}"
    );

    let error = verify_cached_snapshot_file(
        Path::new("cache/snapshot.tar"),
        PathBuf::from("cache/snapshot.tar"),
        Err(Error::from(ErrorKind::NotFound)),
    )
    .err()
    .map(|error| error.to_string())
    .unwrap_or_default();
    assert!(
        error.contains("no longer on disk"),
        "unexpected error: {error}"
    );
    assert!(
        !error.contains("could not be inspected"),
        "unexpected error: {error}"
    );

    let dir = tempfile::tempdir()?;
    let source = dir.path().join("snapshot.tar");
    fs::write(&source, b"snapshot")?;
    let verified = verify_cached_snapshot_file(&source, source.clone(), fs::metadata(&source))?;
    assert_eq!(verified, source);
    Ok(())
}
