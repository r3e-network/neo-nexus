//! Additional headless CLI node operations: logs, diagnostics, restart holds, and port planning.

use super::super::*;

use super::workspace::{node_by_name, open_workspace, workspace_child_dir};
use crate::core::node::{plan_available_node_ports, DEFAULT_RPC_PORT};
use crate::core::operations::{EventKind, EventSeverity, NewRuntimeEvent};
use crate::core::runtime::{log_path_for, LogDiagnosisStatus, LogReader};
use crate::redaction::redact_sensitive_text;

const DEFAULT_CLI_LOG_LINES: usize = 100;
const MAX_CLI_LOG_LINES: usize = 2_000;
const LOG_READ_BUDGET_BYTES: usize = 256 * 1024;

/// `--node-logs <db> <node> [lines]`: print the redacted tail of a node's log.
pub(in crate::cli::actions) fn node_logs_action(args: &[String]) -> Result<CliAction> {
    if args.len() < 4 || args.len() > 5 {
        anyhow::bail!("usage: neo-nexus --node-logs <neonexus.db> <node> [lines]");
    }
    let lines_requested = if let Some(raw) = args.get(4) {
        raw.trim()
            .parse::<usize>()
            .with_context(|| format!("invalid line count: {raw}"))?
            .clamp(1, MAX_CLI_LOG_LINES)
    } else {
        DEFAULT_CLI_LOG_LINES
    };
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;
    let log_path = log_path_for(workspace_child_dir(&repository, "logs"), &node);
    let snapshot = LogReader::snapshot(&log_path, LOG_READ_BUDGET_BYTES)?;
    if snapshot.lines.is_empty() {
        return Ok(CliAction::PrintWithExitCode {
            exit_code: 0,
            text: format!(
                "No log output recorded for {} ({}).",
                node.name,
                log_path.display()
            ),
        });
    }
    let start = snapshot.lines.len().saturating_sub(lines_requested);
    let mut out = Vec::with_capacity(snapshot.lines.len() - start + 1);
    out.push(format!("log: {} ({})", node.name, snapshot.path.display()));
    for (idx, line) in snapshot.lines.iter().enumerate().skip(start) {
        out.push(format!("{:>6} | {}", idx + 1, redact_sensitive_text(line)));
    }
    Ok(CliAction::PrintWithExitCode {
        exit_code: 0,
        text: out.join("\n"),
    })
}

/// `--node-logs-diagnose <db> <node>`: run pattern diagnosis on a node's log tail.
pub(in crate::cli::actions) fn node_logs_diagnose_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 4, "--node-logs-diagnose")?;
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;
    let log_path = log_path_for(workspace_child_dir(&repository, "logs"), &node);
    let snapshot = LogReader::snapshot(&log_path, LOG_READ_BUDGET_BYTES)?;
    let diagnosis = LogReader::diagnose(&snapshot);

    let mut lines = vec![
        format!("node: {}", node.name),
        format!("path: {}", snapshot.path.display()),
        format!("status: {}", diagnosis.status.label()),
        format!("summary: {}", diagnosis.summary),
    ];
    for finding in &diagnosis.findings {
        lines.push(format!(
            "  - [{}] {} (line {}): {} -> {}",
            finding.status.label(),
            finding.label,
            finding.line_number,
            redact_sensitive_text(&finding.excerpt),
            finding.recommendation
        ));
    }
    let exit_code = i32::from(matches!(
        diagnosis.status,
        LogDiagnosisStatus::Warning | LogDiagnosisStatus::Critical
    ));
    Ok(CliAction::PrintWithExitCode {
        exit_code,
        text: lines.join("\n"),
    })
}

