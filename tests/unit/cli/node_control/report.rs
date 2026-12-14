//! The read-only node actions: the fleet table and the single-node report.
//!
//! Split from the lifecycle actions for the same reason the source is —
//! these only read.

use super::super::*;

/// `--node-list` prints a compact table of all nodes, with a header row, so a
/// script can parse fleet status headlessly. An empty workspace prints a clear
/// "no nodes" message.
#[test]
fn node_list_cli_prints_fleet_table() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    repository.create_node(NewNode {
        name: "alpha".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Mainnet,
        binary_path: "/opt/neo-node".into(),
        args: Vec::new(),
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 26142,
        p2p_port: 26143,
        ws_port: None,
    })?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-list", &db_arg])?;

    match action {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0, "node-list should succeed");
            assert!(text.contains("NAME"), "table should have a header");
            assert!(text.contains("alpha"), "table should list the node");
            assert!(
                text.contains("mainnet"),
                "table should show the node's network"
            );
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }
    Ok(())
}

/// `--node-list` on an empty workspace reports no nodes rather than printing an
/// empty table.
#[test]
fn node_list_cli_reports_empty_workspace() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    Repository::open(&db_path)?;
    drop(Repository::open(&db_path)?);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-list", &db_arg])?;

    assert!(
        matches!(action, CliAction::PrintWithExitCode { text, exit_code: 0 }
            if text.contains("No nodes"))
    );
    Ok(())
}

/// `--node-status` prints a detailed single-node report: identity, status,
/// ports, version, and the RPC-health section (which reads through the core
/// operation, not the repository). An unknown node errors cleanly.
#[test]
fn node_status_cli_prints_detailed_report() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    repository.create_node(NewNode {
        name: "alpha".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Mainnet,
        binary_path: "/opt/neo-node".into(),
        args: Vec::new(),
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 26732,
        p2p_port: 26733,
        ws_port: Some(26734),
    })?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-status", &db_arg, "alpha"])?;

    match action {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0, "node-status should succeed");
            assert!(
                text.contains("Name:    alpha"),
                "report should name the node"
            );
            assert!(
                text.contains("RPC:     26732"),
                "report should show the RPC port"
            );
            assert!(
                text.contains("WS:      26734"),
                "report should show the WS port"
            );
            assert!(
                text.contains("RPC health:"),
                "report should include the RPC health section"
            );
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }
    Ok(())
}

#[test]
fn node_list_json_cli_prints_json_array() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    repository.create_node(NewNode {
        name: "json-alpha".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Mainnet,
        binary_path: "/opt/neo-node".into(),
        args: Vec::new(),
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 26142,
        p2p_port: 26143,
        ws_port: None,
    })?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-list-json", &db_arg])?;

    match action {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            let val: serde_json::Value = serde_json::from_str(&text)?;
            let arr = val.as_array().expect("array");
            assert_eq!(arr.len(), 1);
            assert_eq!(arr[0]["name"], "json-alpha");
            assert_eq!(arr[0]["rpc_port"], 26142);
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }
    Ok(())
}

#[test]
fn node_status_json_cli_prints_json_object() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    repository.create_node(NewNode {
        name: "json-beta".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Mainnet,
        binary_path: "/opt/neo-node".into(),
        args: Vec::new(),
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 26732,
        p2p_port: 26733,
        ws_port: Some(26734),
    })?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-status-json", &db_arg, "json-beta"])?;

    match action {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            let val: serde_json::Value = serde_json::from_str(&text)?;
            assert_eq!(val["name"], "json-beta");
            assert_eq!(val["rpc_port"], 26732);
            assert_eq!(val["ws_port"], 26734);
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }
    Ok(())
}
/// A stored RPC verdict is published with the moment it was taken, in both
/// variants. The row is read, never re-probed, so an undated "healthy" would
/// read exactly like a fresh one.
#[test]
fn node_status_publishes_the_age_of_the_stored_rpc_probe() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let node = repository.create_node(NewNode {
        name: "stale-probe".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Mainnet,
        binary_path: "/opt/neo-node".into(),
        args: Vec::new(),
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 26742,
        p2p_port: 26743,
        ws_port: None,
    })?;
    repository.record_rpc_health_at(
        &node,
        &crate::rpc_health::RpcHealthReport {
            endpoint: "http://127.0.0.1:26742".to_string(),
            status: crate::rpc_health::RpcHealthStatus::Healthy,
            version: Some("neo-rs-test".to_string()),
            block_count: Some(42),
            methods: Vec::new(),
        },
        1_700_000_000,
    )?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-status", &db_arg, "stale-probe"])?;
    match action {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            assert!(
                text.contains("stored probe from 1700000000"),
                "the text report must date the verdict it publishes: {text}"
            );
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }

    let json = action_from_args(["neo-nexus", "--node-status-json", &db_arg, "stale-probe"])?;
    match json {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            let val: serde_json::Value = serde_json::from_str(&text)?;
            assert_ne!(val["rpc_health"]["status"], "unchecked");
            assert_eq!(val["rpc_health"]["checked_at_unix"], 1_700_000_000);
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }
    Ok(())
}
