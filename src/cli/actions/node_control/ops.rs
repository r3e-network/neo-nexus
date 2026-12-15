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
        let parsed = raw
            .trim()
            .parse::<usize>()
            .with_context(|| format!("invalid line count: {raw}"))?;
        anyhow::ensure!(
            (1..=MAX_CLI_LOG_LINES).contains(&parsed),
            "--node-logs lines must be between 1 and {MAX_CLI_LOG_LINES}, got {raw}"
        );
        parsed
    } else {
        DEFAULT_CLI_LOG_LINES
    };
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;
    let log_path = log_path_for(workspace_child_dir(&repository, "logs"), &node);
    let snapshot = LogReader::snapshot_with_file_positions(&log_path, LOG_READ_BUDGET_BYTES)?;
    if snapshot.lines.is_empty() {
        // A window that ends inside a line is not a log that was never
        // written, and the two must not share a sentence.
        let text = if snapshot.holds_no_complete_line() {
            format!(
                "No complete line in the last {} bytes of {} ({}): the window ends inside a line \
                 with no newline yet.",
                LOG_READ_BUDGET_BYTES,
                node.name,
                log_path.display()
            )
        } else {
            format!(
                "No log output recorded for {} ({}).",
                node.name,
                log_path.display()
            )
        };
        return Ok(CliAction::PrintWithExitCode { exit_code: 0, text });
    }
    let start = snapshot.lines.len().saturating_sub(lines_requested);
    let mut out = Vec::with_capacity(snapshot.lines.len() - start + 1);
    out.push(format!("log: {} ({})", node.name, snapshot.path.display()));
    if snapshot.truncated && !snapshot.numbers_are_file_positions() {
        out.push(
            "note: line numbers count from the first line shown; the log before this window was not read"
                .to_string(),
        );
    }
    for (idx, line) in snapshot.lines.iter().enumerate().skip(start) {
        out.push(format!(
            "{:>6} | {}",
            snapshot.line_number(idx),
            redact_sensitive_text(line)
        ));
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
    let snapshot = LogReader::snapshot_with_file_positions(&log_path, LOG_READ_BUDGET_BYTES)?;
    let diagnosis = LogReader::diagnose(&snapshot);

    let mut lines = vec![
        format!("node: {}", node.name),
        format!("path: {}", snapshot.path.display()),
        format!("status: {}", diagnosis.status.label()),
        format!("summary: {}", diagnosis.summary),
    ];
    if snapshot.truncated && !snapshot.numbers_are_file_positions() {
        lines.push(
            "note: line numbers count from the first line shown; the log before this window was not read"
                .to_string(),
        );
    }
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
    let snapshot = LogReader::snapshot_with_file_positions(&log_path, LOG_READ_BUDGET_BYTES)?;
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
        "line_numbers_are_file_positions": snapshot.numbers_are_file_positions(),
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
    // Already held: keep when it was held and why. Re-running the command must
    // not overwrite the original time and reason with "held from CLI" — those
    // are what an incident review reads — and a state that is already in place
    // is not a change, so it journals nothing.
    if let Some((held_at, held_reason)) = repository.node_restart_hold(&node.id)? {
        return Ok(CliAction::PrintWithExitCode {
            exit_code: 0,
            text: format!(
                "automatic restart is already held for {} (since {held_at}: {held_reason}); \
                 nothing changed",
                node.name
            ),
        });
    }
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
    let mut message = format!("automatic restart held for {} ({reason})", node.name);
    if let Some(warning) = super::journal_failure_note(
        &repository,
        NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind: EventKind::WatchdogPolicyUpdated,
            severity: EventSeverity::Info,
            message: message.clone(),
        },
    ) {
        message.push('\n');
        message.push_str(&warning);
    }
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
    // Releasing a node that was never held used to print "resumed" and journal
    // a policy change that never happened, so the audit trail could not tell a
    // release from a no-op.
    if repository.node_restart_hold(&node.id)?.is_none() {
        return Ok(CliAction::PrintWithExitCode {
            exit_code: 0,
            text: format!(
                "automatic restart was not held for {}; nothing changed",
                node.name
            ),
        });
    }
    repository.release_node_restarts(&node.id)?;
    let mut message = format!("automatic restart resumed for {}", node.name);
    if let Some(warning) = super::journal_failure_note(
        &repository,
        NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind: EventKind::WatchdogPolicyUpdated,
            severity: EventSeverity::Info,
            message: message.clone(),
        },
    ) {
        message.push('\n');
        message.push_str(&warning);
    }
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
