//! Configuration drift detection and atomic reconciliation.
//!
//! Compares physical on-disk configuration files against golden specifications
//! generated from the workspace repository, detects semantic and text divergence,
//! and safely reconciles drift with automatic backups.

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::{
    catalog::PluginState,
    types::{NodeConfig, NodeType},
};

use super::{
    export::StagedWrite, format::GenerationContext, ConfigGenerator, ConfigValidationSeverity,
    ConfigValidator,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigDriftStatus {
    InSync,
    Drifted,
    Missing,
}

impl ConfigDriftStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::InSync => "in-sync",
            Self::Drifted => "drifted",
            Self::Missing => "missing",
        }
    }

    pub fn is_in_sync(self) -> bool {
        matches!(self, Self::InSync)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigDifference {
    pub category: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigDriftReport {
    pub node_name: String,
    pub node_type: NodeType,
    pub config_path: PathBuf,
    pub status: ConfigDriftStatus,
    pub differences: Vec<ConfigDifference>,
    pub expected_hash: String,
    pub actual_hash: Option<String>,
}

impl ConfigDriftReport {
    pub fn exit_code(&self) -> i32 {
        if self.status.is_in_sync() {
            0
        } else {
            1
        }
    }

    pub fn to_cli_text(&self) -> String {
        let mut lines = vec![
            format!("config-drift: {}", self.status.label()),
            format!("node: {}", self.node_name),
            format!("runtime: {}", self.node_type),
            format!("path: {}", self.config_path.display()),
            format!("expected-sha256: {}", self.expected_hash),
        ];
        if let Some(actual) = &self.actual_hash {
            lines.push(format!("actual-sha256: {actual}"));
        }
        if self.differences.is_empty() {
            lines.push("differences: none".to_string());
        } else {
            lines.push("differences:".to_string());
            for diff in &self.differences {
                lines.push(format!("  - [{}]: {}", diff.category, diff.detail));
            }
        }
        lines.join("\n")
    }
}

pub struct ConfigDriftDetector;

impl ConfigDriftDetector {
    /// Detects configuration drift between the node's expected configuration
    /// and the actual file currently stored on disk.
    pub fn check(node: &NodeConfig, config_path: &Path) -> Result<ConfigDriftReport> {
        Self::check_with_context(node, &[], &GenerationContext::default(), config_path)
    }

    /// Context-aware drift detection using the node's active plugins and duty.
    pub fn check_with_context(
        node: &NodeConfig,
        plugins: &[PluginState],
        context: &GenerationContext,
        config_path: &Path,
    ) -> Result<ConfigDriftReport> {
        let rendered = ConfigGenerator::render_for_node_with_context(node, plugins, None, context)?;
        let expected_hash = sha256_hex(rendered.text.as_bytes());

        match fs::metadata(config_path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ConfigDriftReport {
                    node_name: node.name.clone(),
                    node_type: node.node_type,
                    config_path: config_path.to_path_buf(),
                    status: ConfigDriftStatus::Missing,
                    differences: vec![ConfigDifference {
                        category: "filesystem".to_string(),
                        detail: format!(
                            "configuration file does not exist at {}",
                            config_path.display()
                        ),
                    }],
                    expected_hash,
                    actual_hash: None,
                });
            }
            Err(error) => {
                anyhow::bail!(
                    "config file {} could not be inspected ({error})",
                    config_path.display()
                );
            }
        }

        let actual_text = fs::read_to_string(config_path)
            .with_context(|| format!("failed to read config file {}", config_path.display()))?;
        let actual_hash = sha256_hex(actual_text.as_bytes());
        let mut differences = Vec::new();

        if actual_hash != expected_hash {
            differences.push(ConfigDifference {
                category: "content-hash".to_string(),
                detail: format!("hash divergence (expected {expected_hash}, actual {actual_hash})"),
            });

            let expected_line_count = rendered.text.lines().count();
            let actual_line_count = actual_text.lines().count();
            if expected_line_count != actual_line_count {
                differences.push(ConfigDifference {
                    category: "line-count".to_string(),
                    detail: format!(
                        "expected {expected_line_count} lines, actual file has {actual_line_count} lines"
                    ),
                });
            }

            let validation = ConfigValidator::validate_text_with_context(
                node,
                rendered.format,
                &actual_text,
                None,
                context,
            );
            for check in &validation.checks {
                if check.severity != ConfigValidationSeverity::Pass {
                    differences.push(ConfigDifference {
                        category: "semantic-validation".to_string(),
                        detail: format!("{}: {}", check.title, check.detail),
                    });
                }
            }
        }

        if node.node_type == NodeType::NeoCli {
            if let Some(node_dir) = config_path.parent() {
                let sidecars = ConfigGenerator::sidecars_for_node_with_profile_and_context(
                    node, plugins, None, context,
                );
                for sidecar in &sidecars {
                    let sidecar_path = checked_sidecar_path(node_dir, &sidecar.relative_path)?;
                    match fs::metadata(&sidecar_path) {
                        Ok(_) => {
                            let actual_sidecar =
                                fs::read_to_string(&sidecar_path).with_context(|| {
                                    format!(
                                        "failed to read plugin sidecar {}",
                                        sidecar_path.display()
                                    )
                                })?;
                            let expected_sidecar_hash = sha256_hex(sidecar.text.as_bytes());
                            let actual_sidecar_hash = sha256_hex(actual_sidecar.as_bytes());
                            if actual_sidecar_hash != expected_sidecar_hash {
                                differences.push(ConfigDifference {
                                    category: "sidecar".to_string(),
                                    detail: format!(
                                        "plugin sidecar {} differs (expected {expected_sidecar_hash}, actual {actual_sidecar_hash})",
                                        sidecar.relative_path
                                    ),
                                });
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            differences.push(ConfigDifference {
                                category: "sidecar".to_string(),
                                detail: format!("missing plugin sidecar {}", sidecar.relative_path),
                            });
                        }
                        Err(error) => {
                            anyhow::bail!(
                                "plugin sidecar {} could not be inspected ({error})",
                                sidecar_path.display()
                            );
                        }
                    }
                }
            }
        }

        if differences.is_empty() {
            return Ok(ConfigDriftReport {
                node_name: node.name.clone(),
                node_type: node.node_type,
                config_path: config_path.to_path_buf(),
                status: ConfigDriftStatus::InSync,
                differences,
                expected_hash,
                actual_hash: Some(actual_hash),
            });
        }

        Ok(ConfigDriftReport {
            node_name: node.name.clone(),
            node_type: node.node_type,
            config_path: config_path.to_path_buf(),
            status: ConfigDriftStatus::Drifted,
            differences,
            expected_hash,
            actual_hash: Some(actual_hash),
        })
    }
}

fn checked_sidecar_path(node_dir: &Path, relative: &str) -> Result<PathBuf> {
    let rel = Path::new(relative);
    if rel.as_os_str().is_empty()
        || rel
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        anyhow::bail!("plugin sidecar path {relative:?} must be a contained relative path");
    }
    Ok(node_dir.join(rel))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigReconciliationReport {
    pub node_name: String,
    pub config_path: PathBuf,
    pub reconciled: bool,
    pub backup_path: Option<PathBuf>,
    pub bytes_written: usize,
    pub post_check_status: ConfigDriftStatus,
}

impl ConfigReconciliationReport {
    pub fn to_cli_text(&self) -> String {
        let mut lines = vec![
            format!(
                "config-reconciliation: {}",
                if self.reconciled {
                    "applied"
                } else {
                    "already-in-sync"
                }
            ),
            format!("node: {}", self.node_name),
            format!("path: {}", self.config_path.display()),
            format!("status: {}", self.post_check_status.label()),
        ];
        if let Some(backup) = &self.backup_path {
            lines.push(format!("backup-saved-to: {}", backup.display()));
        }
        if self.reconciled {
            lines.push(format!("bytes-written: {}", self.bytes_written));
        }
        lines.join("\n")
    }
}

pub struct ConfigReconciler;

impl ConfigReconciler {
    /// Reconciles on-disk configuration with canonical generated configuration.
    ///
    /// Automatically backs up drifted physical files before performing an atomic
    /// write to ensure zero configuration loss.
    pub fn reconcile(
        node: &NodeConfig,
        config_path: &Path,
        create_backup: bool,
    ) -> Result<ConfigReconciliationReport> {
        Self::reconcile_with_context(
            node,
            &[],
            &GenerationContext::default(),
            config_path,
            create_backup,
        )
    }

    /// Context-aware configuration reconciliation preserving duty and plugin sections.
    pub fn reconcile_with_context(
        node: &NodeConfig,
        plugins: &[PluginState],
        context: &GenerationContext,
        config_path: &Path,
        create_backup: bool,
    ) -> Result<ConfigReconciliationReport> {
        let initial_check =
            ConfigDriftDetector::check_with_context(node, plugins, context, config_path)?;
        if initial_check.status == ConfigDriftStatus::InSync {
            return Ok(ConfigReconciliationReport {
                node_name: node.name.clone(),
                config_path: config_path.to_path_buf(),
                reconciled: false,
                backup_path: None,
                bytes_written: 0,
                post_check_status: ConfigDriftStatus::InSync,
            });
        }

        let rendered = ConfigGenerator::render_for_node_with_context(node, plugins, None, context)?;
        let validation = ConfigValidator::validate_text_with_context(
            node,
            rendered.format,
            &rendered.text,
            None,
            context,
        );
        if !validation.is_success() {
            anyhow::bail!(
                "refusing to write invalid configuration: {}",
                validation.operator_summary()
            );
        }

        let mut backup_path = None;
        if config_backup_is_present(config_path, create_backup, fs::metadata(config_path))? {
            let timestamp = current_unix_time();
            let base_name = config_path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "config".to_string());
            let target_backup =
                unique_backup_path(config_path, &base_name, "drift-bak", timestamp)?;
            let data = fs::read(config_path).context("failed to read config for backup")?;
            StagedWrite::new(&target_backup, &data, true)?.commit()?;
            backup_path = Some(target_backup);
        }

        let contents = rendered.text.as_bytes();
        let mut bytes_written = contents.len();
        // Owner-only, matching `ConfigExporter`. Reconciling is a rewrite of the
        // same managed config, and writing it at the umask default silently
        // widened a 0600 file that can carry a wallet unlock password to 0644
        // — turning a drift repair into a permission downgrade.
        let staged = StagedWrite::new(config_path, contents, true)?;
        staged.commit()?;

        if node.node_type == NodeType::NeoCli {
            if let Some(node_dir) = config_path.parent() {
                let sidecars = ConfigGenerator::sidecars_for_node_with_profile_and_context(
                    node, plugins, None, context,
                );
                for sidecar in &sidecars {
                    let sidecar_path = checked_sidecar_path(node_dir, &sidecar.relative_path)?;
                    let staged_sidecar =
                        StagedWrite::new(&sidecar_path, sidecar.text.as_bytes(), true)?;
                    staged_sidecar.commit()?;
                    bytes_written += sidecar.text.len();
                }
            }
        }

        let post_check =
            ConfigDriftDetector::check_with_context(node, plugins, context, config_path)?;

        Ok(ConfigReconciliationReport {
            node_name: node.name.clone(),
            config_path: config_path.to_path_buf(),
            reconciled: true,
            backup_path,
            bytes_written,
            post_check_status: post_check.status,
        })
    }
}

