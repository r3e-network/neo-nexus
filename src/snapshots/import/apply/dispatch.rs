use std::path::Path;

use anyhow::Result;

use super::archive_payload;
use crate::snapshots::import::{archive::SnapshotImport, SnapshotImportMode};

pub(super) fn import_cached_snapshot(
    cached_path: &Path,
    import_mode: SnapshotImportMode,
    control_dir: &Path,
    import_dir: &Path,
    before_publish: &dyn Fn() -> Result<()>,
) -> Result<SnapshotImport> {
    match import_mode {
        // Refused earlier, in `apply_to_node`: a file that is not an archive
        // cannot be placed where a client reads its chain data.
        SnapshotImportMode::RawFile => {
            anyhow::bail!("a single file cannot be applied as a chain data snapshot")
        }
        SnapshotImportMode::TarArchive
        | SnapshotImportMode::TarGzipArchive
        | SnapshotImportMode::ZipArchive => archive_payload::import_archive_snapshot(
            cached_path,
            import_mode,
            control_dir,
            import_dir,
            before_publish,
        ),
    }
}
