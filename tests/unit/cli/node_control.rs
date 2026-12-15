use super::super::*;

use std::path::PathBuf;

use crate::{
    repository::Repository,
    signing::SignerKeyRef,
    types::{Network, NewNode, NodeStatus, NodeType, StorageEngine},
};

use crate::stub_runtime;

fn controllable_long_running_command() -> (PathBuf, Vec<String>) {
    (stub_runtime::stub_runtime_binary(), Vec::new())
}

/// `--node-start` runs the same core launch pipeline as the GUI. A node whose
/// binary cannot be resolved is a readiness block, so the CLI must report it as
/// blocked (exit 1) without spawning anything. This proves the extracted core is
/// actually reached from the CLI path.
#[test]
fn node_start_cli_reports_readiness_block_for_missing_binary() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    repository.create_node(NewNode {
        name: "neo-rs blocked".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: "/definitely/missing/neo-node".into(),
        args: Vec::new(),
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: Some(10334),
    })?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-start", &db_arg, "neo-rs blocked"])?;

    assert!(
        matches!(action, CliAction::PrintWithExitCode { text, exit_code: 1 }
            if text.contains("not started") && text.contains("readiness blocked"))
    );
    Ok(())
}

/// `--node-start` with an unknown node name surfaces a clear error rather than
/// panicking, so a script gets actionable feedback.
#[test]
fn node_start_cli_rejects_unknown_node_name() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let db_arg = db_path.display().to_string();
    Repository::open(&db_path)?;

    let result = action_from_args(["neo-nexus", "--node-start", &db_arg, "no-such-node"]);
    assert!(result.is_err(), "unknown node should error");
    assert!(
        result.unwrap_err().to_string().contains("no node named"),
        "error should name the missing node"
    );
    Ok(())
}

/// `--node-stop` on a workspace whose node is not running reports it was not
/// running rather than failing, so the command is idempotent for scripts.
#[test]
fn node_stop_cli_reports_not_running() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    repository.create_node(NewNode {
        name: "idle node".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: "/opt/neo-rs/neo-node".into(),
        args: Vec::new(),
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: None,
    })?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-stop", &db_arg, "idle node"])?;

    assert!(
        matches!(action, CliAction::PrintWithExitCode { text, exit_code: 0 }
            if text.contains("was not running"))
    );
    Ok(())
}

#[test]
fn node_stop_cli_does_not_signal_or_mark_stopped_on_pid_identity_mismatch() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let node = repository.create_node(NewNode {
        name: "reused pid".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: "/definitely/not/the-test-process/neo-node".into(),
        args: Vec::new(),
        runtime_version: "test".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 25332,
        p2p_port: 25333,
        ws_port: None,
    })?;
    let unrelated_pid = std::process::id();
    repository.update_node_status(&node.id, NodeStatus::Running, Some(unrelated_pid))?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-stop", &db_arg, "reused pid"])?;
    assert!(
        matches!(action, CliAction::PrintWithExitCode { ref text, exit_code: 1 }
            if text.contains("different process") && text.contains("status unchanged")),
        "identity mismatch must fail closed: {action:?}"
    );
    let stored = Repository::open(&db_path)?
        .list_nodes()?
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node remains registered");
    assert_eq!(stored.status, NodeStatus::Running);
    assert_eq!(stored.pid, Some(unrelated_pid));
    Ok(())
}

/// `--node-restart` on a node that is not running refuses to restart (mirrors
/// the GUI's guard), proving the CLI restart path is reached.
#[test]
fn node_restart_cli_refuses_when_not_running() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    repository.create_node(NewNode {
        name: "stopped node".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: "/opt/neo-rs/neo-node".into(),
        args: Vec::new(),
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 30332,
        p2p_port: 30333,
        ws_port: None,
    })?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--node-restart", &db_arg, "stopped node"])?;

    assert!(
        matches!(action, CliAction::PrintWithExitCode { text, exit_code: 1 }
            if text.contains("must be running before restart"))
    );
    Ok(())
}

