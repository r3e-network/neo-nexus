use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

/// One completed workspace backup archive in the export directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupArchiveListing {
    pub file_name: String,
    pub bytes: u64,
    pub modified_at_unix: Option<u64>,
}

/// Every completed backup archive in the directory, newest first.
///
/// Temporary files, unrelated files and directories are skipped. A missing
/// directory has no archives; an entry that cannot be inspected is an error
/// rather than a silently skipped file.
pub fn list_backup_archives(input_dir: impl AsRef<Path>) -> Result<Vec<BackupArchiveListing>> {
    let input_dir = input_dir.as_ref();
    match fs::metadata(input_dir) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => anyhow::bail!("backup location {} is not a directory", input_dir.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => anyhow::bail!(
            "backup directory {} could not be inspected ({error})",
            input_dir.display()
        ),
    }
    let mut archives = Vec::new();
    for entry in fs::read_dir(input_dir)
        .with_context(|| format!("failed to read backup directory {}", input_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        let Some(order_key) = backup_order_key_from_path(&path) else {
            continue;
        };
        let metadata = match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("backup file {} could not be inspected", path.display())
                });
            }
        };
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        let modified_at_unix = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs());
        archives.push((
            order_key,
            BackupArchiveListing {
                file_name,
                bytes: metadata.len(),
                modified_at_unix,
            },
        ));
    }
    archives.sort_by(|(left, _), (right, _)| right.cmp(left));
    Ok(archives.into_iter().map(|(_, archive)| archive).collect())
}

/// Why a named workspace backup archive could not be opened for download.
///
/// A refused name and an archive that exists but cannot be read are different
/// answers: reporting the second as "not found" tells an operator the backup is
/// gone when the file is right there.
#[derive(Debug)]
pub enum BackupArchiveError {
    /// The name is not a listed backup archive, or no such file exists.
    Refused(String),
    /// The file exists but its directory entry or bytes could not be read.
    Unreadable(String),
}

impl BackupArchiveError {
    pub fn detail(&self) -> &str {
        match self {
            Self::Refused(message) | Self::Unreadable(message) => message,
        }
    }
}

/// Classify a metadata failure while looking for one named archive. Only
/// NotFound means the archive is absent; anything else is a read failure.
fn inspection_error(file_name: &str, error: std::io::Error) -> BackupArchiveError {
    if error.kind() == std::io::ErrorKind::NotFound {
        BackupArchiveError::Refused(format!("backup archive {file_name} does not exist"))
    } else {
        BackupArchiveError::Unreadable(format!(
            "backup archive {file_name} could not be inspected: {error}"
        ))
    }
}

/// Resolve one completed backup archive by its plain file name.
///
/// Only names `list_backup_archives` would list are accepted: a path with
/// components, another prefix, a temporary suffix, a directory or a symlink is
/// refused, so a download cannot address a file outside the export directory.
/// A metadata failure other than NotFound is reported as unreadable rather
/// than refused, so the caller can tell a missing archive from one it could
/// not inspect.
pub fn backup_archive_path(
    input_dir: impl AsRef<Path>,
    file_name: &str,
) -> std::result::Result<PathBuf, BackupArchiveError> {
    let input_dir = input_dir.as_ref();
    let mut components = Path::new(file_name).components();
    let plain = matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    );
    if !plain {
        return Err(BackupArchiveError::Refused(format!(
            "backup archive name {file_name:?} is not a plain file name"
        )));
    }
    let candidate = input_dir.join(file_name);
    if backup_order_key_from_path(&candidate).is_none() {
        return Err(BackupArchiveError::Refused(format!(
            "file {file_name:?} is not a workspace backup archive"
        )));
    }
    let metadata =
        fs::symlink_metadata(&candidate).map_err(|error| inspection_error(file_name, error))?;
    if !metadata.file_type().is_file() {
        return Err(BackupArchiveError::Refused(format!(
            "backup archive {file_name} is not a regular file"
        )));
    }
    Ok(candidate)
}

pub(super) fn latest_backup_path(input_dir: impl AsRef<Path>) -> Result<Option<PathBuf>> {
    let input_dir = input_dir.as_ref();
    match fs::metadata(input_dir) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => anyhow::bail!("backup location {} is not a directory", input_dir.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => anyhow::bail!(
            "backup directory {} could not be inspected ({error})",
            input_dir.display()
        ),
    }

    let mut latest: Option<((u64, u64), PathBuf)> = None;
    for entry in fs::read_dir(input_dir)
        .with_context(|| format!("failed to read backup directory {}", input_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !backup_file_is_listable(&path, fs::metadata(&path))? {
            continue;
        }
        let Some(order_key) = backup_order_key_from_path(&path) else {
            continue;
        };
        if latest
            .as_ref()
            .is_none_or(|(latest_key, _)| order_key > *latest_key)
        {
            latest = Some((order_key, path));
        }
    }

    Ok(latest.map(|(_, path)| path))
}

/// Whether a directory entry is a regular backup file that can be considered.
///
/// Only NotFound means there is nothing to consider. Any other metadata
/// failure is returned rather than read as a skipped entry, which could hide
/// a newer backup and let an older one win.
fn backup_file_is_listable(path: &Path, metadata: std::io::Result<fs::Metadata>) -> Result<bool> {
    match metadata {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error)
            .with_context(|| format!("backup file {} could not be inspected", path.display())),
    }
}
fn backup_order_key_from_path(path: &Path) -> Option<(u64, u64)> {
    let file_name = path.file_name()?.to_str()?;
    let body = file_name
        .strip_prefix("neonexus-backup-")?
        .strip_suffix(".json")?;
    if let Some((timestamp_raw, seq_raw)) = body.split_once('-') {
        let timestamp = timestamp_raw.parse::<u64>().ok()?;
        let seq = seq_raw.parse::<u64>().ok()?;
        return Some((timestamp, seq));
    }
    let timestamp = body.parse::<u64>().ok()?;
    Some((timestamp, 0))
}

#[cfg(test)]
#[path = "../../tests/unit/backup/discovery/tests.rs"]
mod tests;
