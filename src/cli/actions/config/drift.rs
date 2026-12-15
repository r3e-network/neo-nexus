use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::super::*;
use crate::core::node::{node_workspace_path, NodeConfig};
use crate::core::workspace::{ConfigDriftDetector, ConfigExporter, ConfigReconciler, Repository};

pub(in crate::cli::actions) fn check_config_drift_action(args: &[String]) -> Result<CliAction> {
    if args.len() < 4 || args.len() > 5 {
        anyhow::bail!(
            "usage: neo-nexus --check-config-drift <neonexus.db> <node-name> [config-path]"
        );
    }
    let repository = open_workspace(&args[2])?;
    let node = find_node_by_name(&repository, &args[3])?;
    let config_path = resolve_config_path(&repository, &node, args.get(4).map(String::as_str))?;
    let (plugins, context) = load_node_context(&repository, &node, &config_path)?;
    let report = ConfigDriftDetector::check_with_context(&node, &plugins, &context, &config_path)?;

    Ok(CliAction::PrintWithExitCode {
        exit_code: report.exit_code(),
        text: report.to_cli_text(),
    })
}

pub(in crate::cli::actions) fn check_config_drift_json_action(
    args: &[String],
) -> Result<CliAction> {
    if args.len() < 4 || args.len() > 5 {
        anyhow::bail!(
            "usage: neo-nexus --check-config-drift-json <neonexus.db> <node-name> [config-path]"
        );
    }
    let repository = open_workspace(&args[2])?;
    let node = find_node_by_name(&repository, &args[3])?;
    let config_path = resolve_config_path(&repository, &node, args.get(4).map(String::as_str))?;
    let (plugins, context) = load_node_context(&repository, &node, &config_path)?;
    let report = ConfigDriftDetector::check_with_context(&node, &plugins, &context, &config_path)?;

    Ok(CliAction::PrintWithExitCode {
        exit_code: report.exit_code(),
        text: serde_json::to_string_pretty(&report)?,
    })
}

pub(in crate::cli::actions) fn reconcile_node_config_action(args: &[String]) -> Result<CliAction> {
    if args.len() < 4 || args.len() > 5 {
        anyhow::bail!(
            "usage: neo-nexus --reconcile-node-config <neonexus.db> <node-name> [config-path]"
        );
    }
    let repository = open_workspace(&args[2])?;
    let node = find_node_by_name(&repository, &args[3])?;
    let config_path = resolve_config_path(&repository, &node, args.get(4).map(String::as_str))?;
    let (plugins, context) = load_node_context(&repository, &node, &config_path)?;
    let report =
        ConfigReconciler::reconcile_with_context(&node, &plugins, &context, &config_path, true)?;
    let note = journal_config_reconcile(&repository, &report);
    let exit_code = if report.post_check_status.is_in_sync() {
        0
    } else {
        1
    };
    let mut text = report.to_cli_text();
    if let Some(note) = note {
        text.push_str(&format!("{note}\n"));
    }
    Ok(CliAction::PrintWithExitCode { exit_code, text })
}

pub(in crate::cli::actions) fn reconcile_node_config_json_action(
    args: &[String],
) -> Result<CliAction> {
    if args.len() < 4 || args.len() > 5 {
        anyhow::bail!(
            "usage: neo-nexus --reconcile-node-config-json <neonexus.db> <node-name> [config-path]"
        );
    }
    let repository = open_workspace(&args[2])?;
    let node = find_node_by_name(&repository, &args[3])?;
    let config_path = resolve_config_path(&repository, &node, args.get(4).map(String::as_str))?;
    let (plugins, context) = load_node_context(&repository, &node, &config_path)?;
    let report =
        ConfigReconciler::reconcile_with_context(&node, &plugins, &context, &config_path, true)?;
    if let Some(note) = journal_config_reconcile(&repository, &report) {
        eprintln!("{note}");
    }
    let exit_code = if report.post_check_status.is_in_sync() {
        0
    } else {
        1
    };

    Ok(CliAction::PrintWithExitCode {
        exit_code,
        text: serde_json::to_string_pretty(&report)?,
    })
}

fn journal_config_reconcile(
    repository: &Repository,
    report: &crate::core::workspace::ConfigReconciliationReport,
) -> Option<String> {
    let message = if report.reconciled {
        format!(
            "{}: config rewritten ({} bytes){}; now {}",
            report.node_name,
            report.bytes_written,
            report
                .backup_path
                .as_ref()
                .map(|path| format!(", previous file kept at {}", path.display()))
                .unwrap_or_default(),
            report.post_check_status.label(),
        )
    } else {
        format!(
            "{}: already matches what this workspace would generate",
            report.node_name
        )
    };
    super::super::journal_cli_event(
        repository,
        NewRuntimeEvent {
            node_id: None,
            node_name: Some(report.node_name.clone()),
            kind: EventKind::ConfigApplied,
            severity: EventSeverity::Info,
            message,
        },
    )
}

fn resolve_config_path(
    repository: &Repository,
    node: &NodeConfig,
    explicit: Option<&str>,
) -> Result<PathBuf> {
    if let Some(raw) = explicit {
        return Ok(PathBuf::from(raw));
    }
    let nodes_dir = repository
        .db_path()
        .parent()
        .map_or_else(|| PathBuf::from("nodes"), |parent| parent.join("nodes"));
    let work_dir = node_workspace_path(nodes_dir, &node.id)?;
    Ok(ConfigExporter::managed_target_path(&work_dir, node))
}

fn load_node_context(
    repository: &Repository,
    node: &NodeConfig,
    config_path: &Path,
) -> Result<(
    Vec<crate::core::runtime::PluginState>,
    crate::core::workspace::GenerationContext,
)> {
    let plugins = repository.list_plugin_states(&node.id)?;
    // The expectation is the file a launch writes, signer included: comparing a
    // signer-bound node against a wallet-less render reported drift that never
    // existed, and reconciling it wrote the duty off.
    let registry = signer_registry_for(repository, node)?;
    let context = crate::core::node_signer::expected_config_context(
        repository,
        registry.as_ref(),
        node,
        config_path,
    )?;
    Ok((plugins, context))
}

/// The registry a signing node needs, loaded only when it needs one.
fn signer_registry_for(
    repository: &Repository,
    node: &NodeConfig,
) -> Result<Option<crate::signing::SignerRegistry>> {
    signer_registry_for_any(repository, std::iter::once(node))
}

/// The same for a set of nodes: one registry covers every node that needs one.
///
/// The rule itself lives with the signer dispatch, because drift, export and
/// diagnostics all have to agree on which nodes sign.
pub(super) fn signer_registry_for_any<'a>(
    repository: &Repository,
    nodes: impl IntoIterator<Item = &'a NodeConfig>,
) -> Result<Option<crate::signing::SignerRegistry>> {
    crate::core::node_signer::signer_registry_for_any(repository, nodes)
}

fn open_workspace(db_path: &str) -> Result<Repository> {
    let path = PathBuf::from(db_path);
    ensure_workspace_database(&path)?;
    Repository::open(&path)
        .with_context(|| format!("failed to open workspace database {}", path.display()))
}

fn find_node_by_name(repository: &Repository, name: &str) -> Result<NodeConfig> {
    repository.node_by_name_or_id(name)
}