#[test]
fn node_restart_cli_quiesces_the_recorded_process_before_spawning() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let (binary, args) = controllable_long_running_command();
    let mut original = std::process::Command::new(&binary).args(&args).spawn()?;
    let original_pid = original.id();
    let node = repository.create_node(NewNode {
        name: "restart witness".to_string(),
        node_type: NodeType::NeoCli,
        network: Network::Testnet,
        binary_path: binary,
        args,
        runtime_version: "test".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 26042,
        p2p_port: 26043,
        ws_port: None,
    })?;
    repository.update_node_status(&node.id, NodeStatus::Running, Some(original_pid))?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let restart = action_from_args(["neo-nexus", "--node-restart", &db_arg, "restart witness"]);
    let stored = Repository::open(&db_path)?
        .list_nodes()?
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("restart witness remains registered");
    let original_is_alive = crate::supervisor::process_is_live(original_pid);

    // Always clean up both possible generations before asserting, so a failed
    // regression cannot leave a two-minute witness behind on the test host.
    if stored.pid.is_some() {
        let _ = action_from_args(["neo-nexus", "--node-stop", &db_arg, "restart witness"]);
    }
    let _ = original.kill();
    let _ = original.wait();

    let restart = restart?;
    assert!(
        matches!(restart, CliAction::PrintWithExitCode { exit_code: 0, .. }),
        "restart should launch one replacement: {restart:?}"
    );
    assert!(
        !original_is_alive,
        "the original pid {original_pid} survived CLI restart"
    );
    assert_eq!(stored.status, NodeStatus::Running);
    assert_ne!(stored.pid, Some(original_pid));
    Ok(())
}

#[path = "node_control/chain_health.rs"]
mod chain_health;

#[path = "node_control/report.rs"]
mod report;

#[test]
fn managed_config_drift_and_reconcile_default_path_work_with_4_args() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let node = repository.create_node(NewNode {
        name: "drift-node".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: "neo-node".into(),
        args: Vec::new(),
        runtime_version: "0.1.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 30432,
        p2p_port: 30433,
        ws_port: None,
    })?;
    drop(repository);

    let work_dir = crate::core::node::node_workspace_path(temp_dir.path().join("nodes"), &node.id)?;
    let managed = crate::core::workspace::ConfigExporter::managed_target_path(&work_dir, &node);
    std::fs::create_dir_all(managed.parent().unwrap())?;
    std::fs::write(
        &managed,
        "# tampered config\n[Storage]\nEngine = 'Memory'\n",
    )?;

    let db_arg = db_path.display().to_string();
    let drift = action_from_args(["neo-nexus", "--check-config-drift", &db_arg, "drift-node"])?;
    assert!(matches!(
        drift,
        CliAction::PrintWithExitCode { exit_code: 1, ref text } if text.contains("config-drift: drifted")
    ));

    let reconciled = action_from_args([
        "neo-nexus",
        "--reconcile-node-config",
        &db_arg,
        "drift-node",
    ])?;
    assert!(matches!(
        reconciled,
        CliAction::PrintWithExitCode { exit_code: 0, ref text } if text.contains("config-reconciliation: applied")
    ));

    let after = action_from_args(["neo-nexus", "--check-config-drift", &db_arg, "drift-node"])?;
    assert!(matches!(
        after,
        CliAction::PrintWithExitCode { exit_code: 0, ref text } if text.contains("config-drift: in-sync")
    ));
    Ok(())
}

