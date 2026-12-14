use std::{fs, path::Path};

use anyhow::{Context, Result};

/// Move `source` onto `target`, replacing whatever is already there.
///
/// `fs::rename` already replaces an existing file atomically — `rename(2)` on
/// POSIX and `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING` on Windows — so the
/// target never has to be removed first. Removing it first is what turned a
/// failed move into a lost cache: the verified archive this call replaces was
/// already gone, and the replacement was still sitting at `source`.
pub(in crate::snapshots) fn replace_file(source: &Path, target: &Path) -> Result<()> {
    fs::rename(source, target).with_context(|| {
        format!(
            "failed to move file {} to {}",
            source.display(),
            target.display()
        )
    })
}
