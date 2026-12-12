use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use uuid::Uuid;

use super::WorkspaceBackup;

pub(super) struct WrittenBackup {
    pub(super) path: PathBuf,
    pub(super) bytes_written: usize,
}

pub(super) fn write_backup_file(
    backup: &WorkspaceBackup,
    output_dir: &Path,
    exported_at_unix: u64,
) -> Result<WrittenBackup> {
    let text = serde_json::to_string_pretty(backup).context("failed to render workspace backup")?;
    fs::create_dir_all(output_dir)
        .with_context(|| format!("failed to create backup directory {}", output_dir.display()))?;
    let path = next_backup_path(output_dir, exported_at_unix);
    let temp_path = output_dir.join(format!(
        "neonexus-backup-{exported_at_unix}-{}.tmp",
        Uuid::new_v4().simple()
    ));

    // Create the temporary file with owner-only permissions before writing so
    // the backup payload is never briefly readable with umask defaults, then
    // sync and atomically rename into place.
    let write_result = (|| -> Result<()> {
        let mut file = create_restricted_temp_file(&temp_path)?;
        file.write_all(text.as_bytes())
            .with_context(|| format!("failed to write backup {}", path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to sync backup {}", path.display()))?;
        drop(file);
        fs::rename(&temp_path, &path)
            .with_context(|| format!("failed to finalize backup {}", path.display()))?;
        Ok(())
    })();

    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }

    Ok(WrittenBackup {
        path,
        bytes_written: text.len(),
    })
}

fn next_backup_path(output_dir: &Path, exported_at_unix: u64) -> PathBuf {
    let primary = output_dir.join(format!("neonexus-backup-{exported_at_unix}.json"));
    if !primary.exists() {
        return primary;
    }
    let mut seq = 1u64;
    loop {
        let candidate = output_dir.join(format!("neonexus-backup-{exported_at_unix}-{seq}.json"));
        if !candidate.exists() {
            return candidate;
        }
        seq += 1;
    }
}

#[cfg(unix)]
fn create_restricted_temp_file(path: &Path) -> Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("failed to create temporary backup {}", path.display()))
}

/// Windows inherits the containing directory's ACL, which the operator chooses
/// when they pick an export directory; there is no mode to set here.
#[cfg(not(unix))]
fn create_restricted_temp_file(path: &Path) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("failed to create temporary backup {}", path.display()))
}
