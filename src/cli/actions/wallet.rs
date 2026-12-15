use super::*;

pub(in crate::cli::actions) fn validate_wallet_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 3, "--validate-wallet")?;
    let report = NeoWalletValidator::validate_path(PathBuf::from(&args[2]))?;
    Ok(CliAction::PrintWithExitCode {
        exit_code: if report.is_success() { 0 } else { 1 },
        text: report.to_cli_text(),
    })
}

pub(in crate::cli::actions) fn validate_wallet_json_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 3, "--validate-wallet-json")?;
    let report = NeoWalletValidator::validate_path(PathBuf::from(&args[2]))?;
    Ok(CliAction::PrintWithExitCode {
        exit_code: if report.is_success() { 0 } else { 1 },
        text: wallet_validation_json_text(&report)?,
    })
}

pub(in crate::cli::actions) fn import_wallet_profile_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 6, "--import-wallet-profile")?;
    // Opening creates the database when the path does not exist, so a mistyped
    // path would otherwise import the profile into a brand-new workspace that
    // the running console never reads — and report success.
    let db_path = PathBuf::from(&args[2]);
    ensure_workspace_database(&db_path)?;
    // The console refuses a wallet outside the workspace and stores the
    // resolved path, so the CLI applies the same rule against the database's
    // directory; otherwise a profile imported here fails the console's later
    // verify for a path the CLI never questioned.
    let workspace_dir = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let repository = Repository::open(db_path)
        .with_context(|| format!("failed to open workspace database {}", args[2]))?;
    let canonical = crate::core::security::canonical_wallet_path_under(&workspace_dir, &args[3])
        .map_err(|message| anyhow::anyhow!(message))?;
    let profile = NeoWalletValidator::profile_from_path(
        canonical.as_path(),
        &args[4],
        &args[5],
        current_unix_time()?,
    )?;
    repository.upsert_neo_wallet_profile(&profile)?;
    let mut text = wallet_profile_import_text(&profile);
    if let Some(note) = super::journal_cli_event(
        &repository,
        NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::NeoWalletProfileImported,
            severity: EventSeverity::Info,
            message: format!(
                "wallet '{}' imported ({})",
                profile.label, profile.primary_address
            ),
        },
    ) {
        text.push_str(&format!("{note}\n"));
    }
    Ok(CliAction::PrintWithExitCode { exit_code: 0, text })
}
