use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use crate::snapshots::sha256_file;

use super::super::archive::write_release_archive;
use super::draft::PackageDraft;

pub(super) fn resolve_binary_path(binary_path: &Path) -> Result<PathBuf> {
    let binary_path = binary_path
        .canonicalize()
        .with_context(|| format!("failed to resolve release binary {}", binary_path.display()))?;
    if !binary_path.is_file() {
        anyhow::bail!("release binary {} is not a file", binary_path.display());
    }
    Ok(binary_path)
}

pub(super) fn ensure_output_dir(output_dir: &Path) -> Result<()> {
    fs::create_dir_all(output_dir).with_context(|| {
        format!(
            "failed to create release package directory {}",
            output_dir.display()
        )
    })
}

/// One file of a release set, already written under a temporary name and
/// waiting to take the name an operator reads.
struct StagedFile {
    temp: PathBuf,
    published: PathBuf,
}

/// A complete release set that has not touched the published names yet.
///
/// The archive, its sidecar manifest and its checksum are all written first,
/// under temporary names, and the digest the manifest carries is taken from the
/// archive that is about to be published rather than from one that already is.
/// Nothing an operator reads changes until the whole set exists.
pub(super) struct StagedReleaseSet {
    archive: StagedFile,
    manifest: StagedFile,
    checksum: StagedFile,
    archive_sha256: String,
    archive_bytes: u64,
}

/// The names a published set now answers to.
pub(super) struct PublishedReleaseSet {
    pub archive_path: PathBuf,
    pub manifest_path: PathBuf,
    pub checksum_path: PathBuf,
    pub archive_sha256: String,
    pub archive_bytes: u64,
}

/// Write the whole set under temporary names and refuse before writing
/// anything if a published name is held by something that is not a file.
///
/// The refusal is the point: an archive published first and a manifest that
/// fails afterwards leaves a directory that looks complete and does not
/// verify, and it has already destroyed the package that was there.
pub(super) fn stage_release_set(
    output_dir: &Path,
    draft: &PackageDraft,
    archive_manifest_text: &str,
) -> Result<StagedReleaseSet> {
    let archive_file_name = draft.archive_file_name();
    let staged = StagedReleaseSet {
        archive: staged_file(output_dir, &archive_file_name),
        manifest: staged_file(output_dir, &draft.manifest_file_name()),
        checksum: staged_file(output_dir, &draft.checksum_file_name()),
        archive_sha256: String::new(),
        archive_bytes: 0,
    };
    for file in [&staged.archive, &staged.manifest, &staged.checksum] {
        anyhow::ensure!(
            !file.published.exists() || file.published.is_file(),
            "refusing to replace {}: it exists and is not a regular file",
            file.published.display()
        );
    }
    match stage_contents(&staged, draft, archive_manifest_text, &archive_file_name) {
        Ok((archive_sha256, archive_bytes)) => Ok(StagedReleaseSet {
            archive_sha256,
            archive_bytes,
            ..staged
        }),
        Err(error) => {
            discard_temporaries([&staged.archive, &staged.manifest, &staged.checksum]);
            Err(error)
        }
    }
}

/// Take the published names, replacing whatever an earlier package left.
///
/// A published file is moved aside rather than deleted, so a failure part-way
/// through can put the previous package back. An operator who re-packages a
/// version and hits a failure keeps the package they already had, instead of a
/// directory holding a new archive beside the manifest and checksum of the old
/// one — a set that looks complete and does not verify.
pub(super) fn publish_release_set(staged: StagedReleaseSet) -> Result<PublishedReleaseSet> {
    let StagedReleaseSet {
        archive,
        manifest,
        checksum,
        archive_sha256,
        archive_bytes,
    } = staged;
    let files = [archive, manifest, checksum];
    let mut replaced: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut published: Vec<PathBuf> = Vec::new();
    for file in &files {
        if let Err(error) = publish_file(file, &mut replaced, &mut published) {
            return Err(error.context(roll_back(&files, &published, &replaced)));
        }
    }
    for (_, set_aside) in &replaced {
        let _ = fs::remove_file(set_aside);
    }

    let [archive, manifest, checksum] = files;
    Ok(PublishedReleaseSet {
        archive_path: archive.published,
        manifest_path: manifest.published,
        checksum_path: checksum.published,
        archive_sha256,
        archive_bytes,
    })
}

fn stage_contents(
    staged: &StagedReleaseSet,
    draft: &PackageDraft,
    archive_manifest_text: &str,
    archive_file_name: &str,
) -> Result<(String, u64)> {
    write_release_archive(
        &staged.archive.temp,
        draft.binary_path(),
        draft.binary_name(),
        archive_manifest_text,
    )?;
    // The digest has to describe the archive this call is about to publish.
    // Taking it after the publish would let the set carry a manifest for
    // whatever the directory happened to hold by then.
    let (archive_sha256, archive_bytes) = sha256_file(&staged.archive.temp)?;
    let manifest_text =
        draft.sidecar_manifest_text(archive_file_name, &archive_sha256, archive_bytes)?;
    fs::write(&staged.manifest.temp, manifest_text.as_bytes()).with_context(|| {
        format!(
            "failed to stage release package manifest {}",
            staged.manifest.temp.display()
        )
    })?;
    fs::write(
        &staged.checksum.temp,
        format!("{archive_sha256}  {archive_file_name}\n").as_bytes(),
    )
    .with_context(|| {
        format!(
            "failed to stage release package checksum {}",
            staged.checksum.temp.display()
        )
    })?;
    Ok((archive_sha256, archive_bytes))
}

fn publish_file(
    file: &StagedFile,
    replaced: &mut Vec<(PathBuf, PathBuf)>,
    published: &mut Vec<PathBuf>,
) -> Result<()> {
    if file.published.exists() {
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
    files: &[StagedFile; 3],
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
    discard_temporaries(files);
    if notes.is_empty() {
        "the release package was not published and the previous one is intact".to_string()
    } else {
        format!(
            "the release package was not published; rollback left work to do: {}",
            notes.join("; ")
        )
    }
}

fn discard_temporaries<'a>(files: impl IntoIterator<Item = &'a StagedFile>) {
    for file in files {
        if file.temp.exists() {
            let _ = fs::remove_file(&file.temp);
        }
    }
}

fn staged_file(output_dir: &Path, published_name: &str) -> StagedFile {
    StagedFile {
        temp: output_dir.join(format!("{published_name}.tmp")),
        published: output_dir.join(published_name),
    }
}

fn set_aside_path(published: &Path) -> PathBuf {
    let mut name = published.file_name().unwrap_or_default().to_os_string();
    name.push(".previous");
    published.with_file_name(name)
}
