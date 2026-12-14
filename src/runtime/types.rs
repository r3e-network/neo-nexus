use std::{fmt, path::PathBuf};

use crate::types::NodeType;

use super::io::safe_fragment;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePlatform {
    pub os: String,
    pub arch: String,
}

impl RuntimePlatform {
    pub fn current() -> Self {
        Self {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
        }
    }

    pub fn id(&self) -> String {
        format!("{}-{}", safe_fragment(&self.os), safe_fragment(&self.arch))
    }
}

impl fmt::Display for RuntimePlatform {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.id())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePackageManifest {
    pub id: String,
    pub label: String,
    pub node_type: NodeType,
    pub version: String,
    pub platform: RuntimePlatform,
    pub source_path: PathBuf,
    pub executable_name: String,
    pub expected_sha256: String,
    pub signature_path: Option<PathBuf>,
    pub ed25519_public_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDownloadRequest {
    pub url: String,
    pub file_name: String,
    pub expected_sha256: String,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSignerProfile {
    pub id: String,
    pub label: String,
    pub ed25519_public_key: String,
    pub enabled: bool,
    pub created_at_unix: u64,
    pub last_used_at_unix: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimePackageVerification {
    pub sha256: String,
    pub expected_sha256: String,
    pub bytes: u64,
    pub matches: bool,
    pub platform_matches: bool,
    pub signature_verified: Option<bool>,
    pub verified_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDownload {
    pub url: String,
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
    pub downloaded_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeInstallation {
    pub package_id: String,
    pub label: String,
    pub node_type: NodeType,
    pub version: String,
    pub platform: RuntimePlatform,
    pub binary_path: PathBuf,
    pub sha256: String,
    pub signature_verified: bool,
    pub signer_public_key: Option<String>,
    pub bytes: u64,
    pub installed_at_unix: u64,
}

/// What the binary a runtime record names says about itself right now.
///
/// `is_file()` folds three different answers into `false`: the path is not
/// there, the path is there but is not a regular file, and the check failed to
/// read it. The table, the tiles and the removal page all used that one answer,
/// so a directory that took the binary's name or a path the host cannot inspect
/// read as "missing on disk" and invited the operator to remove the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeBinaryState {
    /// A regular file is at the recorded path.
    Present,
    /// Nothing exists at the recorded path.
    Missing,
    /// Something exists there, but it is not a regular file.
    NotRegularFile {
        /// `true` when the path is a directory.
        directory: bool,
    },
    /// Reading the path's metadata failed for another reason.
    Unreadable {
        /// The error the check received.
        error: String,
    },
}

impl RuntimeBinaryState {
    /// Whether the recorded binary is there as a regular file.
    pub fn is_present(&self) -> bool {
        matches!(self, Self::Present)
    }

    /// Whether the recorded path is simply absent.
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }

    /// What a badge can say about the binary without claiming more than the
    /// check established.
    pub fn label(&self) -> String {
        match self {
            Self::Present => "on disk".to_string(),
            Self::Missing => "missing on disk".to_string(),
            Self::NotRegularFile { directory: true } => "path is a directory".to_string(),
            Self::NotRegularFile { directory: false } => "path is not a regular file".to_string(),
            Self::Unreadable { error } => format!("path could not be read ({error})"),
        }
    }
}

fn classify_runtime_binary(metadata: std::io::Result<std::fs::Metadata>) -> RuntimeBinaryState {
    match metadata {
        Ok(metadata) if metadata.is_file() => RuntimeBinaryState::Present,
        Ok(metadata) if metadata.is_dir() => RuntimeBinaryState::NotRegularFile { directory: true },
        Ok(_) => RuntimeBinaryState::NotRegularFile { directory: false },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => RuntimeBinaryState::Missing,
        Err(error) => RuntimeBinaryState::Unreadable {
            error: error.to_string(),
        },
    }
}

impl RuntimeInstallation {
    /// What the binary this record names says about itself now.
    pub fn binary_state(&self) -> RuntimeBinaryState {
        classify_runtime_binary(std::fs::metadata(&self.binary_path))
    }
}

#[cfg(test)]
#[path = "../../tests/unit/runtime/types.rs"]
mod tests;
