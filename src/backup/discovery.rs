use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

pub(super) fn latest_backup_path(input_dir: impl AsRef<Path>) -> Result<Option<PathBuf>> {
    let input_dir = input_dir.as_ref();
    match fs::metadata(input_dir) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => anyhow::bail!("backup location {} is not a directory", input_dir.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => anyhow::bail!(
            "backup directory {} could not be inspected ({error})",
            input_dir.display()
        ),
    }

    let mut latest: Option<((u64, u64), PathBuf)> = None;
    for entry in fs::read_dir(input_dir)
        .with_context(|| format!("failed to read backup directory {}", input_dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(order_key) = backup_order_key_from_path(&path) else {
            continue;
        };
        if latest
            .as_ref()
            .is_none_or(|(latest_key, _)| order_key > *latest_key)
        {
            latest = Some((order_key, path));
        }
    }

    Ok(latest.map(|(_, path)| path))
}

fn backup_order_key_from_path(path: &Path) -> Option<(u64, u64)> {
    let file_name = path.file_name()?.to_str()?;
    let body = file_name
        .strip_prefix("neonexus-backup-")?
        .strip_suffix(".json")?;
    if let Some((timestamp_raw, seq_raw)) = body.split_once('-') {
        let timestamp = timestamp_raw.parse::<u64>().ok()?;
        let seq = seq_raw.parse::<u64>().ok()?;
        return Some((timestamp, seq));
    }
    let timestamp = body.parse::<u64>().ok()?;
    Some((timestamp, 0))
}