#[test]
fn node_logs_hold_restarts_and_plan_ports_cli_work() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let node = repository.create_node(NewNode {
        name: "ops-node".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: "neo-node".into(),
        args: Vec::new(),
        runtime_version: "0.1.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 30532,
        p2p_port: 30533,
        ws_port: None,
    })?;
    let log_path = crate::supervisor::log_path_for(temp_dir.path().join("logs"), &node);
    std::fs::create_dir_all(log_path.parent().unwrap())?;
    std::fs::write(
        &log_path,
        "2026-01-01 INFO boot --password super-secret-pass\n2026-01-01 ERROR socket timeout\n",
    )?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let logs_out = action_from_args(["neo-nexus", "--node-logs", &db_arg, "ops-node", "10"])?;
    assert!(matches!(
        logs_out,
        CliAction::PrintWithExitCode { exit_code: 0, ref text }
            if text.contains("socket timeout") && !text.contains("super-secret-pass")
    ));
    for lines in ["0", "2001", "99999"] {
        let error = action_from_args(["neo-nexus", "--node-logs", &db_arg, "ops-node", lines])
            .expect_err("an out-of-range line count must be refused");
        assert!(
            error.to_string().contains("between 1 and 2000"),
            "lines={lines} was not refused with the bound: {error}"
        );
    }

    let hold = action_from_args([
        "neo-nexus",
        "--node-hold-restarts",
        &db_arg,
        "ops-node",
        "maintenance",
    ])?;
    assert!(matches!(
        hold,
        CliAction::PrintWithExitCode { exit_code: 0, ref text } if text.contains("automatic restart held")
    ));
    assert!(Repository::open(&db_path)?
        .node_restart_hold(&node.id)?
        .is_some());

    let release = action_from_args(["neo-nexus", "--node-release-restarts", &db_arg, "ops-node"])?;
    assert!(matches!(
        release,
        CliAction::PrintWithExitCode { exit_code: 0, ref text } if text.contains("automatic restart resumed")
    ));
    assert!(Repository::open(&db_path)?
        .node_restart_hold(&node.id)?
        .is_none());

    // Releasing a node that was never held says so instead of claiming a
    // resume, and journals nothing: the audit trail could not otherwise tell a
    // release from a no-op.
    let journalled = || {
        Repository::open(&db_path)
            .expect("workspace")
            .list_recent_events(50)
            .expect("events")
            .iter()
            .filter(|event| event.kind == crate::core::operations::EventKind::WatchdogPolicyUpdated)
            .count()
    };
    let before = journalled();
    let nothing = action_from_args(["neo-nexus", "--node-release-restarts", &db_arg, "ops-node"])?;
    assert!(matches!(
        nothing,
        CliAction::PrintWithExitCode { exit_code: 0, ref text }
            if text.contains("was not held") && text.contains("nothing changed")
    ));
    assert_eq!(journalled(), before, "a no-op release journals nothing");

    // Holding twice keeps the original time and reason: those are what an
    // incident review reads, and a re-run must not overwrite them with the
    // default.
    let held = action_from_args([
        "neo-nexus",
        "--node-hold-restarts",
        &db_arg,
        "ops-node",
        "maintenance",
    ])?;
    assert!(matches!(
        held,
        CliAction::PrintWithExitCode { exit_code: 0, ref text } if text.contains("automatic restart held")
    ));
    let after_hold = journalled();
    let again = action_from_args([
        "neo-nexus",
        "--node-hold-restarts",
        &db_arg,
        "ops-node",
        "something else",
    ])?;
    assert!(matches!(
        again,
        CliAction::PrintWithExitCode { exit_code: 0, ref text }
            if text.contains("already held") && text.contains("maintenance")
    ));
    assert_eq!(journalled(), after_hold, "a no-op hold journals nothing");
    let (_, reason) = Repository::open(&db_path)?
        .node_restart_hold(&node.id)?
        .expect("still held");
    assert_eq!(reason, "maintenance");

    let ports = action_from_args(["neo-nexus", "--plan-ports-json", &db_arg, "30532"])?;
    let CliAction::PrintWithExitCode { exit_code, text } = ports else {
        anyhow::bail!("unexpected CLI action variant");
    };
    assert_eq!(exit_code, 0);
    let parsed: serde_json::Value = serde_json::from_str(&text)?;
    assert_ne!(parsed["rpc_port"].as_u64(), Some(30532));
    assert_ne!(parsed["p2p_port"].as_u64(), Some(30533));
    Ok(())
}

