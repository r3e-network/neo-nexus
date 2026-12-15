use super::super::*;

fn has_event(db_path: &std::path::Path, kind: EventKind) -> Result<bool> {
    Ok(Repository::open(db_path)?
        .list_recent_events(50)?
        .iter()
        .any(|event| event.kind == kind))
}

/// The workspace report commands the Web operations page already journals
/// record their own audit entry on success and name a failed write.
#[test]
fn workspace_report_commands_journal_and_name_a_failed_write() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    drop(Repository::open(&db_path)?);
    let db_arg = db_path.display().to_string();

    let integrity = action_from_args(["neo-nexus", "--workspace-integrity", &db_arg])?;
    let CliAction::PrintWithExitCode { text, .. } = integrity else {
        anyhow::bail!("expected an integrity report");
    };
    assert!(text.contains("workspace-integrity:"), "{text}");
    assert!(has_event(&db_path, EventKind::WorkspaceIntegrityChecked)?);

    let bundle_dir = temp_dir.path().join("support");
    let bundle_dir_arg = bundle_dir.display().to_string();
    let bundle = action_from_args([
        "neo-nexus",
        "--export-support-bundle",
        &db_arg,
        &bundle_dir_arg,
    ])?;
    let CliAction::Print(text) = bundle else {
        anyhow::bail!("expected a support bundle report");
    };
    assert!(text.contains("support-bundle:"), "{text}");
    assert!(has_event(&db_path, EventKind::SupportBundleExported)?);

    let readiness_dir = temp_dir.path().join("readiness");
    let readiness_dir_arg = readiness_dir.display().to_string();
    let readiness = action_from_args([
        "neo-nexus",
        "--export-readiness-report",
        &db_arg,
        &readiness_dir_arg,
    ])?;
    assert!(
        matches!(readiness, CliAction::PrintWithExitCode { ref text, .. } if text.contains("workspace-readiness-report:")),
        "expected a readiness report: {readiness:?}"
    );
    assert!(has_event(
        &db_path,
        EventKind::WorkspaceReadinessReportExported
    )?);

    rusqlite::Connection::open(&db_path)?.execute(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        [],
    )?;
    let integrity = action_from_args(["neo-nexus", "--workspace-integrity", &db_arg])?;
    let CliAction::PrintWithExitCode { text, .. } = integrity else {
        anyhow::bail!("expected an integrity report");
    };
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    assert!(text.contains("workspace-integrity:"), "{text}");

    let bundle_dir = temp_dir.path().join("support-2");
    let bundle_dir_arg = bundle_dir.display().to_string();
    let bundle = action_from_args([
        "neo-nexus",
        "--export-support-bundle",
        &db_arg,
        &bundle_dir_arg,
    ])?;
    let CliAction::Print(text) = bundle else {
        anyhow::bail!("expected a support bundle report");
    };
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    assert!(text.contains("support-bundle:"), "{text}");
    assert!(std::fs::read_dir(&bundle_dir)?.count() > 0);

    let readiness_dir = temp_dir.path().join("readiness-2");
    let readiness_dir_arg = readiness_dir.display().to_string();
    let readiness = action_from_args([
        "neo-nexus",
        "--export-readiness-report",
        &db_arg,
        &readiness_dir_arg,
    ])?;
    let CliAction::PrintWithExitCode { text, .. } = readiness else {
        anyhow::bail!("expected a readiness report");
    };
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    assert!(text.contains("workspace-readiness-report:"), "{text}");
    assert!(std::fs::read_dir(&readiness_dir)?.count() > 0);
    Ok(())
}

/// The config export and reconcile commands record their audit entries and
/// name a failed journal write while still writing or fixing the file.
#[test]
fn config_export_and_reconcile_journal_and_name_a_failed_write() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let db_arg = db_path.display().to_string();
    let repository = Repository::open(&db_path)?;
    let node = repository.create_node(crate::types::NewNode {
        name: "audit-config".to_string(),
        node_type: crate::types::NodeType::NeoRs,
        network: crate::types::Network::Testnet,
        binary_path: "neo-node".into(),
        args: Vec::new(),
        runtime_version: "0.1.0".to_string(),
        storage_engine: crate::types::StorageEngine::RocksDb,
        rpc_port: 34102,
        p2p_port: 34103,
        ws_port: None,
    })?;
    let work_dir = crate::core::node::node_workspace_path(temp_dir.path().join("nodes"), &node.id)?;
    let managed = crate::core::workspace::ConfigExporter::managed_target_path(&work_dir, &node);
    std::fs::create_dir_all(managed.parent().expect("parent"))?;
    std::fs::write(&managed, "# tampered config\n")?;
    drop(repository);

    let export_dir = temp_dir.path().join("configs");
    let export_dir_arg = export_dir.display().to_string();
    let action = action_from_args([
        "neo-nexus",
        "--export-node-configs",
        &db_arg,
        &export_dir_arg,
    ])?;
    assert!(matches!(action, CliAction::Print(_)));
    assert!(has_event(&db_path, EventKind::ConfigExported)?);

    let action = action_from_args([
        "neo-nexus",
        "--reconcile-node-config",
        &db_arg,
        "audit-config",
    ])?;
    let CliAction::PrintWithExitCode { text, exit_code } = action else {
        anyhow::bail!("expected a reconciliation report");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(has_event(&db_path, EventKind::ConfigApplied)?);

    std::fs::write(&managed, "# tampered again\n")?;
    rusqlite::Connection::open(&db_path)?.execute(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        [],
    )?;
    let action = action_from_args([
        "neo-nexus",
        "--reconcile-node-config",
        &db_arg,
        "audit-config",
    ])?;
    let CliAction::PrintWithExitCode { text, exit_code } = action else {
        anyhow::bail!("expected a reconciliation report");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(text.contains("config-reconciliation: applied"), "{text}");
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    let written = std::fs::read_to_string(&managed)?;
    assert!(!written.contains("tampered again"), "{written}");

    let export_dir2 = temp_dir.path().join("configs-2");
    let export_dir2_arg = export_dir2.display().to_string();
    let action = action_from_args([
        "neo-nexus",
        "--export-node-configs",
        &db_arg,
        &export_dir2_arg,
    ])?;
    let CliAction::Print(text) = action else {
        anyhow::bail!("expected a config export report");
    };
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    assert!(std::fs::read_dir(&export_dir2)?.count() > 0);
    Ok(())
}
