use super::*;

use crate::core::operations::NewRuntimeEvent;

pub(in crate::cli::actions) fn export_event_journal_text(args: &[String]) -> Result<String> {
    if args.len() < 4 {
        anyhow::bail!("usage: neo-nexus --export-event-journal <neonexus.db> <output-dir> [limit] [info|warning|critical|all] [query...]");
    }
    let db_path = PathBuf::from(&args[2]);
    let output_dir = PathBuf::from(&args[3]);
    ensure_workspace_database(&db_path)?;
    let filter = parse_event_export_filter(args)?;
    let repository = Repository::open(&db_path)
        .with_context(|| format!("failed to open workspace database {}", db_path.display()))?;
    let matched_event_count = repository
        .count_events(&filter)
        .with_context(|| format!("failed to count runtime events in {}", db_path.display()))?;
    let events = repository
        .list_events(filter.clone())
        .with_context(|| format!("failed to export runtime events from {}", db_path.display()))?;
    let result = EventJournalReporter::write(
        output_dir,
        &db_path,
        events,
        matched_event_count,
        &filter,
        env!("CARGO_PKG_VERSION"),
    );
    // The Web export already journals its own run. The CLI export took a copy
    // of the audit trail and left no mark in it; now both outcomes are
    // recorded, and a failed write is named instead of hiding the export.
    match result {
        Ok(export) => {
            let mut text = export.to_cli_text();
            if let Err(error) = repository.record_event(NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::EventJournalExported,
                severity: EventSeverity::Info,
                message: format!(
                    "journal exported — {} of {} matched events written to {}",
                    export.report.exported_event_count,
                    export.report.matched_event_count,
                    export.json_path.display()
                ),
            }) {
                log::warn!("event journal export was not journalled: {error}");
                text.push_str(&format!(
                    "warning: the journal entry could not be recorded: {error}\n"
                ));
            }
            Ok(text)
        }
        Err(error) => {
            if let Err(write_error) = repository.record_event(NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::EventJournalExported,
                severity: EventSeverity::Warning,
                message: format!("journal export failed: {error:#}"),
            }) {
                log::warn!("failed event journal export was not journalled: {write_error}");
                return Err(error.context(format!(
                    "warning: the journal entry could not be recorded: {write_error}"
                )));
            }
            Err(error)
        }
    }
}

pub(in crate::cli::actions) fn export_support_bundle_text(args: &[String]) -> Result<String> {
    let (export, note) = export_support_bundle(args, "--export-support-bundle")?;
    let mut text = export.to_cli_text();
    if let Some(note) = note {
        text.push_str(&format!("{note}\n"));
    }
    Ok(text)
}

pub(in crate::cli::actions) fn export_support_bundle_json_text(args: &[String]) -> Result<String> {
    let (export, note) = export_support_bundle(args, "--export-support-bundle-json")?;
    if let Some(note) = note {
        eprintln!("{note}");
    }
    export.to_json_text()
}

pub(in crate::cli::actions) fn workspace_readiness_report_action(
    args: &[String],
) -> Result<CliAction> {
    require_arg_count(args, 4, "--export-readiness-report")?;
    let db_path = PathBuf::from(&args[2]);
    let diagnostics = workspace_diagnostics(&db_path)?;
    let export = WorkspaceReadinessReporter::write(
        PathBuf::from(&args[3]),
        &db_path,
        &diagnostics,
        env!("CARGO_PKG_VERSION"),
    )?;
    let note = match Repository::open(&db_path) {
        Ok(repository) => super::journal_cli_event(
            &repository,
            NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::WorkspaceReadinessReportExported,
                severity: EventSeverity::Info,
                message: format!(
                    "readiness report written to {} — score {}/100, {} of {} node(s) ready",
                    export.text_path.display(),
                    diagnostics.score,
                    diagnostics.ready_nodes,
                    diagnostics.nodes.len(),
                ),
            },
        ),
        Err(error) => {
            log::warn!("readiness report export was not journalled: {error}");
            Some(format!(
                "warning: the journal entry could not be recorded: {error}"
            ))
        }
    };
    let mut text = export.to_cli_text();
    if let Some(note) = note {
        text.push_str(&format!("{note}\n"));
    }
    Ok(CliAction::PrintWithExitCode {
        text,
        exit_code: export.report.exit_code(),
    })
}

fn parse_event_export_filter(args: &[String]) -> Result<RuntimeEventFilter> {
    let requested_limit = match args.get(4) {
        Some(value) => parse_event_export_limit(value)?,
        None => DEFAULT_EVENT_EXPORT_LIMIT,
    };
    let severity = match args.get(5).map(|value| value.as_str()) {
        None | Some("all") => None,
        Some(value) => Some(
            EventSeverity::from_str(value)
                .with_context(|| format!("invalid event journal severity filter: {value}"))?,
        ),
    };
    let query = if args.len() > 6 {
        args[6..].join(" ")
    } else {
        String::new()
    };
    Ok(event_export_filter(requested_limit, severity, query))
}

fn parse_event_export_limit(value: &str) -> Result<usize> {
    let limit = value
        .parse::<usize>()
        .with_context(|| format!("invalid event journal export limit: {value}"))?;
    if !(1..=MAX_EVENT_EXPORT_LIMIT).contains(&limit) {
        anyhow::bail!("event journal export limit must be between 1 and {MAX_EVENT_EXPORT_LIMIT}");
    }
    Ok(limit)
}

fn export_support_bundle(
    args: &[String],
    option: &str,
) -> Result<(WorkspaceSupportBundleExport, Option<String>)> {
    require_arg_count(args, 4, option)?;
    let db_path = PathBuf::from(&args[2]);
    ensure_workspace_database(&db_path)?;
    let repository = Repository::open(&db_path)
        .with_context(|| format!("failed to open workspace database {}", db_path.display()))?;
    let export = WorkspaceSupportBundleExporter::write(
        &repository,
        &db_path,
        PathBuf::from(&args[3]),
        env!("CARGO_PKG_VERSION"),
    )?;
    let note = super::journal_cli_event(
        &repository,
        NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::SupportBundleExported,
            severity: EventSeverity::Info,
            message: format!(
                "support bundle written to {} ({} bytes, sha256 {})",
                export.archive_path.display(),
                export.archive_bytes,
                export.archive_sha256,
            ),
        },
    );
    Ok((export, note))
}
