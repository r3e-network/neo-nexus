use std::{fs, path::Path};

use anyhow::{Context, Result};
use uuid::Uuid;

use super::super::{
    current_unix_time,
    io::{
        copy_file_hashed, make_executable, replace_file, safe_file_name, safe_fragment,
        verified_source_path,
    },
    RuntimeInstallation, RuntimePackageManifest, RuntimePlatform,
};
use super::RuntimePackageManager;

mod manifest;

use manifest::write_install_manifest;

impl RuntimePackageManager {
    pub fn install(
        manifest: &RuntimePackageManifest,
        install_root: impl AsRef<Path>,
    ) -> Result<RuntimeInstallation> {
        let verification = Self::verify(manifest)?;
        if !verification.matches {
            anyhow::bail!(
                "runtime package checksum mismatch: expected {}, got {}",
                verification.expected_sha256,
                verification.sha256
            );
        }
        if !verification.platform_matches {
            anyhow::bail!(
                "runtime package platform {} does not match current platform {}",
                manifest.platform,
                RuntimePlatform::current()
            );
        }
        if verification.signature_verified == Some(false) {
            anyhow::bail!("runtime package signature verification failed");
        }

        let source = verified_source_path(&manifest.source_path)?;
        // `safe_fragment` lowercases and drops punctuation, so distinct version
        // strings (1.0.0-RC1 vs 1.0.0-rc1) or package ids could share one
        // directory and overwrite each other's binary. A short digest of the
        // exact package identity keeps them apart while remaining stable for a
        // reinstall of the same release.
        let identity = format!("{}\0{}", manifest.id.trim(), manifest.version.trim());
        let identity_digest = crate::snapshots::sha256_bytes(identity.as_bytes());
        let version_fragment = format!(
            "{}-{}",
            safe_fragment(&manifest.version),
            &identity_digest[..12.min(identity_digest.len())]
        );
        let install_dir = install_root
            .as_ref()
            .join(safe_fragment(&manifest.node_type.to_string()))
            .join(version_fragment)
            .join(manifest.platform.id());
        fs::create_dir_all(&install_dir).with_context(|| {
            format!(
                "failed to create runtime install directory {}",
                install_dir.display()
            )
        })?;

        let executable_name = safe_file_name(&manifest.executable_name)?;
        let binary_path = install_dir.join(&executable_name);
        let temp_path = install_dir.join(format!(
            "{executable_name}.{}.installing",
            Uuid::new_v4().simple()
        ));
        let (copied_sha256, copied_bytes) = match copy_file_hashed(&source, &temp_path) {
            Ok(result) => result,
            Err(error) => {
                let _ = fs::remove_file(&temp_path);
                return Err(error);
            }
        };
        if copied_sha256 != verification.sha256 || copied_bytes != verification.bytes {
            let _ = fs::remove_file(&temp_path);
            anyhow::bail!("runtime package copy verification failed before install");
        }
        let installed_at_unix = current_unix_time()?;
        if let Err(error) = make_executable(&temp_path) {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }
        let installation = RuntimeInstallation {
            package_id: manifest.id.trim().to_string(),
            label: manifest.label.trim().to_string(),
            node_type: manifest.node_type,
            version: manifest.version.trim().to_string(),
            platform: manifest.platform.clone(),
            binary_path: binary_path.clone(),
            sha256: verification.sha256,
            signature_verified: verification.signature_verified.unwrap_or(false),
            signer_public_key: manifest.ed25519_public_key.clone(),
            bytes: verification.bytes,
            installed_at_unix,
        };
        // The manifest can still fail to be written, and when it does the
        // install has to fail without leaving the new binary behind a record
        // that names the old one (or no record at all). Keep whatever binary
        // was already there until the manifest is in place, then discard it.
        let backup_path = install_dir.join(format!(
            "{executable_name}.{}.previous",
            Uuid::new_v4().simple()
        ));
        let backup = match fs::symlink_metadata(&binary_path) {
            Ok(_) => match replace_file(&binary_path, &backup_path).with_context(|| {
                format!(
                    "failed to set aside the existing runtime binary {}",
                    binary_path.display()
                )
            }) {
                Ok(()) => Some(backup_path),
                Err(error) => {
                    let _ = fs::remove_file(&temp_path);
                    return Err(error);
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                let _ = fs::remove_file(&temp_path);
                return Err(anyhow::Error::new(error).context(format!(
                    "failed to inspect the runtime binary path {}",
                    binary_path.display()
                )));
            }
        };
        if let Err(error) = replace_file(&temp_path, &binary_path) {
            let _ = fs::remove_file(&temp_path);
            if let Some(backup) = &backup {
                if let Err(restore) = replace_file(backup, &binary_path) {
                    return Err(error.context(format!(
                        "the previous binary could not be restored from {}: {restore}",
                        backup.display()
                    )));
                }
            }
            return Err(error);
        }
        if let Err(error) = write_install_manifest(&install_dir, &installation) {
            let _ = fs::remove_file(&binary_path);
            let rollback = match &backup {
                Some(backup) => match replace_file(backup, &binary_path) {
                    Ok(()) => "the previous binary was restored".to_string(),
                    Err(restore) => format!(
                        "the previous binary could not be restored from {}: {restore}",
                        backup.display()
                    ),
                },
                None => "no previous binary was present".to_string(),
            };
            return Err(error.context(format!("runtime installation was rolled back: {rollback}")));
        }
        if let Some(backup) = backup {
            let _ = fs::remove_file(&backup);
        }
        Ok(installation)
    }
}
