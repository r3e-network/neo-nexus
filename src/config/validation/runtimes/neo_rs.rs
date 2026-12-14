mod blockchain;
mod consensus;
mod network;
mod p2p;
mod rpc;
mod storage;

use crate::types::NodeConfig;

use super::super::{
    super::format::{GenerationContext, RuntimeConfigProfile},
    checks::{check_toml_absent, check_toml_bool, check_toml_string},
    model::ConfigValidationReport,
};

pub(in crate::config::validation) fn validate_neo_rs_config(
    node: &NodeConfig,
    text: &str,
    profile: Option<&RuntimeConfigProfile>,
    context: &GenerationContext,
    report: &mut ConfigValidationReport,
) {
    let value: toml::Value = match toml::from_str(text) {
        Ok(value) => {
            report.pass("Parse", "TOML parsed successfully.");
            value
        }
        Err(error) => {
            report.critical("Parse", format!("TOML parse failed: {error}"));
            return;
        }
    };

    network::check(node, profile, report, &value);
    storage::check(node, report, &value);
    p2p::check(node, profile, context, report, &value);
    rpc::check(node, report, &value);
    consensus::check(profile, context, report, &value);
    blockchain::check(node, report, &value);
    for path in [
        &["indexer"][..],
        &["state_service", "track_during_catchup"],
        &["application_logs", "exception_policy"],
        &["tokens_tracker", "exception_policy"],
    ] {
        check_toml_absent(report, &value, path, "Unsupported neo-rs setting");
    }
    let indexing = context.role == Some(crate::roles::NodeRole::Indexer);
    for (service, policy) in [
        ("application_logs", "Ignore"),
        ("tokens_tracker", "StopPlugin"),
    ] {
        check_toml_bool(
            report,
            &value,
            &[service, "enabled"],
            indexing || (service == "application_logs" && context.role == Some(NodeRole::Auditor)),
            "Indexing service",
        );
        check_toml_string(
            report,
            &value,
            &[service, "unhandled_exception_policy"],
            policy,
            "Service exception policy",
        );
    }
    use crate::roles::NodeRole;
    let state = matches!(
        context.role,
        Some(NodeRole::State | NodeRole::StateValidator | NodeRole::Auditor)
    );
    let expected = context.state_signer();
    let auto_verify = value
        .get("state_service")
        .and_then(|v| v.get("auto_verify"));
    if auto_verify.is_some() || expected.is_some() {
        check_toml_bool(
            report,
            &value,
            &["state_service", "auto_verify"],
            expected.is_some(),
            "State root signing",
        );
    }
    if let Some(expected) = expected {
        if value
            .get("signer_service")
            .and_then(|v| serde_json::to_value(v).ok())
            != Some(expected)
        {
            report.critical(
                "State signer",
                "Expected only the bound state-root signing key and purpose.",
            );
        } else {
            report.pass(
                "State signer",
                "State signing policy matches the bound key.",
            );
        }
    } else {
        check_toml_absent(
            report,
            &value,
            &["signer_service"],
            "Unexpected native signer",
        );
    }
    if context.neo_rs_identity.is_some() {
        check_toml_absent(
            report,
            &value,
            &["unlock_wallet"],
            "Native wallet must be supplied at launch",
        );
        check_toml_absent(report, &value, &["dbft"], "Conflicting dBFT override");
    }
    for key in ["enabled", "full_state"] {
        check_toml_bool(
            report,
            &value,
            &["state_service", key],
            state,
            "State service",
        );
    }
}
