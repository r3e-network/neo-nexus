use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use crate::types::{NodeConfig, NodeType};

pub(in crate::snapshots::import) const SNAPSHOT_CONTROL_DIR: &str = "fastsync";

pub(in crate::snapshots::import) fn ensure_import_root(path: &Path) -> Result<()> {
    fs::create_dir_all(path)
        .with_context(|| format!("failed to create snapshot import root {}", path.display()))?;
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("failed to inspect snapshot import root {}", path.display()))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        anyhow::bail!(
            "snapshot import root {} must be a real directory",
            path.display()
        );
    }
    Ok(())
}

pub(in crate::snapshots::import) fn reset_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                anyhow::bail!(
                    "snapshot staging path {} is not a directory",
                    path.display()
                );
            }
            fs::remove_dir_all(path)
                .with_context(|| format!("failed to reset snapshot staging {}", path.display()))?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error)
                .with_context(|| format!("failed to inspect snapshot staging {}", path.display()));
        }
    }
    fs::create_dir_all(path)
        .with_context(|| format!("failed to create snapshot staging {}", path.display()))
}

/// Resolve the chain data directory a node runtime actually reads on disk.
pub fn resolve_node_data_dir(node: &NodeConfig, node_workspace: &Path) -> PathBuf {
    match node.node_type {
        NodeType::NeoGo | NodeType::NeoRs => {
            node_workspace.join("data").join(node.network.to_string())
        }
        NodeType::NeoCli => node_workspace.join(format!(
            "Data_LevelDB_{}",
            crate::config::network_magic(node.network)
        )),
        NodeType::NeoXGeth | NodeType::NeoXReth => {
            if let Some(custom) = extract_datadir_arg(&node.args) {
                let candidate = PathBuf::from(custom);
                if candidate.is_absolute() {
                    candidate
                } else {
                    node_workspace.join(candidate)
                }
            } else {
                node_workspace.join("data")
            }
        }
    }
}

fn extract_datadir_arg(args: &[String]) -> Option<&str> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--datadir" {
            return iter
                .next()
                .map(String::as_str)
                .filter(|val| !val.trim().is_empty());
        }
        if let Some(val) = arg.strip_prefix("--datadir=") {
            if !val.trim().is_empty() {
                return Some(val);
            }
        }
    }
    None
}
