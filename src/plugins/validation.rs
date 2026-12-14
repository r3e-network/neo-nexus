use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::snapshots::normalize_sha256;

use super::model::PluginPackageManifest;

pub fn validate_plugin_package_manifest(manifest: &PluginPackageManifest) -> Result<()> {
    if manifest.label.trim().is_empty() {
        anyhow::bail!("plugin package label is required");
    }
    if manifest.source_path.as_os_str().is_empty() {
        anyhow::bail!("plugin package source path is required");
    }
    let source_name = manifest
        .source_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !source_name.ends_with(".zip") {
        anyhow::bail!("plugin package source must be a .zip file");
    }
    normalize_sha256(&manifest.expected_sha256)?;
    Ok(())
}

pub(super) fn verified_plugin_source(path: &Path) -> Result<PathBuf> {
    let canonical = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("plugin package source {} was not found", path.display())
        }
        Err(error) => anyhow::bail!(
            "plugin package source {} could not be inspected ({error})",
            path.display()
        ),
    };
    let metadata = std::fs::metadata(&canonical);
    verify_canonical_source(canonical, metadata)
}

/// Confirm a canonicalized plugin package path is a regular file.
///
/// The check after canonicalization used `is_file()`, which answers false for
/// a path whose metadata cannot be read, so a permission refusal or a removal
/// race read as the wrong kind instead of an inspection failure.
fn verify_canonical_source(
    canonical: PathBuf,
    metadata: std::io::Result<std::fs::Metadata>,
) -> Result<PathBuf> {
    match metadata {
        Ok(metadata) if metadata.is_file() => Ok(canonical),
        Ok(_) => anyhow::bail!(
            "plugin package source {} is not a file",
            canonical.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => anyhow::bail!(
            "plugin package source {} was not found",
            canonical.display()
        ),
        Err(error) => anyhow::bail!(
            "plugin package source {} could not be inspected ({error})",
            canonical.display()
        ),
    }
}

#[cfg(test)]
#[path = "../../tests/unit/plugins/validation.rs"]
mod tests;
