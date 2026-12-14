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

/// What the files a record names say about themselves right now.
///
/// `is_dir()` and `is_file()` fold three different answers into `false`: the
/// path is not there, the path is there but not the expected kind, and the
/// check failed to read it. A badge that says "files missing" for all three
/// sends an operator to reinstall a package that may still be on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginFilesState {
    /// The package directory and its manifest are both there, as expected.
    Installed,
    /// One of the two paths does not exist.
    Missing,
    /// One of the paths exists but is not the kind the record needs.
    NotExpectedKind {
        /// `true` when the package directory itself is not a directory.
        directory: bool,
    },
    /// Reading the metadata of one path failed for another reason.
    Unreadable {
        /// `true` when the package directory could not be read.
        directory: bool,
        /// The error the check received.
        error: String,
    },
}

impl PluginFilesState {
    /// Whether the files are there as recorded.
    pub fn is_installed(&self) -> bool {
        matches!(self, Self::Installed)
    }

    /// What a badge can say about the files without claiming more than the
    /// check established.
    pub fn label(&self) -> String {
        match self {
            Self::Installed => "installed".to_string(),
            Self::Missing => "files missing".to_string(),
            Self::NotExpectedKind { directory: true } => {
                "package directory is not a directory".to_string()
            }
            Self::NotExpectedKind { directory: false } => {
                "manifest path is not a regular file".to_string()
            }
            Self::Unreadable {
                directory: true,
                error,
            } => format!("package directory could not be read ({error})"),
            Self::Unreadable {
                directory: false,
                error,
            } => format!("manifest could not be read ({error})"),
        }
    }
}

fn classify_plugin_files(
    directory: std::io::Result<std::fs::Metadata>,
    manifest: std::io::Result<std::fs::Metadata>,
) -> PluginFilesState {
    match directory {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return PluginFilesState::NotExpectedKind { directory: true },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return PluginFilesState::Missing;
        }
        Err(error) => {
            return PluginFilesState::Unreadable {
                directory: true,
                error: error.to_string(),
            };
        }
    }
    match manifest {
        Ok(metadata) if metadata.is_file() => PluginFilesState::Installed,
        Ok(_) => PluginFilesState::NotExpectedKind { directory: false },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => PluginFilesState::Missing,
        Err(error) => PluginFilesState::Unreadable {
            directory: false,
            error: error.to_string(),
        },
    }
}

impl PluginInstallation {
    /// What the files this record names say about themselves now.
    ///
    /// The record is written once, at install time, and nothing re-checks it. A
    /// directory removed by hand leaves a row that reads as an installed package
    /// over files this host no longer has — the same gap the runtime table closed
    /// with its own on-disk column, and the reason a badge must not say
    /// "installed" from the database alone.
    pub fn files_state(&self) -> PluginFilesState {
        classify_plugin_files(
            std::fs::metadata(&self.installed_path),
            std::fs::metadata(&self.manifest_path),
        )
    }

    /// Whether the files this record names are still where the record says.
    pub fn is_on_disk(&self) -> bool {
        self.files_state().is_installed()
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
