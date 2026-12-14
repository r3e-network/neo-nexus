use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;
use uuid::Uuid;

use super::super::io::write_zip_archive;

/// A name beside the published archive that no other export can collide with.
pub(in crate::support_bundle) fn staged_archive_path(archive_path: &Path) -> PathBuf {
    let file_name = archive_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("support-bundle.zip");
    archive_path.with_file_name(format!("{file_name}.{}.tmp", Uuid::new_v4().simple()))
}

/// Build the archive under its staged name, without publishing it.
///
/// Publishing used to happen here, before the bundle directory was renamed into
/// place: a failure in the digest or in that rename then left a published `.zip`
/// describing a bundle that was never published.
pub(in crate::support_bundle) fn write_support_bundle_archive(
    bundle_dir: &Path,
    staged_archive_path: &Path,
) -> Result<()> {
    let write_result = (|| -> Result<()> {
        write_zip_archive(bundle_dir, staged_archive_path)?;
        restrict_archive_permissions(staged_archive_path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(staged_archive_path);
    }
    write_result
}

#[cfg(unix)]
fn restrict_archive_permissions(path: &Path) -> Result<()> {
    use anyhow::Context;
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).with_context(|| {
        format!(
            "failed to restrict permissions on support bundle archive {}",
            path.display()
        )
    })
}

#[cfg(not(unix))]
fn restrict_archive_permissions(_path: &Path) -> Result<()> {
    Ok(())
}
