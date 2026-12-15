use super::super::super::*;

#[test]
fn explicit_rpc_off_round_trips_only_for_clients_with_file_settings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (client, engine) in [
        ("neo-rs", "rocksdb"),
        ("neo-go", "leveldb"),
        ("neox-geth", "rocksdb"),
    ] {
        let path = dir.path().join(client);
        let file = path.to_str().unwrap();
        let run = |flag, port| {
            action_from_args([
                "neo-nexus",
                flag,
                client,
                "testnet",
                engine,
                port,
                "31333",
                file,
            ])
        };
        for flag in ["--generate-node-config", "--validate-node-config"] {
            let action = run(flag, "off")?;
            let CliAction::PrintWithExitCode { text, exit_code } = action else {
                anyhow::bail!("missing report")
            };
            assert_eq!(exit_code, 0, "{client} {text}");
        }
        let action = run("--validate-node-config", "31332")?;
        assert!(matches!(action,CliAction::PrintWithExitCode{exit_code,..} if exit_code!=0));
    }
    for client in ["neo-cli", "neox-rs"] {
        let failed = action_from_args([
            "neo-nexus",
            "--validate-node-config",
            client,
            "testnet",
            "rocksdb",
            "off",
            "31333",
            "missing.config",
        ])
        .unwrap_err();
        assert!(failed.to_string().contains("primary"));
    }
    Ok(())
}

#[test]
fn node_config_generation_cli_writes_ready_neo_rs_toml() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let config_path = temp_dir.path().join("generated-neo-rs.toml");
    let config_arg = config_path.display().to_string();

    let action = action_from_args([
        "neo-nexus",
        "--generate-node-config",
        "neo-rs",
        "testnet",
        "rocksdb",
        "20332",
        "20333",
        &config_arg,
    ])?;
    let CliAction::PrintWithExitCode { text, exit_code } = action else {
        anyhow::bail!("expected node config generation action");
    };

    assert_eq!(exit_code, 0);
    assert!(config_path.is_file());
    let generated = std::fs::read_to_string(&config_path)?;
    let parsed: toml::Value = toml::from_str(&generated)?;
    assert_eq!(parsed["network"]["network_type"].as_str(), Some("testnet"));
    assert_eq!(parsed["rpc"]["port"].as_integer(), Some(20332));
    assert_eq!(parsed["p2p"]["port"].as_integer(), Some(20333));
    assert!(text.contains("node-config-generation: ready"));
    assert!(text.contains("runtime: neo-rs"));
    assert!(text.contains("format: TOML"));
    assert!(text.contains("validation:"));
    assert!(text.contains("finding: none"));
    Ok(())
}

#[test]
fn node_config_generation_json_cli_reports_path_and_validation() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let config_path = temp_dir.path().join("generated-neo-rs.toml");
    let config_arg = config_path.display().to_string();

    let action = action_from_args([
        "neo-nexus",
        "--generate-node-config-json",
        "neo-rs",
        "testnet",
        "rocksdb",
        "20332",
        "20333",
        &config_arg,
    ])?;
    let CliAction::PrintWithExitCode { text, exit_code } = action else {
        anyhow::bail!("expected node config generation JSON action");
    };

    assert_eq!(exit_code, 0);
    assert!(config_path.is_file());
    let value: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["status"], "ready");
    assert_eq!(value["success"], true);
    assert_eq!(value["generation"]["node_type"], "neo-rs");
    assert_eq!(value["generation"]["format"], "toml");
    assert_eq!(value["generation"]["path"], config_arg);
    assert_eq!(value["generation"]["validation"]["status"], "ready");
    assert_eq!(
        value["generation"]["validation"]["report"]["node_type"],
        "neo-rs"
    );
    Ok(())
}

/// Rerunning the generator over a path that already holds a config must leave
/// a copy of what was there.
///
/// The path is one the operator named, and it may hold a config somebody
/// edited: a rerun with different ports used to overwrite those edits with no
/// copy left behind, while `--reconcile-node-config` has always saved one.
#[test]
fn regenerating_over_an_existing_config_saves_a_copy_of_it() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let config_path = temp_dir.path().join("generated-neo-rs.toml");
    let config_arg = config_path.display().to_string();
    let run = |rpc_port: &str| {
        action_from_args([
            "neo-nexus",
            "--generate-node-config",
            "neo-rs",
            "testnet",
            "rocksdb",
            rpc_port,
            "20333",
            &config_arg,
        ])
    };

    let CliAction::PrintWithExitCode { text, exit_code } = run("20332")? else {
        anyhow::bail!("expected node config generation action");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(
        text.contains("backup: none"),
        "a first run has nothing to lose: {text}"
    );

    // The operator edits the file by hand, then reruns with another port.
    let original = std::fs::read_to_string(&config_path)?;
    let edited = original.replace("20332", "29999");
    assert_ne!(edited, original, "the generated config must carry the port");
    std::fs::write(&config_path, &edited)?;

    let CliAction::PrintWithExitCode { text, exit_code } = run("20432")? else {
        anyhow::bail!("expected node config generation action");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(
        !text.contains("backup: none"),
        "the rerun replaced a file and must say where the copy went: {text}"
    );

    let backup = text
        .lines()
        .find_map(|line| line.strip_prefix("backup: "))
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("no backup line in {text}"))?;
    assert!(backup.is_file(), "{} is not a file", backup.display());
    assert_eq!(
        std::fs::read_to_string(&backup)?,
        edited,
        "the backup must hold what was there, not what was written over it"
    );
    assert!(std::fs::read_to_string(&config_path)?.contains("20432"));
    Ok(())
}

#[test]
fn a_config_output_path_that_cannot_be_inspected_is_named_before_writing() {
    let error = action_from_args([
        "neo-nexus",
        "--generate-node-config",
        "neo-rs",
        "testnet",
        "rocksdb",
        "20332",
        "20333",
        "bad\0config.toml",
    ])
    .err()
    .map(|error| format!("{error:#}"))
    .unwrap_or_default();
    assert!(
        error.contains("node config output") && error.contains("could not be inspected"),
        "{error}"
    );
}

/// A sidecar the bare render does not produce is deleted by the write, so it
/// needs a copy just as surely as the file being replaced.
#[test]
fn a_sidecar_the_write_deletes_is_backed_up_first() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let config_path = temp_dir.path().join("config.json");
    let config_arg = config_path.display().to_string();
    let run = || {
        action_from_args([
            "neo-nexus",
            "--generate-node-config",
            "neo-cli",
            "testnet",
            "leveldb",
            "20332",
            "20333",
            &config_arg,
        ])
    };

    let CliAction::PrintWithExitCode { text, exit_code } = run()? else {
        anyhow::bail!("expected node config generation action");
    };
    assert_eq!(exit_code, 0, "{text}");

    let sidecar_dir = temp_dir.path().join("Plugins").join("SignClient");
    std::fs::create_dir_all(&sidecar_dir)?;
    let sidecar = sidecar_dir.join("SignClient.json");
    std::fs::write(&sidecar, "{\"hand\":\"written\"}")?;

    let CliAction::PrintWithExitCode { text, exit_code } = run()? else {
        anyhow::bail!("expected node config generation action");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(!sidecar.exists(), "the stale sidecar is gone: {text}");

    let backup = std::fs::read_dir(&sidecar_dir)?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("SignClient.json.generate-bak."))
        })
        .ok_or_else(|| anyhow::anyhow!("no backup beside the deleted sidecar: {text}"))?;
    assert_eq!(std::fs::read_to_string(&backup)?, "{\"hand\":\"written\"}");
    Ok(())
}
