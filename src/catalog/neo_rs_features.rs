//! Neo-rs Cargo feature definitions
//!
//! Neo-rs uses Cargo features instead of runtime plugins.
//! Features require recompilation when toggled.

pub fn toggle_feature(
    feature_id: &str,
    _enabled: bool,
    _ctx: &crate::config::GenerationContext,
) -> anyhow::Result<()> {
    anyhow::bail!(
        "NeoRs feature '{feature_id}' was not changed: automated Cargo feature management is not implemented and the runtime source workspace is not provided. No files were changed. Select features supported by your NeoRs version in its Cargo build configuration, rebuild the runtime, deploy the binary and restart."
    )
}
