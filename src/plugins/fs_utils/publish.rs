use std::{fs, io::ErrorKind, path::Path};

use anyhow::{Context, Result};

use super::directories::ensure_real_directory_exists;

pub(in crate::plugins) fn replace_plugin_directory(
    staging_dir: &Path,
    target_dir: &Path,
    backup_dir: &Path,
) -> Result<()> {
    let mut moved_existing = false;
    if let Some(parent) = backup_dir.parent() {
        ensure_real_directory_exists(parent, "plugin backup directory")?;
    }

    match fs::symlink_metadata(target_dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                anyhow::bail!(
                    "plugin target {} is not a real directory",
                    target_dir.display()
                );
            }
            fs::rename(target_dir, backup_dir).with_context(|| {
                format!(
                    "failed to move existing plugin {} to backup {}",
                    target_dir.display(),
                    backup_dir.display()
                )
            })?;
            moved_existing = true;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| {
                format!("failed to inspect plugin target {}", target_dir.display())
            });
        }
    }

    if let Err(error) = fs::rename(staging_dir, target_dir) {
        let restore = if moved_existing {
            Some(fs::rename(backup_dir, target_dir))
        } else {
            None
        };
        return Err(publish_failure(
            error,
            staging_dir,
            target_dir,
            backup_dir,
            restore,
        ));
    }

    if moved_existing {
        // The new tree is already in place. A backup that cannot be removed — a
        // file another process still holds open, most often — is leftover state,
        // not a failed install: reporting an error here would leave the new
        // package on disk with no installation record and no journal entry
        // saying it happened.
        if let Err(error) = fs::remove_dir_all(backup_dir) {
            log::warn!(
                "Plugin backup {} could not be removed after a successful install: {error}",
                backup_dir.display()
            );
        }
    }
    Ok(())
}

/// The error a publish failure returns, saying what became of the package it
/// had moved aside.
///
/// The rollback used to be `let _ = fs::rename(..)`: a publish that failed and
/// then could not put the previous package back returned only the first error,
/// so the operator found the plugin directory gone with nothing saying it was
/// still on disk under the backup name.
fn publish_failure(
    error: std::io::Error,
    staging_dir: &Path,
    target_dir: &Path,
    backup_dir: &Path,
    restore: Option<std::io::Result<()>>,
) -> anyhow::Error {
    let failure = anyhow::Error::new(error).context(format!(
        "failed to publish plugin package {} to {}",
        staging_dir.display(),
        target_dir.display()
    ));
    match restore {
        None => failure,
        Some(Ok(())) => failure.context(format!(
            "the previous plugin directory was put back at {}",
            target_dir.display()
        )),
        Some(Err(restore_error)) => failure.context(format!(
            "the previous plugin directory could not be put back at {} ({restore_error}); it is still at {}",
            target_dir.display(),
            backup_dir.display()
        )),
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/plugins/publish.rs"]
mod tests;
