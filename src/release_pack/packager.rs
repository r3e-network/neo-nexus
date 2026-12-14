use std::{env, path::Path};

use anyhow::{Context, Result};

use super::{model::ReleasePackage, platform::ReleasePackagePlatform};

mod draft;
mod files;

use self::{
    draft::PackageDraft,
    files::{ensure_output_dir, publish_release_set, resolve_binary_path, stage_release_set},
};

pub struct ReleasePackager;

impl ReleasePackager {
    pub fn package_current_executable(output_dir: impl AsRef<Path>) -> Result<ReleasePackage> {
        let executable =
            env::current_exe().context("failed to locate the running NeoNexus executable")?;
        Self::package_binary(
            executable,
            output_dir,
            env!("CARGO_PKG_VERSION"),
            ReleasePackagePlatform::current(),
        )
    }

    pub fn package_binary(
        binary_path: impl AsRef<Path>,
        output_dir: impl AsRef<Path>,
        version: &str,
        platform: ReleasePackagePlatform,
    ) -> Result<ReleasePackage> {
        let output_dir = output_dir.as_ref();
        let binary_path = resolve_binary_path(binary_path.as_ref())?;
        ensure_output_dir(output_dir)?;
        let draft = PackageDraft::new(binary_path, version, platform)?;

        // The whole set is written under temporary names before any published
        // name changes, so a failure cannot leave a new archive beside the
        // manifest and checksum of the one it replaced.
        let archive_manifest_text = draft.archive_manifest_text()?;
        let staged = stage_release_set(output_dir, &draft, &archive_manifest_text)?;
        let published = publish_release_set(staged)?;

        Ok(ReleasePackage {
            archive_path: published.archive_path,
            checksum_path: published.checksum_path,
            manifest_path: published.manifest_path,
            archive_sha256: published.archive_sha256,
            archive_bytes: published.archive_bytes,
            binary_sha256: draft.binary_sha256().to_string(),
            binary_bytes: draft.binary_bytes(),
            package_id: draft.package_id().to_string(),
        })
    }
}
