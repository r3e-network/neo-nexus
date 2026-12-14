use std::path::PathBuf;

use crate::types::NodeType;

use super::super::super::{RuntimeDownloadRequest, RuntimePackageManifest, RuntimePlatform};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeRelease {
    pub id: String,
    pub label: String,
    pub node_type: NodeType,
    pub version: String,
    pub platform: RuntimePlatform,
    pub url: String,
    pub file_name: String,
    pub executable_name: String,
    pub expected_sha256: String,
    pub max_bytes: u64,
    /// Where this package's detached Ed25519 signature is published, when the
    /// catalogue offers one. Absent means the entry pins only a digest.
    pub signature_url: Option<String>,
}

impl RuntimeRelease {
    pub fn download_request(&self) -> RuntimeDownloadRequest {
        RuntimeDownloadRequest {
            url: self.url.clone(),
            file_name: self.file_name.clone(),
            expected_sha256: self.expected_sha256.clone(),
            max_bytes: self.max_bytes,
        }
    }

    /// Build the manifest the installer verifies.
    ///
    /// `signature` is the detached signature already fetched to disk together
    /// with the key that must verify it. It is a parameter rather than a field
    /// because a package may only be authenticated against a signature that
    /// was actually retrieved: an entry that publishes none must install as
    /// unverified rather than as if something had signed it.
    pub fn manifest_for_source(
        &self,
        source_path: impl Into<PathBuf>,
        signature: Option<(PathBuf, String)>,
    ) -> RuntimePackageManifest {
        let (signature_path, ed25519_public_key) = match signature {
            Some((path, public_key)) => (Some(path), Some(public_key)),
            None => (None, None),
        };
        RuntimePackageManifest {
            id: self.id.clone(),
            label: self.label.clone(),
            node_type: self.node_type,
            version: self.version.clone(),
            platform: self.platform.clone(),
            source_path: source_path.into(),
            executable_name: self.executable_name.clone(),
            expected_sha256: self.expected_sha256.clone(),
            signature_path,
            ed25519_public_key,
        }
    }

    pub fn platform_matches(&self, platform: &RuntimePlatform) -> bool {
        &self.platform == platform
    }
}
