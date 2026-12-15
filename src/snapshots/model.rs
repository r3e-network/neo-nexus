use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::types::{Network, NodeType};

use super::validation::file_name_from_url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFastSyncSnapshot {
    pub id: String,
    pub label: String,
    pub network: Network,
    pub node_type: NodeType,
    pub source_path: PathBuf,
    pub source_url: Option<String>,
    pub download_file_name: Option<String>,
    pub download_max_bytes: u64,
    pub expected_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastSyncSnapshot {
    pub id: String,
    pub label: String,
    pub network: Network,
    pub node_type: NodeType,
    pub source_path: PathBuf,
    pub source_url: Option<String>,
    pub download_file_name: Option<String>,
    pub download_max_bytes: u64,
    pub expected_sha256: String,
    pub cached_path: Option<PathBuf>,
    pub verified_sha256: Option<String>,
    pub verified_at_unix: Option<u64>,
    pub bytes: Option<u64>,
}

impl FastSyncSnapshot {
    pub fn download_request(&self) -> Result<SnapshotDownloadRequest> {
        let url = self
            .source_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .context("snapshot HTTPS URL is required")?;
        Ok(SnapshotDownloadRequest {
            snapshot_id: self.id.clone(),
            url: url.to_string(),
            file_name: self.download_file_name.clone().unwrap_or_else(|| {
                file_name_from_url(url).unwrap_or_else(|_| "snapshot.acc".to_string())
            }),
            expected_sha256: self.expected_sha256.clone(),
            max_bytes: self.download_max_bytes,
        })
    }

    /// The most advanced stage this snapshot has reached.
    pub fn stage_label(&self) -> &'static str {
        if self.verified_sha256.is_some() {
            "verified"
        } else if self.cached_path.is_some() {
            "cached"
        } else if self.source_url.is_some() {
            "downloadable"
        } else {
            "declared"
        }
    }

    /// What the filesystem says about the cached archive this record names.
    pub fn cached_file_state(&self) -> CachedFileState {
        cached_file_state(self.cached_path.as_deref().map(std::fs::metadata))
    }
}

/// What the filesystem says about the archive a snapshot record points at.
///
/// A record that says cached only names a path. Whether that path is a
/// regular file, is gone, holds something else, or cannot be inspected at all
/// are different answers, and folding the last two into no longer on disk
/// sends the operator looking for a missing file that is sitting where the
/// record says it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CachedFileState {
    /// The record carries no cached path at all.
    NoPath,
    /// The path names a regular file.
    File,
    /// The path does not exist.
    Missing,
    /// The path exists and is not a regular file (a directory, for one).
    NotAFile,
    /// The path could not be inspected for a reason other than absence.
    Unreadable(String),
}

impl CachedFileState {
    pub fn is_regular_file(&self) -> bool {
        matches!(self, Self::File)
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::NoPath => "no_path",
            Self::File => "file",
            Self::Missing => "missing",
            Self::NotAFile => "not_a_file",
            Self::Unreadable(_) => "unreadable",
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::NoPath => "no cached path".to_string(),
            Self::File => "regular file".to_string(),
            Self::Missing => "missing".to_string(),
            Self::NotAFile => "not a regular file".to_string(),
            Self::Unreadable(error) => format!("could not be read ({error})"),
        }
    }
}

/// Classify the result of inspecting a snapshot's cached path.
///
/// Takes the metadata result rather than a path so every branch — including an
/// error other than NotFound, which a test cannot reliably produce on every
/// platform — is reachable in a unit test.
pub fn cached_file_state(metadata: Option<std::io::Result<std::fs::Metadata>>) -> CachedFileState {
    match metadata {
        None => CachedFileState::NoPath,
        Some(Ok(metadata)) if metadata.is_file() => CachedFileState::File,
        Some(Ok(_)) => CachedFileState::NotAFile,
        Some(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            CachedFileState::Missing
        }
        Some(Err(error)) => CachedFileState::Unreadable(error.to_string()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotDownloadRequest {
    pub snapshot_id: String,
    pub url: String,
    pub file_name: String,
    pub expected_sha256: String,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotCatalogLoadRequest {
    pub source: String,
    pub signature_source: Option<String>,
    pub ed25519_public_key: Option<String>,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotCatalogLoad {
    pub catalog: super::FastSyncSnapshotCatalog,
    pub source: String,
    pub bytes: u64,
    pub signature_verified: Option<bool>,
    pub loaded_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotVerification {
    /// The file that was hashed. An apply reads the cached copy, so that is
    /// what a verification of a cached snapshot reports — not the source it
    /// was copied from, which for a downloaded snapshot is not a file here.
    pub path: PathBuf,
    pub sha256: String,
    pub expected_sha256: String,
    pub bytes: u64,
    pub matches: bool,
    pub verified_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotCache {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
    pub cached_at_unix: u64,
}
