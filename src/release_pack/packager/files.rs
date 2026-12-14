use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use crate::{
    snapshots::sha256_file,
    utils::artifact::{discard, ensure_replaceable, publish_staged, staged_path, StagedPath},
};

use super::super::archive::write_release_archive;
use super::draft::PackageDraft;

const ARCHIVE: usize = 0;
const MANIFEST: usize = 1;
const CHECKSUM: usize = 2;

pub(super) fn resolve_binary_path(binary_path: &Path) -> Result<PathBuf> {
    let binary_path = binary_path
        .canonicalize()
        .with_context(|| format!("failed to resolve release binary {}", binary_path.display()))?;
    let metadata = fs::metadata(&binary_path);
    verify_canonical_binary(binary_path, metadata)
}

/// Confirm a resolved release binary is a regular file.
///
/// The check after canonicalization used `is_file()`, which answers false for
/// a path whose metadata cannot be read, so a permission refusal or a removal
/// race read as the wrong kind instead of an inspection failure.
fn verify_canonical_binary(
    binary_path: PathBuf,
    metadata: std::io::Result<fs::Metadata>,
) -> Result<PathBuf> {
    match metadata {
        Ok(metadata) if metadata.is_file() => Ok(binary_path),
        Ok(_) => anyhow::bail!("release binary {} is not a file", binary_path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("release binary {} was not found", binary_path.display())
        }
        Err(error) => anyhow::bail!(
            "release binary {} could not be inspected ({error})",
            binary_path.display()
        ),
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/release_pack/packager/files.rs"]
mod tests;

pub(super) fn ensure_output_dir(output_dir: &Path) -> Result<()> {
    fs::create_dir_all(output_dir).with_context(|| {
        format!(
            "failed to create release package directory {}",
            output_dir.display()
        )
    })
}

/// A complete release set that has not touched the published names yet.
///
/// The archive, its sidecar manifest and its checksum are all written first,
/// under temporary names, and the digest the manifest carries is taken from the
/// archive that is about to be published rather than from one that already is.
pub(super) struct StagedReleaseSet {
    paths: [StagedPath; 3],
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
    let paths = [
        staged_path(output_dir, &archive_file_name),
        staged_path(output_dir, &draft.manifest_file_name()),
        staged_path(output_dir, &draft.checksum_file_name()),
    ];
    ensure_replaceable(&paths)?;
    match stage_contents(&paths, draft, archive_manifest_text, &archive_file_name) {
        Ok((archive_sha256, archive_bytes)) => Ok(StagedReleaseSet {
            paths,
            archive_sha256,
            archive_bytes,
        }),
        Err(error) => {
            discard(&paths);
            Err(error)
        }
    }
}

pub(super) fn publish_release_set(staged: StagedReleaseSet) -> Result<PublishedReleaseSet> {
    let StagedReleaseSet {
        paths,
        archive_sha256,
        archive_bytes,
    } = staged;
    publish_staged(&paths)?;
    let [archive, manifest, checksum] = paths;
    Ok(PublishedReleaseSet {
        archive_path: archive.published,
        manifest_path: manifest.published,
        checksum_path: checksum.published,
        archive_sha256,
        archive_bytes,
    })
}

fn stage_contents(
    paths: &[StagedPath; 3],
    draft: &PackageDraft,
    archive_manifest_text: &str,
    archive_file_name: &str,
) -> Result<(String, u64)> {
    write_release_archive(
        &paths[ARCHIVE].temp,
        draft.binary_path(),
        draft.binary_name(),
        archive_manifest_text,
    )?;
    // The digest has to describe the archive this call is about to publish.
    // Taking it after the publish would let the set carry a manifest for
    // whatever the directory happened to hold by then.
    let (archive_sha256, archive_bytes) = sha256_file(&paths[ARCHIVE].temp)?;
    let manifest_text =
        draft.sidecar_manifest_text(archive_file_name, &archive_sha256, archive_bytes)?;
    fs::write(&paths[MANIFEST].temp, manifest_text.as_bytes()).with_context(|| {
        format!(
            "failed to stage release package manifest {}",
            paths[MANIFEST].published.display()
        )
    })?;
    fs::write(
        &paths[CHECKSUM].temp,
        format!("{archive_sha256}  {archive_file_name}\n").as_bytes(),
    )
    .with_context(|| {
        format!(
            "failed to stage release package checksum {}",
            paths[CHECKSUM].published.display()
        )
    })?;
    Ok((archive_sha256, archive_bytes))
}
