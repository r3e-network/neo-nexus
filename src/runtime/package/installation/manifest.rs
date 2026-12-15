use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::runtime::RuntimeInstallation;

pub(super) fn write_install_manifest(
    install_dir: &Path,
    installation: &RuntimeInstallation,
) -> Result<PathBuf> {
    let path = install_dir.join("runtime-install.json");
    let manifest = RuntimeInstallManifest {
        package_id: &installation.package_id,
        label: &installation.label,
        node_type: installation.node_type.to_string(),
        version: &installation.version,
        platform: installation.platform.to_string(),
        binary_path: installation.binary_path.display().to_string(),
        sha256: &installation.sha256,
        signature_verified: installation.signature_verified,
        signer_public_key: installation.signer_public_key.as_deref(),
        bytes: installation.bytes,
        installed_at_unix: installation.installed_at_unix,
    };
    let text =
        serde_json::to_string_pretty(&manifest).context("failed to render runtime manifest")?;
    // Write beside the destination and move it into place, so a partial write
    // cannot leave a truncated manifest that the next read reports as corrupt.
    let staging = install_dir.join(format!(
        "runtime-install.json.{}.writing",
        uuid::Uuid::new_v4().simple()
    ));
    if let Err(error) = fs::write(&staging, text.as_bytes()) {
        let _ = fs::remove_file(&staging);
        return Err(error)
            .with_context(|| format!("failed to write runtime manifest {}", path.display()));
    }
    if let Err(error) = crate::runtime::io::replace_file(&staging, &path) {
        let _ = fs::remove_file(&staging);
        return Err(error)
            .with_context(|| format!("failed to write runtime manifest {}", path.display()));
    }
    Ok(path)
}

#[derive(Serialize)]
struct RuntimeInstallManifest<'a> {
    package_id: &'a str,
    label: &'a str,
    node_type: String,
    version: &'a str,
    platform: String,
    binary_path: String,
    sha256: &'a str,
    signature_verified: bool,
    signer_public_key: Option<&'a str>,
    bytes: u64,
    installed_at_unix: u64,
}
