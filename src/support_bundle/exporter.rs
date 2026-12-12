use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use uuid::Uuid;

use crate::{repository::Repository, snapshots::sha256_file};

use super::{
    context::SupportBundleContext,
    files::{publish_support_bundle_archive, write_support_bundle_directory},
    model::WorkspaceSupportBundleExport,
    render::bundle_status,
};

pub struct WorkspaceSupportBundleExporter;

impl WorkspaceSupportBundleExporter {
    pub fn write(
        repository: &Repository,
        database: impl AsRef<Path>,
        output_dir: impl AsRef<Path>,
        application_version: impl Into<String>,
    ) -> Result<WorkspaceSupportBundleExport> {
        Self::write_at(
            repository,
            database,
            output_dir,
            application_version,
            current_unix_time()?,
        )
    }

    pub fn write_at(
        repository: &Repository,
        database: impl AsRef<Path>,
        output_dir: impl AsRef<Path>,
        application_version: impl Into<String>,
        generated_at_unix: u64,
    ) -> Result<WorkspaceSupportBundleExport> {
        let database = database.as_ref();
        let output_dir = output_dir.as_ref();
        fs::create_dir_all(output_dir).with_context(|| {
            format!(
                "failed to create support bundle directory {}",
                output_dir.display()
            )
        })?;

        let context = SupportBundleContext::collect(
            repository,
            database,
            application_version.into(),
            generated_at_unix,
        )?;

        let (bundle_id, bundle_dir, archive_path) =
            next_bundle_paths(output_dir, generated_at_unix);
        let staging_dir =
            output_dir.join(format!(".{bundle_id}-{}.staging", Uuid::new_v4().simple()));
        fs::create_dir_all(&staging_dir).with_context(|| {
            format!("failed to create support bundle {}", staging_dir.display())
        })?;

        let write_result = (|| -> Result<(PathBuf, _, String, u64)> {
            let (staging_manifest_path, manifest) =
                write_support_bundle_directory(&staging_dir, &context)?;
            publish_support_bundle_archive(&staging_dir, &archive_path)?;
            let (archive_sha256, archive_bytes) = sha256_file(&archive_path)?;
            fs::rename(&staging_dir, &bundle_dir).with_context(|| {
                format!(
                    "failed to publish support bundle directory {}",
                    bundle_dir.display()
                )
            })?;
            let relative_manifest = staging_manifest_path
                .strip_prefix(&staging_dir)
                .unwrap_or_else(|_| Path::new("manifest.json"));
            Ok((
                bundle_dir.join(relative_manifest),
                manifest,
                archive_sha256,
                archive_bytes,
            ))
        })();

        let (manifest_path, manifest, archive_sha256, archive_bytes) = match write_result {
            Ok(result) => result,
            Err(error) => {
                let _ = fs::remove_dir_all(&staging_dir);
                return Err(error);
            }
        };

        let status = bundle_status(
            &context.diagnostics,
            &context.integrity_report,
            &context.log_diagnosis_report,
            &context.metrics_snapshot,
        )
        .to_string();
        Ok(WorkspaceSupportBundleExport {
            schema_version: 1,
            status,
            bundle_dir,
            archive_path,
            archive_sha256,
            archive_bytes,
            manifest_path,
            manifest,
        })
    }
}

fn next_bundle_paths(output_dir: &Path, generated_at_unix: u64) -> (String, PathBuf, PathBuf) {
    let base = format!("neo-nexus-support-bundle-{generated_at_unix}");
    let first_dir = output_dir.join(&base);
    let first_zip = output_dir.join(format!("{base}.zip"));
    if !first_dir.exists() && !first_zip.exists() {
        return (base, first_dir, first_zip);
    }
    let mut seq = 1u64;
    loop {
        let id = format!("{base}-{seq}");
        let dir = output_dir.join(&id);
        let zip = output_dir.join(format!("{id}.zip"));
        if !dir.exists() && !zip.exists() {
            return (id, dir, zip);
        }
        seq += 1;
    }
}

fn current_unix_time() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before UNIX_EPOCH")?
        .as_secs())
}
