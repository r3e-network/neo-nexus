use crate::{
    catalog::{PluginId, PluginState},
    diagnostics::{CheckSeverity, DiagnosticCheck, DiagnosticResolution},
    types::{NodeConfig, NodeType, StorageEngine},
};

pub(in crate::diagnostics) fn plugin_checks(
    node: &NodeConfig,
    states: &[PluginState],
) -> Vec<DiagnosticCheck> {
    match node.node_type {
        NodeType::NeoGo => neo_go_checks(node),
        NodeType::NeoRs => neo_rs_checks(node),
        NodeType::NeoCli => neo_cli_plugin_checks(node, states),
        // Neo X nodes load no plugin assemblies: their services are flags and
        // config keys, so there is nothing here to check.
        NodeType::NeoXGeth | NodeType::NeoXReth => Vec::new(),
    }
}

/// What the RPC surface of this node actually is.
///
/// `rpc_port == 0` means the operator switched the listener off — the node
/// console refuses queries for exactly that reason. Reporting a pass there
/// claims a working RPC surface the node does not have; reporting a fault
/// would call a deliberate setting broken. It is a fact, so it is stated as
/// one and costs nothing.
fn rpc_check(node: &NodeConfig, exposed_detail: &str) -> DiagnosticCheck {
    if node.rpc_port == 0 {
        return DiagnosticCheck::new(
            CheckSeverity::Info,
            "RPC",
            "RPC is switched off for this node (rpc_port is 0), so nothing listens on it. This is a setting, not a fault.",
            DiagnosticResolution::NodeStudio,
        );
    }
    DiagnosticCheck::new(
        CheckSeverity::Pass,
        "RPC",
        exposed_detail,
        DiagnosticResolution::ConfigWorkspace,
    )
}

fn neo_go_checks(node: &NodeConfig) -> Vec<DiagnosticCheck> {
    let mut checks = vec![rpc_check(
        node,
        "neo-go exposes RPC through generated YAML configuration.",
    )];

    if node.storage_engine == StorageEngine::LevelDb {
        checks.push(DiagnosticCheck::new(
            CheckSeverity::Pass,
            "Storage",
            "neo-go LevelDB backend matches the generated DBConfiguration.",
            DiagnosticResolution::NodeStudio,
        ));
    } else {
        checks.push(DiagnosticCheck::new(
            CheckSeverity::Warning,
            "Storage",
            "neo-go support expects LevelDB in NeoNexus; switch storage before export.",
            DiagnosticResolution::NodeStudio,
        ));
    }

    checks
}

fn neo_rs_checks(node: &NodeConfig) -> Vec<DiagnosticCheck> {
    let mut checks = vec![rpc_check(
        node,
        "neo-rs exposes JSON-RPC through its TOML [rpc] section.",
    )];

    if node.storage_engine == StorageEngine::RocksDb {
        checks.push(DiagnosticCheck::new(
            CheckSeverity::Pass,
            "Storage",
            "neo-rs RocksDB backend matches the selected storage.",
            DiagnosticResolution::NodeStudio,
        ));
    } else {
        checks.push(DiagnosticCheck::new(
            CheckSeverity::Warning,
            "Storage",
            "neo-rs support expects RocksDB; switch storage before export.",
            DiagnosticResolution::NodeStudio,
        ));
    }

    checks
}

fn neo_cli_plugin_checks(node: &NodeConfig, states: &[PluginState]) -> Vec<DiagnosticCheck> {
    let mut checks = Vec::new();

    // The plugin only decides anything while a listener is wanted. With
    // rpc_port 0 the operator switched RPC off, so the plugin's state is
    // neither a pass nor a warning — and warning that "API access may be
    // unavailable" would call a deliberate setting a fault.
    if node.rpc_port == 0 {
        checks.push(DiagnosticCheck::new(
            CheckSeverity::Info,
            "RPC",
            "RPC is switched off for this node (rpc_port is 0), so the RpcServer plugin setting is not consulted. This is a setting, not a fault.",
            DiagnosticResolution::NodeStudio,
        ));
    } else if plugin_enabled(states, PluginId::RpcServer) {
        checks.push(DiagnosticCheck::new(
            CheckSeverity::Pass,
            "RPC",
            "RpcServer plugin is enabled.",
            DiagnosticResolution::PluginManager,
        ));
    } else {
        checks.push(DiagnosticCheck::new(
            CheckSeverity::Warning,
            "RPC",
            "RpcServer plugin is disabled, so API access may be unavailable.",
            DiagnosticResolution::PluginManager,
        ));
    }

    let expected_storage_plugin = match node.storage_engine {
        StorageEngine::LevelDb => PluginId::LevelDbStore,
        StorageEngine::RocksDb => PluginId::RocksDbStore,
    };

    if plugin_enabled(states, expected_storage_plugin) {
        checks.push(DiagnosticCheck::new(
            CheckSeverity::Pass,
            "Storage",
            format!("{expected_storage_plugin} plugin matches selected storage."),
            DiagnosticResolution::PluginManager,
        ));
    } else {
        checks.push(DiagnosticCheck::new(
            CheckSeverity::Warning,
            "Storage",
            format!(
                "{expected_storage_plugin} plugin should be enabled for {}.",
                node.storage_engine
            ),
            DiagnosticResolution::PluginManager,
        ));
    }

    checks
}

fn plugin_enabled(states: &[PluginState], plugin_id: PluginId) -> bool {
    states
        .iter()
        .any(|state| state.plugin_id == plugin_id && state.enabled)
}
