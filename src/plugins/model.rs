use std::path::PathBuf;

use serde::Serialize;

use crate::catalog::PluginId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPackageManifest {
    pub plugin_id: PluginId,
    pub label: String,
    pub source_path: PathBuf,
    pub expected_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInstallation {
    pub node_id: String,
    pub plugin_id: PluginId,
    pub installed_path: PathBuf,
    pub manifest_path: PathBuf,
    pub source_path: PathBuf,
    pub sha256: String,
    pub package_bytes: u64,
    pub installed_files: usize,
    pub expanded_bytes: u64,
    pub installed_at_unix: u64,
}

impl PluginInstallation {
    /// Whether the files this record names are still where the record says.
    ///
    /// The record is written once, at install time, and nothing re-checks it. A
    /// directory removed by hand leaves a row that reads as an installed package
    /// over files this host no longer has — the same gap the runtime table closed
    /// with its own on-disk column, and the reason a badge must not say
    /// "installed" from the database alone.
    pub fn is_on_disk(&self) -> bool {
        self.installed_path.is_dir() && self.manifest_path.is_file()
    }
}

#[cfg(test)]
#[path = "../../tests/unit/plugins/model/tests.rs"]
mod tests;

#[derive(Serialize)]
pub(super) struct InstalledPluginManifest {
    pub(super) schema_version: u32,
    pub(super) plugin_id: String,
    pub(super) label: String,
    pub(super) node_id: String,
    pub(super) node_name: String,
    pub(super) node_type: String,
    pub(super) source_path: String,
    pub(super) sha256: String,
    pub(super) package_bytes: u64,
    pub(super) installed_files: usize,
    pub(super) expanded_bytes: u64,
    pub(super) installed_at_unix: u64,
}
