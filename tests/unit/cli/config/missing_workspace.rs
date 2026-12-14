use super::super::*;

#[test]
fn backup_export_cli_rejects_missing_workspace_database() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_arg = temp_dir.path().join("missing.db").display().to_string();
    let output_arg = temp_dir.path().join("backups").display().to_string();

    let error = action_from_args(["neo-nexus", "--export-backup", &db_arg, &output_arg])
        .expect_err("missing database should not be silently created");

    assert!(error.to_string().contains("does not exist"));
    Ok(())
}

#[test]
fn event_journal_export_cli_rejects_missing_workspace_database() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_arg = temp_dir.path().join("missing.db").display().to_string();
    let report_arg = temp_dir.path().join("events").display().to_string();

    let error = action_from_args(["neo-nexus", "--export-event-journal", &db_arg, &report_arg])
        .expect_err("missing event journal database should not be silently created");

    assert!(error.to_string().contains("does not exist"));
    Ok(())
}

#[test]
fn node_config_export_cli_rejects_missing_workspace_database() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_arg = temp_dir.path().join("missing.db").display().to_string();
    let output_arg = temp_dir.path().join("configs").display().to_string();

    let error = action_from_args(["neo-nexus", "--export-node-configs", &db_arg, &output_arg])
        .expect_err("missing config export database should not be silently created");

    assert!(error.to_string().contains("does not exist"));
    Ok(())
}

#[test]
fn support_bundle_cli_rejects_missing_workspace_database() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_arg = temp_dir.path().join("missing.db").display().to_string();
    let output_arg = temp_dir.path().join("support").display().to_string();

    let error = action_from_args(["neo-nexus", "--export-support-bundle", &db_arg, &output_arg])
        .expect_err("missing support bundle database should not be silently created");

    assert!(error.to_string().contains("does not exist"));
    Ok(())
}

#[test]
fn workspace_integrity_cli_rejects_missing_workspace_database() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_arg = temp_dir.path().join("missing.db").display().to_string();

    let error = action_from_args(["neo-nexus", "--workspace-integrity", &db_arg])
        .expect_err("missing integrity database should not be silently created");

    assert!(error.to_string().contains("does not exist"));
    Ok(())
}

#[test]
fn check_config_drift_cli_rejects_missing_workspace_database() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_arg = temp_dir.path().join("missing.db").display().to_string();
    let config_arg = temp_dir.path().join("config.toml").display().to_string();

    let error = action_from_args([
        "neo-nexus",
        "--check-config-drift",
        &db_arg,
        "node-01",
        &config_arg,
    ])
    .expect_err("missing drift database should not be silently created");

    assert!(error.to_string().contains("does not exist"));
    Ok(())
}

#[test]
fn reconcile_node_config_cli_rejects_missing_workspace_database() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_arg = temp_dir.path().join("missing.db").display().to_string();
    let config_arg = temp_dir.path().join("config.toml").display().to_string();

    let error = action_from_args([
        "neo-nexus",
        "--reconcile-node-config",
        &db_arg,
        "node-01",
        &config_arg,
    ])
    .expect_err("missing reconcile database should not be silently created");

    assert!(error.to_string().contains("does not exist"));
    Ok(())
}

#[test]
fn workspace_database_commands_reject_a_directory_instead_of_calling_it_missing() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_arg = temp_dir
        .path()
        .join("workspace-directory")
        .display()
        .to_string();
    std::fs::create_dir(&db_arg)?;
    let output_arg = temp_dir.path().join("output").display().to_string();
    let config_arg = temp_dir.path().join("config.toml").display().to_string();
    let cases: Vec<Vec<&str>> = vec![
        vec!["neo-nexus", "--export-backup", &db_arg, &output_arg],
        vec!["neo-nexus", "--export-event-journal", &db_arg, &output_arg],
        vec!["neo-nexus", "--export-node-configs", &db_arg, &output_arg],
        vec!["neo-nexus", "--export-support-bundle", &db_arg, &output_arg],
        vec![
            "neo-nexus",
            "--export-readiness-report",
            &db_arg,
            &output_arg,
        ],
        vec!["neo-nexus", "--workspace-readiness", &db_arg],
        vec!["neo-nexus", "--workspace-metrics", &db_arg],
        vec!["neo-nexus", "--list-api-tokens", &db_arg],
        vec!["neo-nexus", "--create-api-token", &db_arg, "ci"],
        vec!["neo-nexus", "--revoke-api-token", &db_arg, "token-id"],
        vec![
            "neo-nexus",
            "--import-wallet-profile",
            &db_arg,
            "wallet.json",
            "label",
            "network",
        ],
        vec![
            "neo-nexus",
            "--check-config-drift",
            &db_arg,
            "node-01",
            &config_arg,
        ],
        vec![
            "neo-nexus",
            "--reconcile-node-config",
            &db_arg,
            "node-01",
            &config_arg,
        ],
    ];
    for args in cases {
        let error = action_from_args(args.clone())
            .expect_err("a directory must not be accepted as the workspace database");
        let text = error.to_string();
        assert!(
            text.contains("is not a regular file"),
            "{args:?} reported: {text}"
        );
        assert!(
            !text.contains("does not exist"),
            "{args:?} called a directory missing: {text}"
        );
    }
    Ok(())
}
