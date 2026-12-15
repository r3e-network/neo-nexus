use std::{collections::BTreeMap, path::Path};

use crate::{
    catalog::PluginState,
    roles::NodeRole,
    types::{node_workspace_path, NodeConfig},
};

use super::{
    checks::{binary_checks, config_checks, plugin_checks, status_check, version_check},
    ports::port_checks,
    CheckSeverity, ConfigContextSource, DiagnosticCheck, DiagnosticResolution, FleetDiagnostics,
    NodeDiagnostics,
};

pub fn evaluate_fleet(
    nodes: &[NodeConfig],
    plugin_states: &BTreeMap<String, Vec<PluginState>>,
    source: &ConfigContextSource<'_>,
) -> FleetDiagnostics {
    evaluate_fleet_inner(nodes, plugin_states, source, None, None)
}

/// Evaluate the fleet including workspace-level role/runtime-root checks
/// (such as verifying `neo-cli` signing nodes have per-node runtime roots).
pub fn evaluate_fleet_with_roles(
    nodes: &[NodeConfig],
    plugin_states: &BTreeMap<String, Vec<PluginState>>,
    roles: &BTreeMap<String, NodeRole>,
    nodes_root: &Path,
    source: &ConfigContextSource<'_>,
) -> FleetDiagnostics {
    evaluate_fleet_inner(nodes, plugin_states, source, Some(roles), Some(nodes_root))
}

fn evaluate_fleet_inner(
    nodes: &[NodeConfig],
    plugin_states: &BTreeMap<String, Vec<PluginState>>,
    source: &ConfigContextSource<'_>,
    roles: Option<&BTreeMap<String, NodeRole>>,
    nodes_root: Option<&Path>,
) -> FleetDiagnostics {
    let diagnostics: Vec<NodeDiagnostics> = nodes
        .iter()
        .map(|node| {
            let role = roles.and_then(|map| map.get(&node.id).copied());
            evaluate_node_with_role(
                node,
                nodes,
                plugin_states
                    .get(&node.id)
                    .map_or(&[] as &[PluginState], Vec::as_slice),
                role,
                nodes_root,
                source,
            )
        })
        .collect();

    let ready_nodes = diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_ready())
        .count();
    let warning_count = diagnostics.iter().map(NodeDiagnostics::warning_count).sum();
    let critical_count = diagnostics
        .iter()
        .map(NodeDiagnostics::critical_count)
        .sum();
    // Zero nodes were evaluated: there is no score, not a perfect one.
    let score = if diagnostics.is_empty() {
        0
    } else {
        diagnostics
            .iter()
            .map(|diagnostic| diagnostic.score)
            .sum::<usize>()
            / diagnostics.len()
    };

    FleetDiagnostics {
        score,
        ready_nodes,
        warning_count,
        critical_count,
        nodes: diagnostics,
    }
}

pub fn evaluate_node(
    node: &NodeConfig,
    all_nodes: &[NodeConfig],
    plugin_states: &[PluginState],
    source: &ConfigContextSource<'_>,
) -> NodeDiagnostics {
    evaluate_node_with_role(node, all_nodes, plugin_states, None, None, source)
}

pub fn evaluate_node_with_role(
    node: &NodeConfig,
    all_nodes: &[NodeConfig],
    plugin_states: &[PluginState],
    role: Option<NodeRole>,
    nodes_root: Option<&Path>,
    source: &ConfigContextSource<'_>,
) -> NodeDiagnostics {
    let mut checks = Vec::new();
    checks.extend(binary_checks(node));
    checks.extend(super::checks::chain_identity_checks(node));
    checks.extend(super::checks::managed_config_checks(node, None));
    // The fleet view knows the workspace, not the launch plan, so the managed
    // path is resolved from the workspace root the launcher writes under.
    checks.extend(config_checks(node, plugin_states, source, None));
    checks.push(version_check(node));
    checks.push(status_check(node));
    checks.extend(port_checks(node, all_nodes));
    checks.extend(plugin_checks(node, plugin_states));
    if let Some(root) = nodes_root {
        if let Ok(work_dir) = node_workspace_path(root, &node.id) {
            if let Some(reason) =
                crate::core::node_signer::check_neo_cli_signing_runtime_root(node, role, &work_dir)
            {
                checks.push(DiagnosticCheck::new(
                    CheckSeverity::Critical,
                    "Signing runtime root",
                    reason,
                    DiagnosticResolution::NodeStudio,
                ));
            }
        }
    }

    let penalty = checks
        .iter()
        .map(|check| check.severity.score_penalty())
        .sum::<usize>();
    let score = 100usize.saturating_sub(penalty);

    NodeDiagnostics {
        node_id: node.id.clone(),
        node_name: node.name.clone(),
        score,
        checks,
    }
}
