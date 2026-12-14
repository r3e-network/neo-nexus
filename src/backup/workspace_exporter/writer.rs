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
    let path = next_backup_path(output_dir, exported_at_unix)?;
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

fn next_backup_path(output_dir: &Path, exported_at_unix: u64) -> Result<PathBuf> {
    let primary = output_dir.join(format!("neonexus-backup-{exported_at_unix}.json"));
    if !backup_name_is_taken(&primary)? {
        return Ok(primary);
    }
    let mut seq = 1u64;
    loop {
        let candidate = output_dir.join(format!("neonexus-backup-{exported_at_unix}-{seq}.json"));
        if !backup_name_is_taken(&candidate)? {
            return Ok(candidate);
        }
        seq += 1;
    }
}

/// Whether a backup file name in the output directory is already occupied.
///
/// Only NotFound means the name is free. Any other stat failure is returned
/// rather than read as an empty slot, which could hand out a name already
/// taken by a backup this run never saw.
fn backup_name_is_taken(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error)
            .with_context(|| format!("backup path {} could not be inspected", path.display())),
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

/// Windows has no mode to set, so a file created here inherits the export
/// directory's ACL — and under a default user profile that lets other local
/// accounts read it. The archive is plaintext: node inventory, wallet profile
/// records and event text. It gets the same owner-only protection the workspace
/// gives a config that holds a wallet unlock password, before anything is
/// written to it.
#[cfg(windows)]
fn create_restricted_temp_file(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("failed to create temporary backup {}", path.display()))?;
    crate::secret_file::protect_secret(path).with_context(|| {
        format!(
            "failed to restrict backup permissions for {}",
            path.display()
        )
    })?;
    Ok(file)
}

/// A platform with neither a mode nor an ACL model this build knows how to
/// restrict: the file inherits whatever the directory grants.
#[cfg(not(any(unix, windows)))]
fn create_restricted_temp_file(path: &Path) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("failed to create temporary backup {}", path.display()))
}

#[cfg(test)]
#[path = "../../../tests/unit/backup/workspace_exporter/writer.rs"]
mod tests;
