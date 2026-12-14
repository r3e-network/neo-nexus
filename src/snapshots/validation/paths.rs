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
    if !canonical.is_file() {
        anyhow::bail!("snapshot source {} is not a file", canonical.display());
    }
    Ok(canonical)
}
