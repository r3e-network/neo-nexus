use super::super::super::*;
use super::neo_rs_backup_node;

#[test]
fn backup_import_cli_restores_workspace_backup_summary() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let source = Repository::open(temp_dir.path().join("source.db"))?;
    let mut source_node = neo_rs_backup_node("importable neo-rs", 10332, 10333, 10334);
    source_node.args = vec!["--config".to_string(), "from-backup.toml".to_string()];
    source.create_node(source_node)?;
    let export = WorkspaceBackupExporter::write(&source, temp_dir.path().join("backups"), "test")?;
    drop(source);

    let target_path = temp_dir.path().join("target.db");
    let target_arg = target_path.display().to_string();
    let backup_arg = export.path.display().to_string();
    let action = action_from_args(["neo-nexus", "--import-backup", &target_arg, &backup_arg])?;

    assert!(
        matches!(action, CliAction::Print(text) if text.contains("backup-import: ok") && text.contains("target-database:") && text.contains("created a new workspace database") && text.contains("created-nodes: 1") && text.contains("updated-nodes: 0") && text.contains("schema-version: 8"))
    );
    let target = Repository::open(target_path)?;
    let nodes = target.list_nodes()?;
    assert_eq!(nodes.len(), 1);
    assert_eq!(nodes[0].name, "importable neo-rs");
    assert_eq!(nodes[0].status, NodeStatus::Stopped);
    assert!(nodes[0].binary_path.as_os_str().is_empty());
    assert!(nodes[0].args.is_empty());

    let preserved = WorkspaceBackupExporter::snapshot(&target, "test", 1_800_000_000)?;
    assert_eq!(preserved.nodes[0].binary_path, "/usr/local/bin/neo-node");
    assert_eq!(
        preserved.nodes[0].args,
        vec!["--config".to_string(), "from-backup.toml".to_string()]
    );

    let start = action_from_args([
        "neo-nexus",
        "--node-start",
        &target_arg,
        "importable neo-rs",
    ])?;
    assert!(matches!(
        start,
        CliAction::PrintWithExitCode { text, exit_code: 1 }
            if text.contains("No trusted local runtime") && text.contains("--node-rebind-runtime")
    ));
    let restart = action_from_args([
        "neo-nexus",
        "--node-restart",
        &target_arg,
        "importable neo-rs",
    ])?;
    assert!(matches!(
        restart,
        CliAction::PrintWithExitCode { text, exit_code: 1 }
            if text.contains("no trusted local runtime") && text.contains("--node-rebind-runtime")
    ));

    let rebind = action_from_args([
        "neo-nexus",
        "--node-rebind-runtime",
        &target_arg,
        "importable neo-rs",
        "/trusted/local/neo-node",
        "--config",
        "local.toml",
    ])?;
    assert!(matches!(
        rebind,
        CliAction::PrintWithExitCode { text, exit_code: 0 }
            if text.contains("backup launch quarantine cleared")
    ));
    let rebound = target.list_nodes()?;
    assert_eq!(
        rebound[0].binary_path,
        PathBuf::from("/trusted/local/neo-node")
    );
    assert_eq!(
        rebound[0].args,
        vec!["--config".to_string(), "local.toml".to_string()]
    );
    let rebound_events = target.list_recent_events(50)?;
    assert!(
        rebound_events.iter().any(|event| {
            event.kind == EventKind::NodeUpdated
                && event.node_id.as_deref() == Some(rebound[0].id.as_str())
        }),
        "the CLI runtime rebind must journal its own run"
    );
    let rebound_backup = WorkspaceBackupExporter::snapshot(&target, "test", 1_800_000_001)?;
    assert_eq!(
        rebound_backup.nodes[0].binary_path,
        "/trusted/local/neo-node"
    );
    assert_eq!(
        rebound_backup.nodes[0].args,
        vec!["--config".to_string(), "local.toml".to_string()]
    );
    Ok(())
}

