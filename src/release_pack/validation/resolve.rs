use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

/// Refuse a required release-pack path that is not an existing regular file.
///
/// Callers asked `is_file()`, which answers false both for a missing path and
/// for one that exists as a directory or whose metadata cannot be read. Only
/// the first is absence; the other two say what was actually found, so an
/// operator does not go looking for a file that is right there.
pub(in crate::release_pack) fn require_regular_file(
    path: &Path,
    label: &str,
    absent: String,
) -> Result<()> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(()),
        Ok(_) => anyhow::bail!("{label} {} is not a regular file", path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => anyhow::bail!(absent),
        Err(error) => anyhow::bail!(
            "{label} {} could not be inspected ({error})",
            path.display()
        ),
    }
}

pub(in crate::release_pack) fn resolve_release_manifest(input: &Path) -> Result<PathBuf> {
    match fs::metadata(input) {
        Ok(metadata) if metadata.is_dir() => return resolve_manifest_from_directory(input),
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => anyhow::bail!(
            "release package input {} could not be inspected ({error})",
            input.display()
        ),
    }

    if is_release_manifest_path(input) {
        return Ok(input.to_path_buf());
    }

    if input.extension().and_then(|extension| extension.to_str()) == Some("zip") {
        return resolve_manifest_from_archive(input);
    }

    anyhow::bail!(
        "release package input must be a dist directory, .manifest.json, or .zip: {}",
        input.display()
    )
}

fn resolve_manifest_from_directory(input: &Path) -> Result<PathBuf> {
    let manifests = fs::read_dir(input)
        .with_context(|| format!("failed to inspect release directory {}", input.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("failed to inspect release directory {}", input.display()))?
        .into_iter()
        .filter(|path| is_release_manifest_path(path))
        .collect::<Vec<_>>();

    match manifests.as_slice() {
        [manifest] => Ok(manifest.clone()),
        [] => anyhow::bail!("release directory {} has no manifest", input.display()),
        _ => anyhow::bail!(
            "release directory {} has multiple manifests; pass one manifest explicitly",
            input.display()
        ),
    }
}

fn resolve_manifest_from_archive(input: &Path) -> Result<PathBuf> {
    let archive_name = input
        .file_name()
        .and_then(|file_name| file_name.to_str())
        .context("release archive path must be valid UTF-8")?;
    let manifest_name = archive_name.trim_end_matches(".zip").to_string() + ".manifest.json";
    let manifest_path = input.parent().map_or_else(
        || PathBuf::from(&manifest_name),
        |parent| parent.join(&manifest_name),
    );
    require_regular_file(
        &manifest_path,
        "release sidecar manifest",
        format!(
            "release archive {} has no sidecar manifest {}",
            input.display(),
            manifest_path.display()
        ),
    )?;
    Ok(manifest_path)
}

fn is_release_manifest_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|file_name| file_name.to_str())
        .is_some_and(|file_name| file_name.ends_with(".manifest.json"))
}
