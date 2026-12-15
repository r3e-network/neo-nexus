use super::*;

use crate::core::operations::NewRuntimeEvent;

pub(in crate::cli::actions) fn validate_backup_text(args: &[String]) -> Result<String> {
    require_arg_count(args, 3, "--validate-backup")?;
    let validation = WorkspaceBackupImporter::validate_path(PathBuf::from(&args[2]))?;
    Ok(validation.to_cli_text())
}

pub(in crate::cli::actions) fn validate_backup_json_text(args: &[String]) -> Result<String> {
    require_arg_count(args, 3, "--validate-backup-json")?;
    let validation = WorkspaceBackupImporter::validate_path(PathBuf::from(&args[2]))?;
    backup_validation_json_text(&validation)
}

pub(in crate::cli::actions) fn export_backup_text(args: &[String]) -> Result<String> {
    let (export, note) = export_backup(args, "--export-backup")?;
    let mut text = export.to_cli_text();
    if let Some(note) = note {
        text.push_str(&format!("{note}\n"));
    }
    Ok(text)
}

pub(in crate::cli::actions) fn export_backup_json_text(args: &[String]) -> Result<String> {
    let (export, note) = export_backup(args, "--export-backup-json")?;
    if let Some(note) = note {
        eprintln!("{note}");
    }
    backup_export_json_text(&export)
}

pub(in crate::cli::actions) fn import_backup_text(args: &[String]) -> Result<String> {
    let (db_path, import, created_database, journal_warning) =
        import_backup(args, "--import-backup")?;
    let mut text = import.to_cli_text_with_target(Some(&db_path));
    if created_database {
        text.push_str(&format!(
            "note: {} did not exist, so this import created a new workspace database there; nothing reads it until a server is pointed at that path\n",
            db_path.display()
        ));
    }
    if let Some(warning) = journal_warning {
        text.push_str(&format!("warning: {warning}\n"));
    }
    Ok(text)
}

pub(in crate::cli::actions) fn import_backup_json_text(args: &[String]) -> Result<String> {
    let (db_path, import, created_database, journal_warning) =
        import_backup(args, "--import-backup-json")?;
    backup_import_json_text(
        &db_path,
        &import,
        created_database,
        journal_warning.as_deref(),
    )
}

fn export_backup(args: &[String], option: &str) -> Result<(WorkspaceBackupExport, Option<String>)> {
    require_arg_count(args, 4, option)?;
    let db_path = PathBuf::from(&args[2]);
    ensure_workspace_database(&db_path)?;
    let repository = Repository::open(&db_path)
        .with_context(|| format!("failed to open workspace database {}", db_path.display()))?;
    let export = WorkspaceBackupExporter::write(
        &repository,
        PathBuf::from(&args[3]),
        env!("CARGO_PKG_VERSION"),
    )?;
    let note = super::journal_cli_event(
        &repository,
        NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::BackupExported,
            severity: EventSeverity::Info,
            message: format!(
                "workspace backup exported — {} nodes, {} bytes written → {}",
                export.node_count,
                export.bytes_written,
                export.path.display(),
            ),
        },
    );
    Ok((export, note))
}

fn import_backup(
    args: &[String],
    option: &str,
) -> Result<(PathBuf, WorkspaceBackupImport, bool, Option<String>)> {
    require_arg_count(args, 4, option)?;
    let db_path = PathBuf::from(&args[2]);
    let backup_path = PathBuf::from(&args[3]);
    WorkspaceBackupImporter::validate_path(&backup_path)?;
    // Opening creates the database when the path does not exist, so a mistyped
    // path imported into a workspace nothing reads and still reported success.
    // Rebuilding a workspace elsewhere is a legitimate use of that — the CI
    // acceptance job does exactly this — so it is not refused. Both outputs now
    // say that it happened, which is the part an operator cannot infer.
    let created_database = match std::fs::metadata(&db_path) {
        Ok(metadata) if metadata.is_file() => false,
        Ok(_) => anyhow::bail!(
            "workspace database {} is not a regular file; pass a file path",
            db_path.display()
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => anyhow::bail!(
            "workspace database {} could not be inspected ({error})",
            db_path.display()
        ),
    };
    let repository = Repository::open(&db_path)
        .with_context(|| format!("failed to open workspace database {}", db_path.display()))?;
    WorkspaceBackupImporter::ensure_no_active_nodes(&repository, &db_path.display().to_string())?;
    let import = WorkspaceBackupImporter::import_path(&repository, backup_path)?;
    // The console has recorded this since the import was first wired there.
    // `--import-backup` mutated a workspace with no audit entry at all, which
    // made the one operation most worth recording invisible from the CLI: an
    // operator asking what replaced their fleet got an answer only if the
    // restore had been done from a browser.
    let journal_warning = match repository.record_event(NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind: EventKind::BackupImported,
        severity: EventSeverity::Warning,
        message: format!(
            "workspace backup imported — {} nodes created, {} updated, {} duties, {} labelled nodes, {} restart holds, {} version pins, {} inspection sources, {} identity witnesses, {} identity watches, {} signer bindings, {} runtime records, {} NeoFS monitors, {} automatic cache sources, {} events",
            import.created_nodes,
            import.updated_nodes,
            import.role_count,
            import.label_count,
            import.restart_hold_count,
            import.runtime_pin_count,
            import.inspection_source_count,
            import.identity_witness_count,
            import.identity_watch_count,
            import.signer_binding_count,
            import.runtime_installation_count,
            import.neofs_monitor_count,
            import.n3_cache_source_count,
            import.event_count
        ),
    }) {
        Ok(_) => None,
        Err(error) => {
            log::warn!("backup import was not journalled: {error}");
            Some(format!(
                "the workspace backup was imported, but the journal entry could not be recorded: {error}"
            ))
        }
    };
    Ok((db_path, import, created_database, journal_warning))
}
