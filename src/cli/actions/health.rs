use super::*;

pub(in crate::cli::actions) fn runtime_smoke_action(args: &[String]) -> Result<CliAction> {
    let report = runtime_smoke_report(args)?;
    Ok(CliAction::PrintWithExitCode {
        text: report.to_cli_text(),
        exit_code: if report.status.is_success() { 0 } else { 1 },
    })
}

pub(in crate::cli::actions) fn runtime_smoke_json_action(args: &[String]) -> Result<CliAction> {
    let report = runtime_smoke_report(args)?;
    Ok(CliAction::PrintWithExitCode {
        text: runtime_smoke_json_text(&report)?,
        exit_code: if report.status.is_success() { 0 } else { 1 },
    })
}

fn runtime_smoke_report(args: &[String]) -> Result<RuntimeSmokeReport> {
    if args.len() < 4 {
        let option = args.get(1).map_or("--runtime-smoke", String::as_str);
        anyhow::bail!(
            "usage: neo-nexus {option} <neo-cli|neo-go|neo-rs|neox-geth|neox-rs> <binary> [runtime-args...]"
        );
    }
    let node_type = NodeType::from_str(&args[2])?;
    let binary_path = PathBuf::from(&args[3]);
    let runtime_args = args[4..].to_vec();
    Ok(smoke_runtime_command(
        node_type,
        &binary_path,
        &runtime_args,
        Duration::from_secs(3),
    ))
}

pub(in crate::cli::actions) fn rpc_health_action(args: &[String]) -> Result<CliAction> {
    let report = rpc_health_report(args)?;
    let success = report.status == RpcHealthStatus::Healthy;
    Ok(CliAction::PrintWithExitCode {
        text: report.to_cli_text(),
        exit_code: if success { 0 } else { 1 },
    })
}

pub(in crate::cli::actions) fn rpc_health_json_action(args: &[String]) -> Result<CliAction> {
    let report = rpc_health_report(args)?;
    let success = report.status == RpcHealthStatus::Healthy;
    Ok(CliAction::PrintWithExitCode {
        text: rpc_health_json_text(&report)?,
        exit_code: if success { 0 } else { 1 },
    })
}

fn rpc_health_report(args: &[String]) -> Result<RpcHealthReport> {
    let option = args.get(1).map_or("--rpc-health", String::as_str);
    require_arg_count(args, 3, option)?;
    let mut report = probe_rpc_endpoint(&args[2], Duration::from_secs(3));
    // Only a bare HTTP origin may be echoed. User info and any path,
    // query or fragment belong to the request, not the printed report.
    let bare = report
        .endpoint
        .split_once("://")
        .is_some_and(|(scheme, host)| {
            let host = host.strip_suffix('/').unwrap_or(host);
            matches!(scheme, "http" | "https")
                && !host.is_empty()
                && host.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':' | b'[' | b']')
                })
        });
    if !bare {
        report.endpoint = crate::redaction::REDACTED_VALUE.to_owned();
    }
    Ok(report)
}