/// `--node-logs-diagnose-json <db> <node>`: print log pattern diagnosis as JSON.
pub(in crate::cli::actions) fn node_logs_diagnose_json_action(
    args: &[String],
) -> Result<CliAction> {
    require_arg_count(args, 4, "--node-logs-diagnose-json")?;
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;
    let log_path = log_path_for(workspace_child_dir(&repository, "logs"), &node);
    let snapshot = LogReader::snapshot(&log_path, LOG_READ_BUDGET_BYTES)?;
    let diagnosis = LogReader::diagnose(&snapshot);

    let findings: Vec<serde_json::Value> = diagnosis
        .findings
        .iter()
        .map(|finding| {
            serde_json::json!({
                "status": finding.status.label(),
                "label": finding.label,
                "line_number": finding.line_number,
                "excerpt": redact_sensitive_text(&finding.excerpt),
                "recommendation": finding.recommendation,
            })
        })
        .collect();
    let payload = serde_json::json!({
        "node_id": node.id,
        "node_name": node.name,
        "path": snapshot.path.display().to_string(),
        "status": diagnosis.status.label(),
        "summary": diagnosis.summary,
        "findings": findings,
    });
    let exit_code = i32::from(matches!(
        diagnosis.status,
        LogDiagnosisStatus::Warning | LogDiagnosisStatus::Critical
    ));
    Ok(CliAction::PrintWithExitCode {
        exit_code,
        text: serde_json::to_string_pretty(&payload)?,
    })
}

/// `--node-hold-restarts <db> <node> [reason...]`: pause watchdog restarts for one node.
pub(in crate::cli::actions) fn node_hold_restarts_action(args: &[String]) -> Result<CliAction> {
    if args.len() < 4 {
        anyhow::bail!("usage: neo-nexus --node-hold-restarts <neonexus.db> <node> [reason...]");
    }
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;
    let reason = if args.len() > 4 {
        args[4..].join(" ")
    } else {
        "held from CLI".to_string()
    };
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    repository.hold_node_restarts(&node.id, &reason, now)?;
    let message = format!("automatic restart held for {} ({reason})", node.name);
    let _ = repository.record_event(NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::WatchdogPolicyUpdated,
        severity: EventSeverity::Info,
        message: message.clone(),
    });
    Ok(CliAction::PrintWithExitCode {
        exit_code: 0,
        text: message,
    })
}

/// `--node-release-restarts <db> <node>`: resume watchdog restarts for one node.
pub(in crate::cli::actions) fn node_release_restarts_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 4, "--node-release-restarts")?;
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;
    repository.release_node_restarts(&node.id)?;
    let message = format!("automatic restart resumed for {}", node.name);
    let _ = repository.record_event(NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::WatchdogPolicyUpdated,
        severity: EventSeverity::Info,
        message: message.clone(),
    });
    Ok(CliAction::PrintWithExitCode {
        exit_code: 0,
        text: message,
    })
}

/// `--plan-ports <db> [preferred-rpc-port]`: suggest non-conflicting free ports.
pub(in crate::cli::actions) fn plan_ports_action(args: &[String]) -> Result<CliAction> {
    let assigned = compute_planned_ports(args, "--plan-ports")?;
    let mut lines = vec![
        format!("rpc-port: {}", assigned.rpc_port),
        format!("p2p-port: {}", assigned.p2p_port),
    ];
    if let Some(ws) = assigned.ws_port {
        lines.push(format!("ws-port: {ws}"));
    }
    Ok(CliAction::PrintWithExitCode {
        exit_code: 0,
        text: lines.join("\n"),
    })
}

/// `--plan-ports-json <db> [preferred-rpc-port]`: print planned free ports as JSON.
pub(in crate::cli::actions) fn plan_ports_json_action(args: &[String]) -> Result<CliAction> {
    let assigned = compute_planned_ports(args, "--plan-ports-json")?;
    let payload = serde_json::json!({
        "rpc_port": assigned.rpc_port,
        "p2p_port": assigned.p2p_port,
        "ws_port": assigned.ws_port,
    });
    Ok(CliAction::PrintWithExitCode {
        exit_code: 0,
        text: serde_json::to_string_pretty(&payload)?,
    })
}

fn compute_planned_ports(
    args: &[String],
    option: &str,
) -> Result<crate::core::node::PortAssignment> {
    if args.len() < 3 || args.len() > 4 {
        anyhow::bail!("usage: neo-nexus {option} <neonexus.db> [preferred-rpc-port]");
    }
    let preferred = if let Some(raw) = args.get(3) {
        raw.trim()
            .parse::<u16>()
            .with_context(|| format!("invalid preferred RPC port: {raw}"))?
    } else {
        DEFAULT_RPC_PORT
    };
    let repository = open_workspace(&args[2])?;
    let nodes = repository.list_nodes()?;
    plan_available_node_ports(&nodes, None, preferred, true)
        .context("failed to find non-conflicting free node ports")
}
