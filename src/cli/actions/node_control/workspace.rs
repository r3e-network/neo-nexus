//! Locating the workspace and the nodes inside it.

use std::path::PathBuf;

use super::super::*;

pub(super) fn open_workspace(db_path: &str) -> Result<Repository> {
    let path = PathBuf::from(db_path);
    if !path.is_file() {
        anyhow::bail!(
            "workspace database {} does not exist; pass an existing neonexus.db",
            path.display()
        );
    }
    Repository::open(path).with_context(|| format!("failed to open workspace database {db_path}"))
}

pub(super) fn node_by_name(repository: &Repository, name: &str) -> Result<NodeConfig> {
    repository.node_by_name_or_id(name)
}

/// A subdirectory beside the database,
/// so the CLI writes managed configs and logs to the same place the GUI would.
pub(super) fn workspace_child_dir(repository: &Repository, child: &str) -> PathBuf {
    repository
        .db_path()
        .parent()
        .map_or_else(|| PathBuf::from(child), |parent| parent.join(child))
}
