use std::fs;
use std::path::Path;

use anyhow::Result;

use super::installed_runtime_metadata;

#[test]
fn an_uninspectable_runtime_binary_is_not_called_not_installed() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let missing = installed_runtime_metadata(&dir.path().join("neo-node"))
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        missing.contains("was not installed"),
        "unexpected error: {missing}"
    );
    assert!(
        !missing.contains("could not be inspected"),
        "unexpected error: {missing}"
    );

    let directory = installed_runtime_metadata(dir.path())
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        directory.contains("is not a file"),
        "unexpected error: {directory}"
    );
    assert!(
        !directory.contains("was not installed"),
        "unexpected error: {directory}"
    );

    let uninspectable = installed_runtime_metadata(Path::new("runtime\0/neo-node"))
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        uninspectable.contains("could not be inspected"),
        "unexpected error: {uninspectable}"
    );
    assert!(
        !uninspectable.contains("was not installed"),
        "unexpected error: {uninspectable}"
    );

    let binary = dir.path().join("neo-node");
    fs::write(&binary, b"binary")?;
    let metadata = installed_runtime_metadata(&binary)?;
    assert_eq!(metadata.len(), 6);
    Ok(())
}
