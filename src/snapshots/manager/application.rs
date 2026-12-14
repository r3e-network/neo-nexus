use std::path::Path;

use anyhow::Result;

use crate::types::NodeConfig;

use super::FastSyncSnapshotManager;
use crate::snapshots::{
    import::{self, SnapshotApplication},
    model::FastSyncSnapshot,
};

impl FastSyncSnapshotManager {
    pub fn apply_to_node(
        snapshot: &FastSyncSnapshot,
        node: &NodeConfig,
        node_data_dir: impl AsRef<Path>,
    ) -> Result<SnapshotApplication> {
        import::apply_to_node(snapshot, node, node_data_dir.as_ref())
    }

    /// The same apply, asking `before_publish` one more time immediately before
    /// anything is written into the node's chain data directory.
    ///
    /// Unpacking a chain archive takes minutes, and a node started in that
    /// window would read a directory that is about to be rewritten underneath
    /// it. The caller is the one that can reload the node, so the question is
    /// asked again here rather than assumed from the check made before the
    /// archive was opened.
    pub fn apply_to_node_guarded(
        snapshot: &FastSyncSnapshot,
        node: &NodeConfig,
        node_data_dir: impl AsRef<Path>,
        before_publish: &dyn Fn() -> Result<()>,
    ) -> Result<SnapshotApplication> {
        import::apply_to_node_guarded(snapshot, node, node_data_dir.as_ref(), before_publish)
    }
}