/// A one-shot node action whose audit write fails keeps its outcome and names
/// the missing journal entry instead of reporting a plain success.
#[test]
fn node_control_cli_reports_a_missing_journal_entry() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let node = repository.create_node(NewNode {
        name: "journal-ops".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: "neo-node".into(),
        args: Vec::new(),
        runtime_version: "0.1.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 30632,
        p2p_port: 30633,
        ws_port: None,
    })?;
    drop(repository);
    rusqlite::Connection::open(&db_path)?.execute(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        [],
    )?;
    let db_arg = db_path.display().to_string();

    let hold = action_from_args([
        "neo-nexus",
        "--node-hold-restarts",
        &db_arg,
        "journal-ops",
        "maintenance",
    ])?;
    let CliAction::PrintWithExitCode { exit_code, text } = hold else {
        anyhow::bail!("expected a text hold answer");
    };
    assert_eq!(exit_code, 0);
    assert!(text.contains("automatic restart held"), "{text}");
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    assert!(text.contains("journal unavailable test"), "{text}");
    assert!(Repository::open(&db_path)?
        .node_restart_hold(&node.id)?
        .is_some());

    let release = action_from_args([
        "neo-nexus",
        "--node-release-restarts",
        &db_arg,
        "journal-ops",
    ])?;
    let CliAction::PrintWithExitCode { exit_code, text } = release else {
        anyhow::bail!("expected a text release answer");
    };
    assert_eq!(exit_code, 0);
    assert!(text.contains("automatic restart resumed"), "{text}");
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    assert!(Repository::open(&db_path)?
        .node_restart_hold(&node.id)?
        .is_none());
    Ok(())
}

/// Starting and stopping a node from the CLI still reports the missing journal
/// entry beside the outcome, and the node is still reachable and stoppable.
#[test]
fn node_start_and_stop_cli_report_a_missing_journal_entry() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let (binary, args) = controllable_long_running_command();
    let node = repository.create_node(NewNode {
        name: "journal witness".to_string(),
        node_type: NodeType::NeoCli,
        network: Network::Testnet,
        binary_path: binary,
        args,
        runtime_version: "test".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 26152,
        p2p_port: 26153,
        ws_port: None,
    })?;
    drop(repository);
    rusqlite::Connection::open(&db_path)?.execute(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        [],
    )?;
    let db_arg = db_path.display().to_string();
    let start = action_from_args(["neo-nexus", "--node-start", &db_arg, "journal witness"]);
    let stop = action_from_args(["neo-nexus", "--node-stop", &db_arg, "journal witness"]);
    let start = start?;
    let stop = stop?;
    let CliAction::PrintWithExitCode { exit_code, text } = start else {
        anyhow::bail!("expected a text start answer");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(text.contains("started with PID"), "{text}");
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    let CliAction::PrintWithExitCode { exit_code, text } = stop else {
        anyhow::bail!("expected a text stop answer");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(text.contains("stopped ("), "{text}");
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    let stopped = Repository::open(&db_path)?
        .list_nodes()?
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node remains registered");
    assert_eq!(stopped.status, NodeStatus::Stopped);
    Ok(())
}

/// A transaction intent path of the wrong kind is not called missing.
///
/// The command asked is_file(), which is false both for an absent file and
/// for a directory at the path, so an operator who pointed it at a folder was
/// told to pass an existing file instead of being told the path is a folder.
#[test]
fn node_tx_preview_rejects_an_intent_path_that_is_a_directory_as_the_wrong_kind() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let node = repository.create_node(NewNode {
        name: "tx-preview-node".to_string(),
        node_type: NodeType::NeoGo,
        network: Network::Testnet,
        binary_path: "neo-go".into(),
        args: Vec::new(),
        runtime_version: "v0.109.0".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 30632,
        p2p_port: 30633,
        ws_port: None,
    })?;
    repository.set_node_signer_key(&node.id, Some(&SignerKeyRef::new("bound", "account")?))?;
    drop(repository);
    let intent_path = temp_dir.path().join("intent.json");
    std::fs::create_dir(&intent_path)?;
    let db_arg = db_path.display().to_string();
    let intent_arg = intent_path.display().to_string();

    let error = action_from_args([
        "neo-nexus",
        "--node-tx-preview-json",
        &db_arg,
        "tx-preview-node",
        &intent_arg,
    ])
    .expect_err("a directory is not a transaction intent file");
    let message = error.to_string();
    assert!(message.contains("is not a regular file"), "{message}");
    assert!(
        message.contains("pass an existing transaction intent JSON file"),
        "{message}"
    );
    assert!(!message.contains("does not exist"), "{message}");
    Ok(())
}
