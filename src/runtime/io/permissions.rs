use std::{fs, path::Path};

use anyhow::Result;

#[cfg(unix)]
pub(in crate::runtime) fn make_executable(path: &Path) -> Result<()> {
    use anyhow::Context;
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = installed_runtime_metadata(path)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).with_context(|| {
        format!(
            "failed to mark runtime binary executable {}",
            path.display()
        )
    })
}

#[cfg(not(unix))]
pub(in crate::runtime) fn make_executable(path: &Path) -> Result<()> {
    installed_runtime_metadata(path).map(|_| ())
}

/// Read the metadata of an installed runtime binary and classify what was found.
///
/// On Windows `make_executable` used `Path::is_file()`, which answered false
/// for a directory and for a path whose metadata could not be read, reporting
/// both as a binary that was not installed. Absence keeps that wording; another
/// kind says it is not a file, and an inspection failure names the reason.
fn installed_runtime_metadata(path: &Path) -> Result<fs::Metadata> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(metadata),
        Ok(_) => anyhow::bail!("runtime binary {} is not a file", path.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("runtime binary {} was not installed", path.display())
        }
        Err(error) => anyhow::bail!(
            "runtime binary {} could not be inspected ({error})",
            path.display()
        ),
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/runtime/io/permissions.rs"]
mod tests;
