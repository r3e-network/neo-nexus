use std::{
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::Path,
};

use anyhow::{Context, Result};

use super::tracker::ArchiveImportTracker;
use crate::snapshots::import::paths::temporary_import_path;

pub(super) fn copy_archive_file(
    reader: &mut impl Read,
    target: &Path,
    tracker: &mut ArchiveImportTracker,
) -> Result<()> {
    tracker.reserve_file()?;
    let temp_path = temporary_import_path(target);
    match fs::symlink_metadata(&temp_path) {
        Ok(_) => fs::remove_file(&temp_path).with_context(|| {
            format!(
                "failed to remove stale snapshot import file {}",
                temp_path.display()
            )
        })?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "failed to inspect snapshot import file {}",
                    temp_path.display()
                )
            });
        }
    }
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .with_context(|| format!("failed to create snapshot import {}", temp_path.display()))?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .context("failed to read snapshot archive entry")?;
        if read == 0 {
            break;
        }
        tracker.reserve_bytes(read as u64)?;
        output
            .write_all(&buffer[..read])
            .with_context(|| format!("failed to write snapshot import {}", temp_path.display()))?;
    }
    output
        .sync_all()
        .with_context(|| format!("failed to sync snapshot import {}", temp_path.display()))?;
    if let Err(error) = ensure_import_target_absent(target, fs::symlink_metadata(target)) {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    fs::rename(&temp_path, target).with_context(|| {
        format!(
            "failed to publish snapshot import {} to {}",
            temp_path.display(),
            target.display()
        )
    })
}

/// Whether the publish target is still free after the archive entry was written.
///
/// A dangling link or an unreadable entry is not free: replacing one would
/// silently discard the link, and a failed stat must not be read as absence.
fn ensure_import_target_absent(
    target: &Path,
    metadata: std::io::Result<fs::Metadata>,
) -> Result<()> {
    match metadata {
        Ok(_) => anyhow::bail!("snapshot import target {} already exists", target.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error)
            .with_context(|| format!("failed to inspect import target {}", target.display())),
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/snapshots/import/archive/copy.rs"]
mod tests;
