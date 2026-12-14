use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use super::directories::ensure_real_directory_exists;

/// A plugin tree that has replaced the target directory, with whatever was
/// there before held aside until the caller commits.
///
/// Deleting the previous package immediately after the rename meant a caller
/// that could not finish its own bookkeeping — recording the installation, most
/// often — had already lost the package it replaced. The caller commits once
/// everything else succeeded, or rolls back to the directory as it was.
pub(in crate::plugins) struct PublishedPlugin {
    target_dir: PathBuf,
    backup_dir: PathBuf,
    moved_existing: bool,
}

impl PublishedPlugin {
    /// Keep the published tree and discard the previous package, if any.
    ///
    /// The new tree is already in place. A backup that cannot be removed — a
    /// file another process still holds open, most often — is leftover state,
    /// not a failed install: reporting an error here would leave the new
    /// package on disk with no installation record and no journal entry
    /// saying it happened.
    pub(in crate::plugins) fn commit(self) {
        if !self.moved_existing {
            return;
        }
        if let Err(error) = fs::remove_dir_all(&self.backup_dir) {
            log::warn!(
                "Plugin backup {} could not be removed after a successful install: {error}",
                self.backup_dir.display()
            );
        }
    }

    /// Put the plugin directory back as it was before the publish and return
    /// the error to report in place of the commit failure.
    ///
    /// The new tree is removed first so the previous directory can return to
    /// its name. If either step fails the message says what is still on disk
    /// and where, rather than leaving the operator to find the old package
    /// under a backup name with nothing pointing at it.
    pub(in crate::plugins) fn rollback(self, commit_error: anyhow::Error) -> anyhow::Error {
        let failure = format!("the plugin package could not be committed: {commit_error}");
        match fs::remove_dir_all(&self.target_dir) {
            Ok(()) => {
                if !self.moved_existing {
                    return anyhow::anyhow!(
                        "{failure}; the published package was removed, so no package is installed"
                    );
                }
                match fs::rename(&self.backup_dir, &self.target_dir) {
                    Ok(()) => anyhow::anyhow!(
                        "{failure}; the previous package was put back at {}",
                        self.target_dir.display()
                    ),
                    Err(restore_error) => anyhow::anyhow!(
                        "{failure}; the published package was removed, but the previous package could not be put back at {} ({restore_error}); it is still at {}",
                        self.target_dir.display(),
                        self.backup_dir.display()
                    ),
                }
            }
            Err(remove_error) => {
                if self.moved_existing {
                    anyhow::anyhow!(
                        "{failure}; the published package could not be removed from {} ({remove_error}); the previous package is still at {}",
                        self.target_dir.display(),
                        self.backup_dir.display()
                    )
                } else {
                    anyhow::anyhow!(
                        "{failure}; the published package could not be removed from {} ({remove_error})",
                        self.target_dir.display()
                    )
                }
            }
        }
    }
}

pub(in crate::plugins) fn publish_plugin_directory(
    staging_dir: &Path,
    target_dir: &Path,
    backup_dir: &Path,
) -> Result<PublishedPlugin> {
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

    Ok(PublishedPlugin {
        target_dir: target_dir.to_path_buf(),
        backup_dir: backup_dir.to_path_buf(),
        moved_existing,
    })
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