#[test]
fn backup_import_json_cli_reports_machine_readable_summary() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let source = Repository::open(temp_dir.path().join("source.db"))?;
    source.create_node(neo_rs_backup_node(
        "json importable neo-rs",
        11332,
        11333,
        11334,
    ))?;
    let export = WorkspaceBackupExporter::write(&source, temp_dir.path().join("backups"), "test")?;
    drop(source);

    let target_path = temp_dir.path().join("target-json.db");
    let target_arg = target_path.display().to_string();
    let backup_arg = export.path.display().to_string();
    let action = action_from_args([
        "neo-nexus",
        "--import-backup-json",
        &target_arg,
        &backup_arg,
    ])?;

    let CliAction::Print(text) = action else {
        anyhow::bail!("expected JSON backup import action");
    };
    let value: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["target_database"], target_arg);
    assert_eq!(value["created_database"], true);
    assert_eq!(value["import"]["source_path"], backup_arg);
    assert_eq!(value["import"]["schema_version"], 8);
    assert_eq!(value["import"]["created_nodes"], 1);
    assert_eq!(value["import"]["updated_nodes"], 0);
    assert_eq!(value["import"]["plugin_state_count"], 0);
    assert_eq!(Repository::open(target_path)?.list_nodes()?.len(), 1);
    Ok(())
}

/// When the import succeeds but the audit entry cannot be written, both CLI
/// outputs must say so instead of reporting a plain success.
#[test]
fn backup_import_cli_reports_a_missing_journal_entry() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let source = Repository::open(temp_dir.path().join("source.db"))?;
    source.create_node(neo_rs_backup_node("journal neo-rs", 13332, 13333, 13334))?;
    let export = WorkspaceBackupExporter::write(&source, temp_dir.path().join("backups"), "test")?;
    drop(source);
    let backup_arg = export.path.display().to_string();
    let trigger = "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END";

    let text_target = temp_dir.path().join("text-target.db");
    drop(Repository::open(&text_target)?);
    rusqlite::Connection::open(&text_target)?.execute(trigger, [])?;
    let text_arg = text_target.display().to_string();
    let action = action_from_args(["neo-nexus", "--import-backup", &text_arg, &backup_arg])?;
    let CliAction::Print(text) = action else {
        anyhow::bail!("expected text backup import action");
    };
    assert!(text.contains("backup-import: ok"), "{text}");
    assert!(
        text.contains("journal entry could not be recorded"),
        "{text}"
    );

    let json_target = temp_dir.path().join("json-target.db");
    drop(Repository::open(&json_target)?);
    rusqlite::Connection::open(&json_target)?.execute(trigger, [])?;
    let json_arg = json_target.display().to_string();
    let action = action_from_args(["neo-nexus", "--import-backup-json", &json_arg, &backup_arg])?;
    let CliAction::Print(text) = action else {
        anyhow::bail!("expected JSON backup import action");
    };
    let value: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(value["status"], "ok");
    assert!(
        value["journal_warning"]
            .as_str()
            .is_some_and(|warning| warning.contains("journal entry could not be recorded")),
        "{text}"
    );
    assert_eq!(Repository::open(json_target)?.list_nodes()?.len(), 1);
    Ok(())
}

#[test]
fn backup_import_cli_rejects_active_target_nodes() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let source = Repository::open(temp_dir.path().join("source.db"))?;
    source.create_node(neo_rs_backup_node("source neo-rs", 10332, 10333, 10334))?;
    let export = WorkspaceBackupExporter::write(&source, temp_dir.path().join("backups"), "test")?;
    drop(source);

    let target_path = temp_dir.path().join("active-target.db");
    let target = Repository::open(&target_path)?;
    let active = target.create_node(neo_rs_backup_node("active target", 20332, 20333, 20334))?;
    target.update_node_status(&active.id, NodeStatus::Running, Some(4242))?;
    drop(target);

    let target_arg = target_path.display().to_string();
    let backup_arg = export.path.display().to_string();
    let error = action_from_args(["neo-nexus", "--import-backup", &target_arg, &backup_arg])
        .expect_err("active target nodes should block backup import");

    assert!(error.to_string().contains("active target"));
    assert!(error.to_string().contains("stop active nodes"));
    Ok(())
}

