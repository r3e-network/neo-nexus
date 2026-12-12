//! Clear regular log files directly inside the workspace log directory.
use anyhow::{Context, Result};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

/// Remove direct children with a case-insensitive .log extension. Return the
/// number removed. Nested files and symbolic links are left untouched.
///
/// ```
/// # fn main() -> anyhow::Result<()> {
/// let dir = tempfile::tempdir()?;
/// std::fs::write(dir.path().join("archived.log"), "old output")?;
/// assert_eq!(neo_nexus::logs::clear_all_logs(dir.path())?, 1);
/// # Ok(())
/// # }
/// ```
pub fn clear_all_logs(log_dir: &Path) -> Result<usize> {
    let report = clear_workspace_logs(log_dir, &HashSet::new())?;
    anyhow::ensure!(
        report.failed == 0,
        "Cleared {} logs, {} failed",
        report.cleared,
        report.failed
    );
    Ok(report.cleared)
}

#[derive(Default)]
pub(crate) struct Cleanup {
    pub cleared: usize,
    pub failed: usize,
}

/// Keep registered streams linked to the append handles inherited by the
/// children. Removing those paths would make later output invisible.
pub(crate) fn clear_workspace_logs(log_dir: &Path, streams: &HashSet<PathBuf>) -> Result<Cleanup> {
    let mut report = Cleanup::default();
    let meta = match fs::symlink_metadata(log_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(report),
        Err(e) => return Err(e.into()),
    };
    anyhow::ensure!(
        meta.is_dir() && !meta.is_symlink(),
        "Expected a regular log directory"
    );
    let entries = fs::read_dir(log_dir)
        .with_context(|| format!("failed to read log directory {}", log_dir.display()))?;
    for entry in entries {
        let result = (|| -> Result<bool> {
            let entry = entry?;
            let path = entry.path();
            if !path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("log"))
                || !entry.file_type()?.is_file()
            {
                return Ok(false);
            }
            if streams.contains(&path) {
                fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
            Ok(true)
        })();
        match result {
            Ok(true) => report.cleared += 1,
            Ok(false) => {}
            Err(error) => {
                log::warn!("Failed to clear a workspace log: {error}");
                report.failed += 1;
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use tempfile::TempDir;

    #[test]
    fn test_clear_empty_directory() {
        let temp_dir = TempDir::new().unwrap();
        let result = clear_all_logs(temp_dir.path()).unwrap();
        assert_eq!(result, 0);
    }

    #[test]
    fn test_clear_nonexistent_directory() {
        let nonexistent = std::path::Path::new("/tmp/does_not_exist_12345");
        let result = clear_all_logs(nonexistent).unwrap();
        assert_eq!(result, 0);
    }

    #[test]
    fn test_clear_log_files_only() {
        let temp_dir = TempDir::new().unwrap();

        // Create some log files
        File::create(temp_dir.path().join("app.log")).unwrap();
        File::create(temp_dir.path().join("error.log")).unwrap();
        File::create(temp_dir.path().join("readme.txt")).unwrap();

        // Count only .log files
        let log_count: usize = temp_dir
            .path()
            .read_dir()
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
            })
            .count();

        let result = clear_all_logs(temp_dir.path()).unwrap();

        assert_eq!(result, log_count);
        // Both log files should be deleted
        assert!(!temp_dir.path().join("app.log").exists());
        assert!(!temp_dir.path().join("error.log").exists());
        // Non-log file should remain
        assert!(temp_dir.path().join("readme.txt").exists());
    }

    #[test]
    fn test_case_insensitive_log_extension() {
        let temp_dir = TempDir::new().unwrap();

        // Create files with different case extensions
        File::create(temp_dir.path().join("upper.LOG")).unwrap();
        File::create(temp_dir.path().join("mixed.Log")).unwrap();
        File::create(temp_dir.path().join("lower.log")).unwrap();

        let result = clear_all_logs(temp_dir.path()).unwrap();

        assert_eq!(result, 3);
    }
}
