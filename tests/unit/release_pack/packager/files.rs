use std::fs;
use std::io::{Error, ErrorKind};
use std::path::PathBuf;

use anyhow::Result;

use super::verify_canonical_binary;

#[test]
fn a_canonical_release_binary_that_cannot_be_inspected_is_not_called_a_non_file() -> Result<()> {
    let error = verify_canonical_binary(
        PathBuf::from("release/neo-nexus"),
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
        !error.contains("was not found"),
        "unexpected error: {error}"
    );

    let error = verify_canonical_binary(
        PathBuf::from("release/neo-nexus"),
        Err(Error::from(ErrorKind::NotFound)),
    )
    .err()
    .map(|error| error.to_string())
    .unwrap_or_default();
    assert!(error.contains("was not found"), "unexpected error: {error}");
    assert!(
        !error.contains("could not be inspected"),
        "unexpected error: {error}"
    );

    let dir = tempfile::tempdir()?;
    let source = dir.path().join("neo-nexus");
    fs::write(&source, b"binary")?;
    let verified = verify_canonical_binary(source.clone(), fs::metadata(&source))?;
    assert_eq!(verified, source);
    Ok(())
}
