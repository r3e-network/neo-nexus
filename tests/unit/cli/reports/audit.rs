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
