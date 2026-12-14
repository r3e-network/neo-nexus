use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

use crate::{
    catalog::PluginId,
    snapshots::{normalize_sha256, sha256_file},
    types::NodeConfig,
};

use super::{
    archive::unpack_plugin_zip,
    ensure_plugin_installable, ensure_plugin_removable,
    fs_utils::{
        backup_dir, ensure_real_directory_exists, publish_plugin_directory, reset_directory,
        staging_dir,
    },
    model::{PluginInstallation, PluginPackageManifest},
    validation::{validate_plugin_package_manifest, verified_plugin_source},
    PLUGIN_CONTROL_DIR, PLUGIN_PACKAGE_MAX_BYTES,
};

mod clock;
mod manifest;

use clock::current_unix_time;
use manifest::{write_install_manifest, InstallManifestRequest};

pub struct PluginPackageManager;

impl PluginPackageManager {
    /// Verify a plugin package and publish it into a stopped node's `Plugins`
    /// directory.
    pub fn install(
        manifest: &PluginPackageManifest,
        node: &NodeConfig,
        node_work_dir: impl AsRef<Path>,
    ) -> Result<PluginInstallation> {
        Self::install_guarded(manifest, node, node_work_dir, || Ok(()), |_| Ok(()))
    }

    /// Install a package, calling `before_publish` once the new tree is staged
    /// and `commit` once it replaces the node's plugin directory.
    ///
    /// Hashing and unpacking a large package takes time, and a node that was
    /// stopped when the install began can be started while it runs. A caller
    /// that can re-read the node passes a guard here so the publish is refused
    /// when the node is no longer a valid target; the staging tree is removed
    /// and the installed directory is left as it was.
    ///
    /// `commit` is where a caller records the installation. The previous
    /// package is kept aside until it succeeds; a failed commit removes the
    /// new tree and puts the previous package back, so a record that cannot be
    /// written does not leave files no record names or replace the version
    /// that was there.
    pub fn install_guarded(
        manifest: &PluginPackageManifest,
        node: &NodeConfig,
        node_work_dir: impl AsRef<Path>,
        before_publish: impl FnOnce() -> Result<()>,
        commit: impl FnOnce(&PluginInstallation) -> Result<()>,
    ) -> Result<PluginInstallation> {
        ensure_plugin_installable(node)?;
        validate_plugin_package_manifest(manifest)?;

        let source_path = verified_plugin_source(&manifest.source_path)?;
        let metadata = fs::metadata(&source_path).with_context(|| {
            format!("failed to inspect plugin package {}", source_path.display())
        })?;
        if metadata.len() > PLUGIN_PACKAGE_MAX_BYTES {
            anyhow::bail!(
                "plugin package is too large: {} bytes exceeds limit {}",
                metadata.len(),
                PLUGIN_PACKAGE_MAX_BYTES
            );
        }

        let expected_sha256 = normalize_sha256(&manifest.expected_sha256)?;
        let (sha256, package_bytes) = sha256_file(&source_path)?;
        if sha256 != expected_sha256 {
            anyhow::bail!(
                "plugin package checksum mismatch: expected {expected_sha256}, got {sha256}"
            );
        }

        let installed_at_unix = current_unix_time()?;
        let node_work_dir = node_work_dir.as_ref();
        ensure_real_directory_exists(node_work_dir, "node work directory")?;
        let plugins_root = node_work_dir.join("Plugins");
        ensure_real_directory_exists(&plugins_root, "neo-cli plugins directory")?;

        let plugin_dir_name = manifest.plugin_id.to_string();
        let target_dir = plugins_root.join(&plugin_dir_name);
        let control_root = plugins_root.join(PLUGIN_CONTROL_DIR);
        ensure_real_directory_exists(&control_root, "NeoNexus plugin control directory")?;
        let staging_dir = staging_dir(&control_root, &plugin_dir_name, installed_at_unix);
        let backup_dir = backup_dir(&control_root, &plugin_dir_name, installed_at_unix);

        reset_directory(&staging_dir)?;
        let install_result = match unpack_plugin_zip(&source_path, &staging_dir, &plugin_dir_name) {
            Ok(result) => result,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(error);
            }
        };
        if install_result.installed_files == 0 {
            let _ = fs::remove_dir_all(&staging_dir);
            anyhow::bail!("plugin package did not contain installable files");
        }

        if let Err(error) = write_install_manifest(InstallManifestRequest {
            manifest,
            node,
            source_path: &source_path,
            sha256: &sha256,
            package_bytes,
            install_result: &install_result,
            installed_at_unix,
            staging_dir: &staging_dir,
        }) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(error);
        }

        if let Err(error) = before_publish() {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(error);
        }

        let published = match publish_plugin_directory(&staging_dir, &target_dir, &backup_dir) {
            Ok(published) => published,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(error);
            }
        };

        let installation = PluginInstallation {
            node_id: node.id.clone(),
            plugin_id: manifest.plugin_id,
            installed_path: target_dir.clone(),
            manifest_path: target_dir.join(PLUGIN_CONTROL_DIR).join("manifest.json"),
            source_path,
            sha256,
            package_bytes,
            installed_files: install_result.installed_files,
            expanded_bytes: install_result.expanded_bytes,
            installed_at_unix,
        };

        if let Err(error) = commit(&installation) {
            return Err(published.rollback(error));
        }
        published.commit();
        Ok(installation)
    }

    /// Delete an installed package from a stopped node's `Plugins` tree.
    ///
    /// The path is recomputed from this node's own work directory and the
    /// plugin id rather than taken from the installation record: a record
    /// restored from a backup names a path on another host, and deleting what
    /// it says would remove a directory this workspace never wrote.
    pub fn remove(
        node: &NodeConfig,
        plugin_id: PluginId,
        node_work_dir: impl AsRef<Path>,
    ) -> Result<PluginRemoval> {
        ensure_plugin_removable(node)?;
        let target_dir = node_work_dir
            .as_ref()
            .join("Plugins")
            .join(plugin_id.to_string());
        match fs::symlink_metadata(&target_dir) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    anyhow::bail!(
                        "plugin target {} is not a real directory",
                        target_dir.display()
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                anyhow::bail!("no package is installed at {}", target_dir.display());
            }
            Err(error) => {
                return Err(error).with_context(|| {
                    format!("failed to inspect plugin target {}", target_dir.display())
                });
            }
        }
        // Counted before the removal, so the answer describes what was there
        // rather than what a record once said.
        let (files, bytes) = directory_totals(&target_dir)?;
        fs::remove_dir_all(&target_dir)
            .with_context(|| format!("failed to remove plugin package {}", target_dir.display()))?;
        Ok(PluginRemoval {
            path: target_dir,
            files,
            bytes,
        })
    }
}

/// What removing a package took off the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginRemoval {
    pub path: PathBuf,
    pub files: usize,
    pub bytes: u64,
}

/// Files and bytes under `path`. Symlinks are counted as files and never
/// followed, so a link inside a package cannot walk the count out of the tree.
fn directory_totals(path: &Path) -> Result<(usize, u64)> {
    let mut files = 0_usize;
    let mut bytes = 0_u64;
    let mut pending = vec![path.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let entries =
            fs::read_dir(&dir).with_context(|| format!("failed to read {}", dir.display()))?;
        for entry in entries {
            let entry = entry?;
            let metadata = fs::symlink_metadata(entry.path())?;
            if metadata.is_dir() {
                pending.push(entry.path());
            } else {
                files += 1;
                bytes = bytes.saturating_add(metadata.len());
            }
        }
    }
    Ok((files, bytes))
}
