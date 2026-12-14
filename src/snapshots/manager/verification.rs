use anyhow::Result;

use super::FastSyncSnapshotManager;
use crate::snapshots::{
    current_unix_time,
    io::sha256_file,
    model::{FastSyncSnapshot, SnapshotVerification},
    validation::{normalize_sha256, verified_source_path},
};

impl FastSyncSnapshotManager {
    /// Hash the file this snapshot would be applied from.
    ///
    /// That is the cached copy whenever there is one. Verifying the source
    /// instead answers a question nobody asked: an apply never reads the
    /// source, and for a downloaded snapshot the source path is not a file on
    /// this host at all, so the control either failed or hashed something the
    /// operator was not looking at.
    pub fn verify(snapshot: &FastSyncSnapshot) -> Result<SnapshotVerification> {
        let path = match snapshot.cached_path.as_deref() {
            Some(cached) => {
                let canonical = match cached.canonicalize() {
                    Ok(canonical) => canonical,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        anyhow::bail!(
                            "the cached snapshot file {} is no longer on disk",
                            cached.display()
                        )
                    }
                    Err(error) => anyhow::bail!(
                        "the cached snapshot file {} could not be inspected ({error})",
                        cached.display()
                    ),
                };
                if !canonical.is_file() {
                    anyhow::bail!(
                        "the cached snapshot file {} is not a file",
                        canonical.display()
                    );
                }
                canonical
            }
            None => verified_source_path(&snapshot.source_path)?,
        };
        let (sha256, bytes) = sha256_file(&path)?;
        let expected_sha256 = normalize_sha256(&snapshot.expected_sha256)?;
        let matches = sha256 == expected_sha256;
        Ok(SnapshotVerification {
            path,
            sha256,
            expected_sha256,
            bytes,
            matches,
            verified_at_unix: current_unix_time()?,
        })
    }
}
