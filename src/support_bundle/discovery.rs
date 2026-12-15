use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result};

/// One exported support bundle archive in the support export directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupportBundleArchiveListing {
    pub file_name: String,
    pub bytes: u64,
    pub modified_at_unix: Option<u64>,
}

/// Every completed support bundle archive in the directory, newest first.
///
/// Temporary files, unrelated files, directories and symlinks are skipped. A
/// missing directory has no archives; an entry that cannot be inspected is an
/// error rather than a silently skipped file.
pub fn list_support_bundle_archives(
    output_dir: impl AsRef<Path>,
) -> Result<Vec<SupportBundleArchiveListing>> {
    let output_dir = output_dir.as_ref();
    match fs::metadata(output_dir) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => anyhow::bail!(
            "support export location {} is not a directory",
            output_dir.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => anyhow::bail!(
            "support export directory {} could not be inspected ({error})",
            output_dir.display()
        ),
    }
    let mut archives = Vec::new();
    for entry in fs::read_dir(output_dir).with_context(|| {
        format!(
            "failed to read support export directory {}",
            output_dir.display()
        )
    })? {
        let entry = entry?;
        let path = entry.path();
        let Some(order_key) = support_bundle_order_key(&path) else {
            continue;
        };
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("support bundle {} could not be inspected", path.display())
                });
            }
        };
        if !metadata.file_type().is_file() {
            continue;
        }
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        let modified_at_unix = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs());
        archives.push((
            order_key,
            SupportBundleArchiveListing {
                file_name,
                bytes: metadata.len(),
                modified_at_unix,
            },
        ));
    }
    archives.sort_by(|(left, _), (right, _)| right.cmp(left));
    Ok(archives.into_iter().map(|(_, archive)| archive).collect())
}

/// Resolve one support bundle archive by its plain file name.
///
/// Only names the exporter writes and the listing accepts are allowed; a path
/// component, unrelated file, temporary suffix, directory or symlink is refused.
pub fn support_bundle_archive_path(
    output_dir: impl AsRef<Path>,
    file_name: &str,
) -> Result<PathBuf> {
    let output_dir = output_dir.as_ref();
    let mut components = Path::new(file_name).components();
    let plain = matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    );
    anyhow::ensure!(
        plain,
        "support bundle name {file_name:?} is not a plain file name"
    );
    let candidate = output_dir.join(file_name);
    anyhow::ensure!(
        support_bundle_order_key(&candidate).is_some(),
        "file {file_name:?} is not a support bundle archive"
    );
    let metadata = fs::symlink_metadata(&candidate)
        .with_context(|| format!("support bundle archive {file_name} could not be inspected"))?;
    anyhow::ensure!(
        metadata.file_type().is_file(),
        "support bundle archive {file_name} is not a regular file"
    );
    Ok(candidate)
}

fn support_bundle_order_key(path: &Path) -> Option<(u64, u64)> {
    let file_name = path.file_name()?.to_str()?;
    let body = file_name
        .strip_prefix("neo-nexus-support-bundle-")?
        .strip_suffix(".zip")?;
    if let Some((timestamp_raw, seq_raw)) = body.split_once('-') {
        let timestamp = timestamp_raw.parse::<u64>().ok()?;
        let seq = seq_raw.parse::<u64>().ok()?;
        return Some((timestamp, seq));
    }
    let timestamp = body.parse::<u64>().ok()?;
    Some((timestamp, 0))
}
