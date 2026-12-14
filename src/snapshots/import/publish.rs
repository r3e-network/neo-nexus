use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use super::paths::{
    create_safe_directory_tracking, prepare_archive_file_parent, prepare_new_archive_file,
    validate_new_archive_file, validate_safe_target_directory,
};

pub(super) fn publish_staged_import(staging_dir: &Path, import_dir: &Path) -> Result<()> {
    preflight_staged_import(staging_dir, staging_dir, import_dir)?;
    publish_entries_with_rollback(staging_dir, staging_dir, import_dir)
}

/// Move the staged tree into `import_dir`, and take back everything it has
/// already moved if any single entry cannot be placed.
///
/// Filling a directory a node already owns can only be done one entry at a
/// time, but a half-published tree is worse than none: the node would read a
/// chain data directory that is missing files, and applying the snapshot again
/// would be refused because the entries that did land are already there.
fn publish_entries_with_rollback(root: &Path, current: &Path, import_dir: &Path) -> Result<()> {
    let mut journal = PublishJournal::default();
    match publish_staged_import_entries(root, current, import_dir, &mut journal) {
        Ok(()) => Ok(()),
        Err(error) => Err(journal.rollback(error, import_dir)),
    }
}

fn preflight_staged_import(root: &Path, current: &Path, import_dir: &Path) -> Result<()> {
    for entry in sorted_staged_entries(current)? {
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .context("staged snapshot path escaped its root")?;
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("failed to inspect staged snapshot {}", path.display()))?;
        if metadata.file_type().is_symlink() {
            anyhow::bail!("staged snapshot contains a symbolic link");
        }
        if metadata.is_dir() {
            validate_safe_target_directory(import_dir, relative)?;
            preflight_staged_import(root, &path, import_dir)?;
        } else if metadata.is_file() {
            validate_new_archive_file(import_dir, relative)?;
        } else {
            anyhow::bail!(
                "staged snapshot entry {} is not a regular file",
                relative.display()
            );
        }
    }
    Ok(())
}

fn publish_staged_import_entries(
    root: &Path,
    current: &Path,
    import_dir: &Path,
    journal: &mut PublishJournal,
) -> Result<()> {
    for entry in sorted_staged_entries(current)? {
        let path = entry.path();
        let relative = path
            .strip_prefix(root)
            .context("staged snapshot path escaped its root")?;
        let metadata = fs::symlink_metadata(&path)
            .with_context(|| format!("failed to inspect staged snapshot {}", path.display()))?;
        if metadata.is_dir() {
            let (_directory, created) = create_safe_directory_tracking(import_dir, relative)?;
            journal.record_directories(created);
            publish_staged_import_entries(root, &path, import_dir, journal)?;
        } else if metadata.is_file() {
            journal.record_directories(prepare_archive_file_parent(import_dir, relative)?);
            let target = prepare_new_archive_file(import_dir, relative)?;
            fs::rename(&path, &target).with_context(|| {
                format!(
                    "failed to move staged snapshot {} to {}",
                    path.display(),
                    target.display()
                )
            })?;
            journal.record_file(target);
        }
    }
    Ok(())
}

/// Read a staged directory in a fixed order, so that what a failed publish
/// leaves behind — and which entry it reports — does not depend on the order
/// the file system happens to hand entries back in.
fn sorted_staged_entries(current: &Path) -> Result<Vec<fs::DirEntry>> {
    let mut entries = fs::read_dir(current)
        .with_context(|| format!("failed to read staged snapshot {}", current.display()))?
        .collect::<std::io::Result<Vec<_>>>()
        .context("failed to read staged snapshot entry")?;
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

/// What a publish has put into the node's data directory so far.
#[derive(Default)]
struct PublishJournal {
    files: Vec<PathBuf>,
    directories: Vec<PathBuf>,
}

impl PublishJournal {
    fn record_file(&mut self, path: PathBuf) {
        self.files.push(path);
    }

    fn record_directories(&mut self, created: Vec<PathBuf>) {
        for directory in created {
            if !self.directories.contains(&directory) {
                self.directories.push(directory);
            }
        }
    }

    /// Remove everything this publish moved or created, and say so plainly
    /// when some of it could not be removed.
    fn rollback(self, error: anyhow::Error, import_dir: &Path) -> anyhow::Error {
        let mut leftovers = Vec::new();
        for file in self.files.iter().rev() {
            if let Err(failure) = fs::remove_file(file) {
                if failure.kind() != ErrorKind::NotFound {
                    leftovers.push(format!("{} ({failure})", file.display()));
                }
            }
        }
        for directory in self.directories.iter().rev() {
            if let Err(failure) = fs::remove_dir(directory) {
                if failure.kind() != ErrorKind::NotFound {
                    leftovers.push(format!("{} ({failure})", directory.display()));
                }
            }
        }
        if leftovers.is_empty() {
            return error.context(format!(
                "the snapshot was not applied and nothing was left in {}",
                import_dir.display()
            ));
        }
        error.context(format!(
            "the snapshot was not applied, and NeoNexus could not remove everything it had already moved into {}: {}; delete those before applying the snapshot again",
            import_dir.display(),
            leftovers.join(", ")
        ))
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/snapshots/import/publish/tests.rs"]
mod tests;
