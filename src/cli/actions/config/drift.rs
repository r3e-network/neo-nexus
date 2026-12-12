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

    let exit_code = if report.post_check_status.is_in_sync() {
        0
    } else {
        1
    };

    Ok(CliAction::PrintWithExitCode {
        exit_code,
        text: report.to_cli_text(),
    })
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
    let role = repository.load_node_role(&node.id)?;
    let mut context = role.map_or_else(
        crate::core::workspace::GenerationContext::default,
        crate::core::workspace::GenerationContext::for_role,
    );
    if let Some(parent) = config_path.parent() {
        context = context.with_node_dir(parent);
    }
    Ok((plugins, repository.lab_context(node, context, config_path)?))
}

fn open_workspace(db_path: &str) -> Result<Repository> {
    let path = PathBuf::from(db_path);
    if !path.is_file() {
        anyhow::bail!(
            "workspace database {} does not exist; pass an existing neonexus.db",
            path.display()
        );
    }
    Repository::open(&path)
        .with_context(|| format!("failed to open workspace database {}", path.display()))
}

fn find_node_by_name(repository: &Repository, name: &str) -> Result<NodeConfig> {
    repository.node_by_name_or_id(name)
}
