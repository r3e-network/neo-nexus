use std::fs;
use std::path::Path;

use anyhow::Result;

use super::next_backup_path;

#[test]
fn a_workspace_backup_path_that_cannot_be_inspected_is_not_assumed_free() -> Result<()> {
    let error = next_backup_path(Path::new("backups\0dir"), 1_800_000_000)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        error.contains("could not be inspected"),
        "unexpected error: {error}"
    );
    assert!(error.contains("backups"), "unexpected error: {error}");

    let temp_dir = tempfile::tempdir()?;
    let occupied = temp_dir.path().join("neonexus-backup-1800000000.json");
    fs::write(&occupied, b"existing")?;
    let next = next_backup_path(temp_dir.path(), 1_800_000_000)?;
    assert_eq!(
        next,
        temp_dir.path().join("neonexus-backup-1800000000-1.json")
    );
    Ok(())
}