/// Whether the config file reconciliation is about to replace exists and
/// should be backed up first.
///
/// Only NotFound means there is nothing to copy. Any other metadata failure
/// is returned rather than letting the reconcile overwrite the file without a
/// backup.
fn config_backup_is_present(
    config_path: &Path,
    create_backup: bool,
    metadata: std::io::Result<std::fs::Metadata>,
) -> Result<bool> {
    if !create_backup {
        return Ok(false);
    }
    match metadata {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| {
            format!(
                "config file {} could not be inspected for backup",
                config_path.display()
            )
        }),
    }
}

/// A backup name beside `config_path` that no file already occupies.
///
/// `suffix` says who took the copy, so an operator looking at a directory of
/// `.drift-bak.` and `.generate-bak.` files can tell which command produced
/// which. Shared with the headless generator, which makes the same promise
/// for the files it replaces.
pub(crate) fn unique_backup_path(
    config_path: &Path,
    base_name: &str,
    suffix: &str,
    timestamp: u64,
) -> Result<PathBuf> {
    let first = config_path.with_file_name(format!("{base_name}.{suffix}.{timestamp}"));
    if !backup_name_is_taken(&first)? {
        return Ok(first);
    }
    for seq in 1..=1_000 {
        let candidate =
            config_path.with_file_name(format!("{base_name}.{suffix}.{timestamp}.{seq}"));
        if !backup_name_is_taken(&candidate)? {
            return Ok(candidate);
        }
    }
    anyhow::bail!("could not allocate a unique {suffix} backup file after 1000 attempts");
}

/// Whether a name beside the config is already occupied.
///
/// Only NotFound means the name is free. A metadata failure that is not absence
/// is returned as an error rather than treated as an empty slot: handing the
/// name out could overwrite a backup this run never saw or make the write fail
/// later with no hint that the name was never inspectable.
fn backup_name_is_taken(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error)
            .with_context(|| format!("backup path {} could not be inspected", path.display())),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn current_unix_time() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "../../tests/unit/config/drift/tests.rs"]
mod tests;
