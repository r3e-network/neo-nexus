use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::{
    snapshots::{normalize_sha256, sha256_file, FastSyncSnapshot},
    types::NodeConfig,
};

pub(super) struct VerifiedCachedSnapshot {
    pub(super) path: PathBuf,
    pub(super) sha256: String,
    pub(super) bytes: u64,
}

pub(super) fn verify_snapshot_matches_node(
    snapshot: &FastSyncSnapshot,
    node: &NodeConfig,
) -> Result<()> {
    if node.status.is_active() || node.pid.is_some() {
        anyhow::bail!(
            "node '{}' is currently active ({}); stop the node before applying a fast-sync snapshot",
            node.name,
            node.status.label()
        );
    }
    // Writing an archive into the managed path of a node that reads a config
    // file NeoNexus did not write puts chain data where that node never looks,
    // and the apply would still report success.
    if !crate::snapshots::node_data_dir_is_known(node) {
        anyhow::bail!(
            "node '{}' runs on a config file NeoNexus did not write, so the directory it keeps its chain data in is unknown; applying a fast-sync archive here would write into the managed path, which that node never reads",
            node.name
        );
    }
    if snapshot.network != node.network {
        anyhow::bail!(
            "snapshot network {} does not match node network {}",
            snapshot.network,
            node.network
        );
    }
    if snapshot.node_type != node.node_type {
        anyhow::bail!(
            "snapshot runtime {} does not match node runtime {}",
            snapshot.node_type,
            node.node_type
        );
    }
    Ok(())
}

pub(super) fn verified_cached_snapshot(
    snapshot: &FastSyncSnapshot,
) -> Result<VerifiedCachedSnapshot> {
    let cached_path = snapshot
        .cached_path
        .as_ref()
        .context("snapshot must be cached before it can be applied")?;
    // The shared path check words every failure as a problem with the
    // *source*. Here the file that matters is the cached copy the apply reads,
    // and telling an operator their source is missing when the cache was
    // deleted sends them to re-download an archive they already have.
    let cached_path = match cached_path.canonicalize() {
        Ok(cached_path) => cached_path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => anyhow::bail!(
            "the cached snapshot file {} is no longer on disk; cache the snapshot again before applying it",
            cached_path.display()
        ),
        Err(error) => anyhow::bail!(
            "the cached snapshot file {} could not be inspected ({error}); fix that path before applying it",
            cached_path.display()
        ),
    };
    if !cached_path.is_file() {
        anyhow::bail!(
            "the cached snapshot file {} is not a file; cache the snapshot again before applying it",
            cached_path.display()
        );
    }
    let expected_sha256 = normalize_sha256(&snapshot.expected_sha256)?;
    let (sha256, bytes) = sha256_file(&cached_path)?;
    if sha256 != expected_sha256 {
        anyhow::bail!(
            "cached snapshot checksum mismatch: expected {expected_sha256}, got {sha256}"
        );
    }
    Ok(VerifiedCachedSnapshot {
        path: cached_path,
        sha256,
        bytes,
    })
}
