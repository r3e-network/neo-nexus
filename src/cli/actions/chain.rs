use super::*;

use crate::core::node::ChainFamily;
use crate::core::node_chain::{
    designation_status, governance_snapshot, mempool_telemetry, peer_telemetry, ChainRole,
    GovernanceSnapshot, MempoolCongestion, MempoolTelemetry, PeerConnectivity, PeerTelemetry,
    RoleDesignation,
};

/// Chain reads take the same three seconds as the RPC health probe: an operator
/// waiting at a terminal should get an answer or a failure quickly.
const CHAIN_TIMEOUT: Duration = Duration::from_secs(3);

pub(in crate::cli::actions) fn designation_action(args: &[String]) -> Result<CliAction> {
    let report = designation_report(args)?;
    Ok(CliAction::PrintWithExitCode {
        text: report.to_cli_text(),
        exit_code: designation_exit_code(&report),
    })
}

pub(in crate::cli::actions) fn designation_json_action(args: &[String]) -> Result<CliAction> {
    let report = designation_report(args)?;
    // Exit non-zero when the key was checked and is not designated, so a
    // deployment script can gate on it. An unreadable chain is a different
    // failure and already returns an error.
    Ok(CliAction::PrintWithExitCode {
        text: designation_json_text(&report)?,
        exit_code: designation_exit_code(&report),
    })
}

/// Only a key that was compared and found absent fails.
///
/// With no public key the command answers "who holds this role", and nothing
/// about this node was checked. Reporting that as "not designated" asserts a
/// verdict the chain read does not support — and a monitoring script gating on
/// the exit code would alarm on a node that may well be designated. The JSON
/// field is deliberately nullable for the same reason.
fn designation_exit_code(report: &RoleDesignation) -> i32 {
    i32::from(report.includes_node_key == Some(false))
}

fn designation_report(args: &[String]) -> Result<RoleDesignation> {
    let option = args.get(1).map_or("--designation", String::as_str);
    if args.len() < 4 || args.len() > 5 {
        anyhow::bail!(
            "usage: neo-nexus {option} <rpc-endpoint> \
             <state-validator|oracle|neofs-alphabet|p2p-notary> [public-key]"
        );
    }
    let role = parse_chain_role(&args[3])?;
    let public_key = args.get(4).map(String::as_str);
    designation_status(&args[2], role, public_key, CHAIN_TIMEOUT)
        .map_err(|error| anyhow::anyhow!("{}", error.message()))
}

/// Accepts the operator-facing spellings rather than the on-chain integers: a
/// mistyped number would silently query a different duty.
fn parse_chain_role(value: &str) -> Result<ChainRole> {
    let normalized = value.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    // Matched two ways: the contract's own CamelCase label with the separators
    // stripped, and the hyphenated spelling an operator is more likely to type.
    let compact = normalized.replace('-', "");
    ChainRole::ALL
        .into_iter()
        .find(|role| {
            let label = role.label().to_ascii_lowercase();
            label == compact || label == normalized
        })
        .with_context(|| {
            format!(
                "unsupported chain role: {value}; expected one of {}",
                ChainRole::ALL
                    .map(|role| role.label().to_string())
                    .join(", ")
            )
        })
}

pub(in crate::cli::actions) fn governance_text(args: &[String]) -> Result<String> {
    Ok(governance_report(args)?.to_cli_text())
}

pub(in crate::cli::actions) fn governance_json_action(args: &[String]) -> Result<CliAction> {
    let report = governance_report(args)?;
    Ok(CliAction::Print(governance_json_text(&report)?))
}

fn governance_report(args: &[String]) -> Result<GovernanceSnapshot> {
    let option = args.get(1).map_or("--governance", String::as_str);
    require_arg_count(args, 3, option)?;
    governance_snapshot(&args[2], CHAIN_TIMEOUT)
        .map_err(|error| anyhow::anyhow!("{}", error.message()))
}

pub(in crate::cli::actions) fn peer_health_action(args: &[String]) -> Result<CliAction> {
    let report = peer_telemetry_report(args)?;
    let exit_code = i32::from(report.connectivity != PeerConnectivity::Healthy);
    Ok(CliAction::PrintWithExitCode {
        exit_code,
        text: report.to_cli_text(),
    })
}

pub(in crate::cli::actions) fn peer_health_json_action(args: &[String]) -> Result<CliAction> {
    let report = peer_telemetry_report(args)?;
    let exit_code = if report.connectivity == PeerConnectivity::Healthy {
        0
    } else {
        1
    };
    Ok(CliAction::PrintWithExitCode {
        exit_code,
        text: serde_json::to_string_pretty(&report)?,
    })
}

fn peer_telemetry_report(args: &[String]) -> Result<PeerTelemetry> {
    if args.len() < 3 || args.len() > 4 {
        anyhow::bail!("usage: neo-nexus --peer-health <rpc-endpoint> [neo-n3|neo-x]");
    }
    let family = parse_chain_family(args.get(3).map(String::as_str))?;
    peer_telemetry(&args[2], family, CHAIN_TIMEOUT)
        .map_err(|error| anyhow::anyhow!("{}", error.message()))
}

pub(in crate::cli::actions) fn mempool_status_action(args: &[String]) -> Result<CliAction> {
    let report = mempool_telemetry_report(args)?;
    let exit_code = i32::from(report.congestion != MempoolCongestion::Normal);
    Ok(CliAction::PrintWithExitCode {
        exit_code,
        text: report.to_cli_text(),
    })
}

pub(in crate::cli::actions) fn mempool_status_json_action(args: &[String]) -> Result<CliAction> {
    let report = mempool_telemetry_report(args)?;
    let exit_code = if report.congestion == MempoolCongestion::Normal {
        0
    } else {
        1
    };
    Ok(CliAction::PrintWithExitCode {
        exit_code,
        text: serde_json::to_string_pretty(&report)?,
    })
}

fn mempool_telemetry_report(args: &[String]) -> Result<MempoolTelemetry> {
    if args.len() < 3 || args.len() > 4 {
        anyhow::bail!("usage: neo-nexus --mempool-status <rpc-endpoint> [neo-n3|neo-x]");
    }
    let family = parse_chain_family(args.get(3).map(String::as_str))?;
    mempool_telemetry(&args[2], family, CHAIN_TIMEOUT)
        .map_err(|error| anyhow::anyhow!("{}", error.message()))
}

fn parse_chain_family(value: Option<&str>) -> Result<ChainFamily> {
    let Some(raw) = value else {
        return Ok(ChainFamily::NeoN3);
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "neo-n3" | "neon3" | "n3" => Ok(ChainFamily::NeoN3),
        "neo-x" | "neox" | "x" => Ok(ChainFamily::NeoX),
        other => anyhow::bail!("unsupported chain family: {other}; expected neo-n3 or neo-x"),
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/cli/chain/tests.rs"]
mod tests;
