use std::fs;
use std::path::Path;

use anyhow::Result;

use super::log_path_exists;

#[test]
fn an_uninspectable_log_path_is_not_reported_as_absent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let log = dir.path().join("node.log");
    fs::write(&log, b"log")?;
    assert_eq!(log_path_exists(&log), Some(true));
    assert_eq!(
        log_path_exists(&dir.path().join("missing.log")),
        Some(false)
    );
    assert_eq!(log_path_exists(Path::new("logs\0/node.log")), None);
    Ok(())
}
