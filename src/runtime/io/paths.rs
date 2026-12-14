use std::path::{Path, PathBuf};

use anyhow::Result;

pub(in crate::runtime) fn verified_source_path(path: &Path) -> Result<PathBuf> {
    let canonical = match path.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("runtime package source {} was not found", path.display())
        }
        Err(error) => anyhow::bail!(
            "runtime package source {} could not be inspected ({error})",
            path.display()
        ),
    };
    if !canonical.is_file() {
        anyhow::bail!(
            "runtime package source {} is not a file",
            canonical.display()
        );
    }
    Ok(canonical)
}
