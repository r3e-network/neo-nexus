//! NeoGo module definitions
//!
//! NeoGo uses Go modules instead of traditional plugins.
//! These are compiled extensions that modify node behavior.

/// Module installation needs a source build; this catalog is not an installer.
pub fn install_module(module_id: &str, _working_dir: &std::path::Path) -> anyhow::Result<()> {
    anyhow::bail!(
        "NeoGo module '{module_id}' was not installed: automated source integration and rebuilding are not implemented. No files were changed. Verify the module against your NeoGo version, integrate it in the runtime's source workspace, rebuild, deploy and restart. Built-in services can instead use supported YAML settings or the Plugins page's RPC configuration control."
    )
}

/// Generic module ids have no verified mapping to NeoGo service configuration.
pub fn toggle_module(
    module_id: &str,
    _enabled: bool,
    _working_dir: &std::path::Path,
) -> anyhow::Result<()> {
    anyhow::bail!(
        "NeoGo module '{module_id}' was not changed: generic module configuration is not implemented. No files were changed. Configure the built-in service using settings supported by your NeoGo version; use the Plugins page's RPC control for managed JSON-RPC configuration on a stopped node, then launch it again. Missing configuration must be generated before editing it."
    )
}
