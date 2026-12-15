use super::super::*;

/// A new workspace with no nodes was reported as a perfect ready score.
#[test]
fn workspace_readiness_cli_does_not_call_an_empty_workspace_ready() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("empty.db");
    drop(Repository::open(&db_path)?);
    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--workspace-readiness", &db_arg])?;
    let CliAction::PrintWithExitCode { text, .. } = action else {
        anyhow::bail!("expected workspace readiness text");
    };
    assert!(text.contains("workspace-readiness: unrated"), "{text}");
    assert!(text.contains("score: not evaluated"), "{text}");
    assert!(text.contains("no nodes are registered"), "{text}");
    assert!(!text.contains("finding: none"), "{text}");
    let action = action_from_args(["neo-nexus", "--workspace-readiness-json", &db_arg])?;
    let CliAction::PrintWithExitCode { text, .. } = action else {
        anyhow::bail!("expected workspace readiness JSON");
    };
    let value: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(value["status"], "unrated");
    assert_eq!(value["node_count"], 0);
    Ok(())
}

#[test]
fn workspace_readiness_cli_reports_blocking_findings() -> Result<()> {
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
    let action = action_from_args(["neo-nexus", "--workspace-readiness", &db_arg])?;

    assert!(
        matches!(action, CliAction::PrintWithExitCode { text, exit_code: 1 } if text.contains("workspace-readiness: blocked") && text.contains("neo-rs blocked") && text.contains("Binary path") && text.contains("resolve: Open Runtimes") && text.contains("next: Install, verify, or apply node runtime binaries."))
    );
    Ok(())
}

#[test]
fn workspace_readiness_json_cli_reports_machine_readable_findings() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let created = repository.create_node(NewNode {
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
    let action = action_from_args(["neo-nexus", "--workspace-readiness-json", &db_arg])?;

    let (text, exit_code) = match action {
        CliAction::PrintWithExitCode { text, exit_code } => (text, exit_code),
        other => {
            anyhow::bail!("expected JSON readiness action, got {other:?}");
        }
    };
    assert_eq!(exit_code, 1);

    let value: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["status"], "blocked");
    assert_eq!(value["node_count"], 1);
    assert_eq!(value["critical_count"], 1);
    assert_eq!(value["findings"][0]["node_id"], created.id);
    assert_eq!(value["findings"][0]["node_name"], "neo-rs blocked");
    assert_eq!(value["findings"][0]["title"], "Binary path");
    assert_eq!(value["findings"][0]["severity"], "critical");
    assert_eq!(value["findings"][0]["resolution_key"], "runtime-manager");
    assert_eq!(value["findings"][0]["resolution"], "Runtimes");
    assert_eq!(value["findings"][0]["resolution_action"], "Open Runtimes");
    assert_eq!(
        value["findings"][0]["resolution_hint"],
        "Install, verify, or apply node runtime binaries."
    );
    Ok(())
}

#[test]
fn workspace_readiness_json_cli_reports_managed_config_bypass_warning() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let binary_path = temp_dir.path().join("bin").join("neo-node");
    write_fake_executable(&binary_path)?;
    let repository = Repository::open(&db_path)?;
    let created = repository.create_node(NewNode {
        name: "neo-rs custom config".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path,
        args: vec!["--config".to_string(), "custom.toml".to_string()],
        runtime_version: "v0.8.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: Some(10334),
    })?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--workspace-readiness-json", &db_arg])?;
    let CliAction::PrintWithExitCode { text, exit_code } = action else {
        anyhow::bail!("expected JSON readiness action");
    };

    assert_eq!(exit_code, 0);
    let value: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(value["status"], "review");
    assert_eq!(value["critical_count"], 0);
    assert_eq!(value["warning_count"], 1);
    assert_eq!(value["findings"][0]["node_id"], created.id);
    assert_eq!(value["findings"][0]["title"], "Managed config");
    assert_eq!(value["findings"][0]["severity"], "warning");
    assert_eq!(value["findings"][0]["resolution_key"], "node-studio");
    assert_eq!(value["findings"][0]["resolution"], "Node Studio");
    assert_eq!(
        value["findings"][0]["resolution_action"],
        "Open Node Studio"
    );
    assert_eq!(
        value["findings"][0]["resolution_hint"],
        "Edit node definition, runtime args, ports, and storage settings."
    );
    assert!(value["findings"][0]["detail"]
        .as_str()
        .is_some_and(|detail| detail.contains("will not inject")));
    Ok(())
}

/// The CLI answered readiness without the recorded duties, so a neo-cli node
/// holding a signing duty whose plugins load beside a shared binary read as
/// ready here while the console called the very same node blocked.
#[test]
fn workspace_readiness_reports_a_signing_node_whose_runtime_root_is_shared() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let binary_path = temp_dir.path().join("shared-runtime").join("neo-cli");
    write_fake_executable(&binary_path)?;
    let repository = Repository::open(&db_path)?;
    let created = repository.create_node(NewNode {
        name: "neo-cli signer".to_string(),
        node_type: NodeType::NeoCli,
        network: Network::Testnet,
        binary_path,
        args: Vec::new(),
        runtime_version: "v3.8.0".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 10342,
        p2p_port: 10343,
        ws_port: Some(10344),
    })?;
    repository.set_node_role(&created.id, Some(crate::roles::NodeRole::Consensus))?;
    drop(repository);

    let db_arg = db_path.display().to_string();
    let action = action_from_args(["neo-nexus", "--workspace-readiness-json", &db_arg])?;
    let CliAction::PrintWithExitCode { text, exit_code } = action else {
        anyhow::bail!("expected JSON readiness action");
    };

    assert_eq!(exit_code, 1);
    let value: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(value["status"], "blocked");
    let titles = value["findings"]
        .as_array()
        .map(|findings| {
            findings
                .iter()
                .filter_map(|finding| finding["title"].as_str())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert!(
        titles.contains(&"Signing runtime root"),
        "the readiness report omits the signing runtime root finding: {text}"
    );
    Ok(())
}
