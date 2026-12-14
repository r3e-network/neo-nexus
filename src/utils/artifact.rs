//! Publish a set of small files as one unit.
//!
//! Every artifact NeoNexus hands to someone else — a readiness report, an event
//! journal export, a launch-pack validation, a release package — is more than
//! one file, and writing them one after another with `fs::write` has three
//! failure modes that all end with an operator holding something that looks
//! complete and is not:
//!
//! * `fs::write` truncates before it writes, so a reader can see a half-written
//!   file, and a process that dies mid-write leaves one that parses as nothing.
//! * The first file is published before the second is even rendered, so a
//!   failure on the second leaves a report with no machine-readable half.
//! * Replacing a file the previous export left destroys it, so a failure can
//!   take the old export with it.
//!
//! [`publish_file_set`] renders nothing itself: the caller hands it the bytes
//! of every file, and it stages them all under temporary names, refuses before
//! writing anything if a published name is held by something that is not a
//! regular file, and only then takes the published names — moving any existing
//! file aside rather than deleting it, so a failure part-way through puts the
//! previous set back and says what is left to do.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

/// One file of a set: where it waits, and the name it will answer to.
#[derive(Debug, Clone)]
pub struct StagedPath {
    pub temp: PathBuf,
    pub published: PathBuf,
}

/// The paths of a set whose names are known and whose bytes are not written.
///
/// The temporary name is unique so two publishers working in one directory
/// cannot stage over each other and publish a mixture of both.
pub fn staged_path(output_dir: &Path, file_name: &str) -> StagedPath {
    StagedPath {
        temp: output_dir.join(format!("{file_name}.{}.tmp", uuid::Uuid::new_v4().simple())),
        published: output_dir.join(file_name),
    }
}

/// Refuse before anything is written if a published name is held by something
/// that is not a regular file.
///
/// The name is inspected without following links. `Path::exists` and
/// `Path::is_file` both follow them, so a link to a regular file passed this
/// check and publishing then renamed the link aside and deleted it — an
/// operator who had pointed a published name somewhere else found a regular
/// file there and no link. A link whose target is gone read as nothing there
/// at all, so it was neither refused nor set aside and a rollback could not
/// put it back.
pub fn ensure_replaceable<'a>(staged: impl IntoIterator<Item = &'a StagedPath>) -> Result<()> {
    for file in staged {
        publish_target_is_file(&file.published, fs::symlink_metadata(&file.published))?;
    }
    Ok(())
}

/// Whether a published name already holds a regular file.
///
/// Only NotFound means the name is free. A link or anything else that is not a
/// regular file is refused, and a metadata failure is returned rather than read
/// as absence — including when the check runs again after the set was staged.
fn publish_target_is_file(
    published: &Path,
    metadata: std::io::Result<fs::Metadata>,
) -> Result<bool> {
    match metadata {
        Ok(metadata) => {
            anyhow::ensure!(
                metadata.is_file(),
                "refusing to replace {}: it exists and is not a regular file",
                published.display()
            );
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => {
            Err(anyhow::Error::new(error)
                .context(format!("failed to inspect {}", published.display())))
        }
    }
}

/// Remove whatever is still waiting under a temporary name.
pub fn discard<'a>(staged: impl IntoIterator<Item = &'a StagedPath>) {
    for file in staged {
        if file.temp.exists() {
            let _ = fs::remove_file(&file.temp);
        }
    }
}

/// Take the published names, replacing whatever an earlier set left.
///
/// An existing file is moved aside rather than deleted, so a failure part-way
/// through can put it back.
pub fn publish_staged<'a>(staged: impl IntoIterator<Item = &'a StagedPath>) -> Result<()> {
    let staged: Vec<&StagedPath> = staged.into_iter().collect();
    let mut replaced: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut published: Vec<PathBuf> = Vec::new();
    for file in &staged {
        if let Err(error) = publish_one(file, &mut replaced, &mut published) {
            return Err(error.context(roll_back(&staged, &published, &replaced)));
        }
    }
    for (_, set_aside) in &replaced {
        let _ = fs::remove_file(set_aside);
    }
    Ok(())
}

/// Write a whole set under temporary names and take the published names only
/// once every file exists. Returns the published paths in the order given.
pub fn publish_file_set<const N: usize>(
    output_dir: &Path,
    files: &[(&str, &[u8]); N],
) -> Result<[PathBuf; N]> {
    let staged: [StagedPath; N] =
        std::array::from_fn(|index| staged_path(output_dir, files[index].0));
    ensure_replaceable(&staged)?;
    for ((file_name, bytes), file) in files.iter().zip(staged.iter()) {
        if let Err(error) =
            fs::write(&file.temp, bytes).with_context(|| format!("failed to stage {file_name}"))
        {
            discard(&staged);
            return Err(error);
        }
    }
    publish_staged(&staged)?;
    Ok(std::array::from_fn(|index| staged[index].published.clone()))
}

fn publish_one(
    file: &StagedPath,
    replaced: &mut Vec<(PathBuf, PathBuf)>,
    published: &mut Vec<PathBuf>,
) -> Result<()> {
    if publish_target_is_file(&file.published, fs::symlink_metadata(&file.published))? {
        let set_aside = set_aside_path(&file.published);
        fs::rename(&file.published, &set_aside).with_context(|| {
            format!(
                "failed to set aside the existing {}",
                file.published.display()
            )
        })?;
        replaced.push((file.published.clone(), set_aside));
    }
    fs::rename(&file.temp, &file.published)
        .with_context(|| format!("failed to publish {}", file.published.display()))?;
    published.push(file.published.clone());
    Ok(())
}

/// Undo a partial publish and say what is left for an operator to do.
fn roll_back(
    staged: &[&StagedPath],
    published: &[PathBuf],
    replaced: &[(PathBuf, PathBuf)],
) -> String {
    let mut notes = Vec::new();
    for path in published.iter().rev() {
        if let Err(error) = fs::remove_file(path) {
            notes.push(format!("{} could not be removed: {error}", path.display()));
        }
    }
    for (path, set_aside) in replaced.iter().rev() {
        if let Err(error) = fs::rename(set_aside, path) {
            notes.push(format!(
                "the previous {} could not be restored and is kept at {}: {error}",
                path.display(),
                set_aside.display()
            ));
        }
    }
    discard(staged.iter().copied());
    if notes.is_empty() {
        "nothing was published and the previous files are intact".to_string()
    } else {
        format!(
            "nothing was published; rollback left work to do: {}",
            notes.join("; ")
        )
    }
}

fn set_aside_path(published: &Path) -> PathBuf {
    let mut name = published.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.previous", uuid::Uuid::new_v4().simple()));
    published.with_file_name(name)
}

#[cfg(test)]
#[path = "../../tests/unit/utils/artifact.rs"]
mod tests;
