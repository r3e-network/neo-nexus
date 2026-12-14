use std::path::Path;

use crate::{
    catalog::PluginState,
    config::{
        ConfigGenerator, ConfigValidationCheck, ConfigValidationSeverity, ConfigValidator,
        RenderedConfig,
    },
    diagnostics::{CheckSeverity, ConfigContextSource, DiagnosticCheck, DiagnosticResolution},
    launch::{runtime_args_include_config, LaunchPlan},
    types::{NodeConfig, NodeType},
};

pub(in crate::diagnostics) fn managed_config_checks(
    node: &NodeConfig,
    launch_plan: Option<&LaunchPlan>,
) -> Vec<DiagnosticCheck> {
    let configured_external_config = runtime_args_include_config(node.node_type, &node.args);

    if configured_external_config {
        return vec![DiagnosticCheck::new(
            CheckSeverity::Warning,
            "Managed config",
            format!(
                "{} runtime args already include a config flag; NeoNexus will preserve it and will not inject the generated managed config.",
                node.node_type
            ),
            DiagnosticResolution::NodeStudio,
        )];
    }

    let detail = match launch_plan.and_then(|plan| plan.managed_config_path.as_ref()) {
        Some(path) => format!(
            "NeoNexus will launch with generated managed config {}.",
            path.display()
        ),
        None => match node.node_type {
            NodeType::NeoCli => {
                "NeoNexus manages neo-cli config.json in the process working directory.".to_string()
            }
            NodeType::NeoGo => {
                "NeoNexus will inject generated YAML config with --config-file at launch."
                    .to_string()
            }
            NodeType::NeoRs => {
                "NeoNexus will inject generated TOML config with --config at launch.".to_string()
            }
            NodeType::NeoXGeth => {
                "NeoNexus will inject generated TOML config with --config at launch; the data \
                 directory must be initialised from the published Neo X genesis first."
                    .to_string()
            }
            NodeType::NeoXReth => {
                "NeoNexus will inject generated TOML config with --config at launch; the chain \
                 and every port are launch flags for this client."
                    .to_string()
            }
        },
    };

    vec![DiagnosticCheck::new(
        CheckSeverity::Pass,
        "Managed config",
        detail,
        DiagnosticResolution::ConfigWorkspace,
    )]
}

/// Configuration findings for the file a launch would write.
///
/// The render and the validation share one context, so they describe the same
/// node: rendering a duty-less, wallet-less file and then validating *that*
/// agreed with itself and with nothing else, and a private lab validator was
/// reported with a network magic, a seed list and a committee it does not use.
pub(in crate::diagnostics) fn config_checks(
    node: &NodeConfig,
    plugin_states: &[PluginState],
    source: &ConfigContextSource<'_>,
    config_path: Option<&Path>,
) -> Vec<DiagnosticCheck> {
    let context = match source.resolve(node, config_path) {
        Ok(context) => context,
        Err(error) => {
            return vec![DiagnosticCheck::new(
                CheckSeverity::Critical,
                "Config context",
                format!(
                    "The configuration a launch would write cannot be resolved, so this node has no trustworthy configuration findings: {error:#}"
                ),
                DiagnosticResolution::ConfigWorkspace,
            )];
        }
    };

    let rendered =
        match ConfigGenerator::render_for_node_with_context(node, plugin_states, None, &context) {
            Ok(rendered) => rendered,
            Err(error) => {
                return vec![DiagnosticCheck::new(
                    CheckSeverity::Critical,
                    "Config",
                    format!("Managed config rendering failed: {error}"),
                    DiagnosticResolution::ConfigWorkspace,
                )];
            }
        };

    config_validation_checks(
        &rendered,
        ConfigValidator::validate_text_with_context(
            node,
            rendered.format,
            &rendered.text,
            None,
            &context,
        )
        .checks,
    )
}

fn config_validation_checks(
    rendered: &RenderedConfig,
    checks: Vec<ConfigValidationCheck>,
) -> Vec<DiagnosticCheck> {
    std::iter::once(DiagnosticCheck::new(
        CheckSeverity::Pass,
        "Config format",
        format!("Managed config renders as {}.", rendered.format.label()),
        DiagnosticResolution::ConfigWorkspace,
    ))
    .chain(checks.into_iter().map(|check| {
        DiagnosticCheck::new(
            severity_from_config_validation(check.severity),
            config_check_title(check.title),
            check.detail,
            DiagnosticResolution::ConfigWorkspace,
        )
    }))
    .collect()
}

fn severity_from_config_validation(severity: ConfigValidationSeverity) -> CheckSeverity {
    match severity {
        ConfigValidationSeverity::Pass => CheckSeverity::Pass,
        ConfigValidationSeverity::Warning => CheckSeverity::Warning,
        ConfigValidationSeverity::Critical => CheckSeverity::Critical,
    }
}

fn config_check_title(title: &'static str) -> &'static str {
    match title {
        "Parse" => "Config parse",
        "Format" => "Config format",
        "Network magic" => "Config network",
        "Network type" => "Config network",
        "Storage engine" | "Storage backend" => "Config storage",
        "Data directory" => "Config storage",
        "Read-only storage" => "Config storage",
        "P2P port" | "P2P bind" => "Config P2P",
        "Seed list" | "Seed nodes" => "Config seeds",
        "RPC port" | "RPC bind" | "RPC enabled" | "RPC plugin" => "Config RPC",
        "Consensus" | "Consensus auto start" | "Consensus validators" => "Config consensus",
        "Block time" | "Max transactions" => "Config chain",
        "Wallet unlock" => "Config wallet",
        "Plugin list" => "Config plugins",
        "Standby committee" | "Validators count" => "Config consensus",
        _ => "Config",
    }
}
