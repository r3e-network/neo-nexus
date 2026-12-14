use std::path::Path;

use anyhow::Result;

use crate::types::NodeConfig;

mod archive_payload;
mod dispatch;
mod prepare;
mod validate;

use super::super::{current_unix_time, guard, FastSyncSnapshot};
use super::{
    manifest::{write_applied_snapshot_manifest, AppliedSnapshotManifestInput},
    mode::snapshot_import_mode,
    SnapshotApplication, SnapshotImportMode,
};
use dispatch::import_cached_snapshot;
use prepare::prepare_snapshot_import_dirs;
use validate::{verified_cached_snapshot, verify_snapshot_matches_node};

pub(in crate::snapshots) fn apply_to_node(
    snapshot: &FastSyncSnapshot,
    node: &NodeConfig,
    node_data_dir: &Path,
) -> Result<SnapshotApplication> {
    apply_to_node_guarded(snapshot, node, node_data_dir, &|| Ok(()))
}

/// The same apply, with a check that runs again immediately before anything is
/// written into the node's chain data directory.
///
/// The node is checked before the archive is unpacked, and unpacking a chain
/// snapshot takes minutes. A node started in that window would read a data
/// directory that is about to be rewritten underneath it, and the apply would
/// still report success — so whoever can ask whether the node is still stopped
/// is asked again at the last moment, before the publish rather than after it.
pub(in crate::snapshots) fn apply_to_node_guarded(
    snapshot: &FastSyncSnapshot,
    node: &NodeConfig,
    node_data_dir: &Path,
    before_publish: &dyn Fn() -> Result<()>,
) -> Result<SnapshotApplication> {
    // Everything below writes through a directory named after the snapshot
    // alone, and publishes into a directory the node owns. Two applies that
    // overlap would reset each other's staging tree and publish over each
    // other's entries, and neither result would say so.
    let _serialised = guard::apply_guard();
    verify_snapshot_matches_node(snapshot, node)?;
    let cached = verified_cached_snapshot(snapshot)?;
    let import_mode = snapshot_import_mode(snapshot, &cached.path);
    // A file that is not an archive has no place in a chain data directory. All
    // NeoNexus could do with it is copy it beside the node's own bookkeeping,
    // where no client ever reads it — and then report an applied snapshot that
    // nothing on the node can confirm. Refuse before anything is created.
    if import_mode == SnapshotImportMode::RawFile {
        anyhow::bail!(
            "snapshot '{}' is a single file: neither the leading bytes of the cached file nor its name identify a .tar, .tar.gz or .zip archive of the node's data directory, so NeoNexus cannot put it where {} reads its chain data — nothing was applied",
            snapshot.label,
            node.name
        );
    }

    let applied_at_unix = current_unix_time()?;
    let dirs = prepare_snapshot_import_dirs(node_data_dir, snapshot)?;
    let import = import_cached_snapshot(
        &cached.path,
        import_mode,
        &dirs.control_dir,
        &dirs.import_dir,
        before_publish,
    )?;

    let manifest_path = dirs.control_dir.join("manifest.json");
    // The archive is in the node's data directory by now. Failing to write the
    // manifest is a failure to keep a note, not a failure to apply: the caller
    // has to be able to say the chain data is in place and only NeoNexus's
    // record of it is missing.
    let manifest_error = write_applied_snapshot_manifest(
        &manifest_path,
        AppliedSnapshotManifestInput {
            snapshot_id: &snapshot.id,
            label: &snapshot.label,
            node,
            import_mode,
            sha256: &cached.sha256,
            bytes: cached.bytes,
            cached_path: &cached.path,
            import_dir: &dirs.import_dir,
            import: &import,
            applied_at_unix,
        },
    )
    .err()
    .map(|error| format!("{error:#}"));

    Ok(SnapshotApplication {
        snapshot_path: import.snapshot_path,
        import_dir: dirs.import_dir,
        manifest_path,
        import_mode,
        imported_files: import.imported_files,
        expanded_bytes: import.expanded_bytes,
        sha256: cached.sha256,
        bytes: cached.bytes,
        applied_at_unix,
        manifest_error,
    })
}
