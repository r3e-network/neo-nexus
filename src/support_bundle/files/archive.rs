use std::{fs, path::Path};

use anyhow::{Context, Result};
use uuid::Uuid;

use super::super::io::write_zip_archive;

pub(in crate::support_bundle) fn publish_support_bundle_archive(
    bundle_dir: &Path,
    archive_path: &Path,
) -> Result<()> {
    let file_name = archive_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("support-bundle.zip");
    let temp_archive_path =
        archive_path.with_file_name(format!("{file_name}.{}.tmp", Uuid::new_v4().simple()));
    let publish_result = (|| -> Result<()> {
        write_zip_archive(bundle_dir, &temp_archive_path)?;
        restrict_archive_permissions(&temp_archive_path)?;
        fs::rename(&temp_archive_path, archive_path).with_context(|| {
            format!(
                "failed to publish support bundle archive {}",
                archive_path.display()
            )
        })?;
        Ok(())
    })();
    if publish_result.is_err() {
        let _ = fs::remove_file(&temp_archive_path);
    }
    publish_result
}

#[cfg(unix)]
fn restrict_archive_permissions(path: &Path) -> Result<()> {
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
