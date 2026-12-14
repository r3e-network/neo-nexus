use std::{fs, path::Path, path::PathBuf};

use anyhow::Result;

use super::*;
use crate::types::{Network, NodeConfig, NodeStatus, NodeType};

fn node(path: PathBuf, node_type: NodeType, args: Vec<String>) -> NodeConfig {
    NodeConfig {
        id: "node".to_string(),
        name: "node".to_string(),
        node_type,
        network: Network::Testnet,
        binary_path: path,
        args,
        runtime_version: "v1".to_string(),
        storage_engine: node_type.default_storage_engine(),
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: Some(10334),
        status: NodeStatus::Stopped,
        pid: None,
    }
}

fn write_binary(path: &Path) -> Result<()> {
    fs::write(path, b"#!/usr/bin/env sh\nexit 0\n")?;
    make_executable(path)?;
    Ok(())
}

/// Marks a fixture binary executable.
///
/// Two arms rather than one with a `#[cfg]` block inside, matching
/// `runtime::io::permissions`: off unix the path is never read, and a parameter
/// that exists only to be ignored has to say so in its name or the build fails
/// on `-D warnings` where nobody runs it locally.
#[cfg(unix)]
fn make_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions)?;
    Ok(())
}

/// Executability is not a permission bit off unix, so there is nothing to set.
#[cfg(not(unix))]
fn make_executable(_path: &Path) -> Result<()> {
    Ok(())
}

#[test]
fn preflight_accepts_matching_neo_go_executable() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let binary = temp_dir.path().join(if cfg!(windows) {
        "neo-go.exe"
    } else {
        "neo-go"
    });
    write_binary(&binary)?;

    let report = inspect_node_binary(&node(binary, NodeType::NeoGo, Vec::new()));

    assert!(!report.has_blockers());
    assert_eq!(report.status_label(), "ready");
    assert!(report.checks.iter().any(|check| {
        check.title == "Runtime identity" && check.severity == PreflightSeverity::Pass
    }));
    Ok(())
}

#[test]
fn preflight_blocks_missing_binary() {
    let report = inspect_node_binary(&node(
        PathBuf::from("/definitely/missing/neo-go"),
        NodeType::NeoGo,
        Vec::new(),
    ));

    assert!(report.has_blockers());
    assert_eq!(report.status_label(), "blocked");
}

#[test]
fn preflight_accepts_dotnet_neo_cli_wrapper() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let dotnet = temp_dir.path().join(if cfg!(windows) {
        "dotnet.exe"
    } else {
        "dotnet"
    });
    write_binary(&dotnet)?;
    let report = inspect_node_binary(&node(
        dotnet,
        NodeType::NeoCli,
        vec!["Neo.CLI.dll".to_string()],
    ));

    assert!(!report.has_blockers());
    assert!(report.checks.iter().any(|check| {
        check.title == "Runtime identity" && check.severity == PreflightSeverity::Pass
    }));
    Ok(())
}

#[test]
fn preflight_warns_for_unexpected_runtime_name() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let binary = temp_dir.path().join(if cfg!(windows) {
        "custom-node.exe"
    } else {
        "custom-node"
    });
    write_binary(&binary)?;

    let report = inspect_node_binary(&node(binary, NodeType::NeoRs, Vec::new()));

    assert!(!report.has_blockers());
    assert_eq!(report.status_label(), "review");
    assert!(report.checks.iter().any(|check| {
        check.title == "Runtime identity" && check.severity == PreflightSeverity::Warning
    }));
    Ok(())
}

/// A binary path the host refuses to inspect is not a binary that is missing.
#[test]
fn preflight_does_not_call_an_uninspectable_binary_path_missing() {
    let report = inspect_node_binary(&node(
        PathBuf::from("neo-go\0"),
        NodeType::NeoGo,
        Vec::new(),
    ));

    let binary_check = report
        .checks
        .iter()
        .find(|check| check.title == "Binary path")
        .expect("the binary path check ran");
    assert_eq!(binary_check.severity, PreflightSeverity::Critical);
    assert!(
        binary_check.detail.contains("could not be inspected"),
        "{}",
        binary_check.detail
    );
    assert!(
        !binary_check.detail.contains("was not found"),
        "an inspection failure must not be reported as missing: {}",
        binary_check.detail
    );
}
