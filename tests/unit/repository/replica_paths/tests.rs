use super::*;

#[test]
fn a_replica_path_that_cannot_be_inspected_is_not_called_missing_or_a_directory() -> Result<()> {
    let path = Path::new("/workspace/nodes/example");
    let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "not found");
    assert_eq!(
        classify_replica_directory(path, Err(missing))?,
        ReplicaPathState::Missing
    );
    let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
    let error = classify_replica_directory(path, Err(denied))
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("无法检查副本路径"), "{error}");
    assert!(error.contains("access denied"), "{error}");
    let directory = tempfile::tempdir()?;
    let metadata = std::fs::symlink_metadata(directory.path())?;
    assert_eq!(
        classify_replica_directory(directory.path(), Ok(metadata))?,
        ReplicaPathState::Directory
    );
    let file = directory.path().join("data");
    std::fs::write(&file, b"x")?;
    let metadata = std::fs::symlink_metadata(&file)?;
    assert_eq!(
        classify_replica_directory(&file, Ok(metadata))?,
        ReplicaPathState::Other
    );
    Ok(())
}
