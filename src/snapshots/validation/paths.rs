use std::path::{Path, PathBuf};

use anyhow::Result;

pub(in crate::snapshots) fn verified_source_path(path: &Path) -> Result<PathBuf> {
    let canonical = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("snapshot source {} was not found", path.display())
        }
        Err(error) => anyhow::bail!(
            "snapshot source {} could not be inspected ({error})",
            path.display()
        ),
    };
    let metadata = std::fs::metadata(&canonical);
    verify_canonical_source(canonical, metadata)
}

/// Confirm a canonicalized snapshot source is a regular file.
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
        Ok(_) => anyhow::bail!("snapshot source {} is not a file", canonical.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("snapshot source {} was not found", canonical.display())
        }
        Err(error) => anyhow::bail!(
            "snapshot source {} could not be inspected ({error})",
            canonical.display()
        ),
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/snapshots/validation/paths.rs"]
mod tests;