/// A mistyped target path used to import into a workspace nothing reads and
/// still report success, because opening a repository creates the database.
/// Rebuilding a workspace elsewhere is legitimate, so the import is not
/// refused — but it has to say that it created the file.
#[test]
fn backup_import_into_an_existing_workspace_does_not_claim_to_have_created_it() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let source = Repository::open(temp_dir.path().join("source.db"))?;
    source.create_node(neo_rs_backup_node(
        "existing target neo-rs",
        12332,
        12333,
        12334,
    ))?;
    let export = WorkspaceBackupExporter::write(&source, temp_dir.path().join("backups"), "test")?;
    drop(source);

    let target_path = temp_dir.path().join("existing-target.db");
    drop(Repository::open(&target_path)?);
    let target_arg = target_path.display().to_string();
    let backup_arg = export.path.display().to_string();
    let action = action_from_args([
        "neo-nexus",
        "--import-backup-json",
        &target_arg,
        &backup_arg,
    ])?;

    let CliAction::Print(text) = action else {
        anyhow::bail!("expected JSON backup import action");
    };
    let value: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(value["created_database"], false);
    assert_eq!(value["import"]["created_nodes"], 1);
    Ok(())
}

#[test]
fn backup_import_target_that_cannot_be_inspected_or_is_not_a_file_is_named() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let source = Repository::open(temp_dir.path().join("source.db"))?;
    source.create_node(neo_rs_backup_node(
        "target path source",
        10332,
        10333,
        10334,
    ))?;
    let export = WorkspaceBackupExporter::write(&source, temp_dir.path().join("backups"), "test")?;
    drop(source);
    let backup_arg = export.path.display().to_string();
    let directory_target = temp_dir.path().join("not-a-database");
    std::fs::create_dir(&directory_target)?;
    let directory_arg = directory_target.display().to_string();
    let error = action_from_args(["neo-nexus", "--import-backup", &directory_arg, &backup_arg])
        .err()
        .map(|error| format!("{error:#}"))
        .unwrap_or_default();
    assert!(error.contains("not a regular file"), "{error}");
    let error = action_from_args([
        "neo-nexus",
        "--import-backup",
        "bad\0target.db",
        &backup_arg,
    ])
    .err()
    .map(|error| format!("{error:#}"))
    .unwrap_or_default();
    assert!(error.contains("could not be inspected"), "{error}");
    Ok(())
}

/// `--import-backup` mutated a workspace with no audit entry at all, while the
/// console has recorded `BackupImported` since the import was first wired
/// there. The one operation most worth recording was invisible from the CLI:
/// an operator asking what replaced their fleet got an answer only if the
/// restore had been done from a browser.
#[test]
fn backup_import_records_the_import_in_the_workspace_journal() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let source = Repository::open(temp_dir.path().join("source.db"))?;
    source.create_node(neo_rs_backup_node("journal neo-rs", 13332, 13333, 13334))?;
    let export = WorkspaceBackupExporter::write(&source, temp_dir.path().join("backups"), "test")?;
    drop(source);

    let target_path = temp_dir.path().join("journal-target.db");
    let target_arg = target_path.display().to_string();
    let backup_arg = export.path.display().to_string();
    action_from_args(["neo-nexus", "--import-backup", &target_arg, &backup_arg])?;

    let target = Repository::open(&target_path)?;
    let events = target.list_events(crate::events::RuntimeEventFilter::default())?;
    let recorded = events
        .iter()
        .find(|event| event.kind == crate::events::EventKind::BackupImported)
        .ok_or_else(|| anyhow::anyhow!("no BackupImported entry in {events:?}"))?;
    assert!(
        recorded.message.contains("1 nodes created"),
        "the entry must say what the import did: {}",
        recorded.message
    );
    Ok(())
}

/// A CLI runtime rebind whose journal entry cannot be written still updates the
/// node and names the missing entry.
#[test]
fn node_rebind_runtime_cli_reports_a_missing_journal_entry() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("rebind.db");
    let repository = Repository::open(&db_path)?;
    let node = repository.create_node(neo_rs_backup_node("rebind-journal", 10332, 10333, 10334))?;
    drop(repository);
    rusqlite::Connection::open(&db_path)?.execute(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        [],
    )?;
    let db_arg = db_path.display().to_string();
    let action = action_from_args([
        "neo-nexus",
        "--node-rebind-runtime",
        &db_arg,
        "rebind-journal",
        "/trusted/local/neo-node",
    ])?;
    let CliAction::PrintWithExitCode { text, exit_code } = action else {
        anyhow::bail!("expected a rebind answer");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(text.contains("backup launch quarantine cleared"), "{text}");
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    let rebound = Repository::open(&db_path)?
        .list_nodes()?
        .into_iter()
        .find(|stored| stored.id == node.id)
        .expect("node remains");
    assert_eq!(
        rebound.binary_path,
        PathBuf::from("/trusted/local/neo-node")
    );
    Ok(())
}
