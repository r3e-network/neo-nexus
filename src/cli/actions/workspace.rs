use super::*;

pub(in crate::cli::actions) fn workspace_readiness_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 3, "--workspace-readiness")?;
    let db_path = PathBuf::from(&args[2]);
    let diagnostics = workspace_diagnostics(&db_path)?;
    let exit_code = workspace_readiness_exit_code(&diagnostics);
    Ok(CliAction::PrintWithExitCode {
        text: workspace_readiness_text(&db_path, &diagnostics),
        exit_code,
    })
}

pub(in crate::cli::actions) fn workspace_readiness_json_action(
    args: &[String],
) -> Result<CliAction> {
    require_arg_count(args, 3, "--workspace-readiness-json")?;
    let db_path = PathBuf::from(&args[2]);
    let diagnostics = workspace_diagnostics(&db_path)?;
    let exit_code = workspace_readiness_exit_code(&diagnostics);
    Ok(CliAction::PrintWithExitCode {
        text: workspace_readiness_json_text(&db_path, &diagnostics)?,
        exit_code,
    })
}

pub(in crate::cli::actions) fn workspace_metrics_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 3, "--workspace-metrics")?;
    let snapshot = workspace_metrics_snapshot(PathBuf::from(&args[2]))?;
    Ok(CliAction::PrintWithExitCode {
        exit_code: snapshot.exit_code(),
        text: snapshot.to_cli_text(),
    })
}

pub(in crate::cli::actions) fn workspace_metrics_json_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 3, "--workspace-metrics-json")?;
    let snapshot = workspace_metrics_snapshot(PathBuf::from(&args[2]))?;
    Ok(CliAction::PrintWithExitCode {
        exit_code: snapshot.exit_code(),
        text: workspace_metrics_json_text(&snapshot)?,
    })
}

pub(in crate::cli::actions) fn workspace_metrics_prometheus_action(
    args: &[String],
) -> Result<CliAction> {
    require_arg_count(args, 3, "--workspace-metrics-prometheus")?;
    let snapshot = workspace_metrics_snapshot(PathBuf::from(&args[2]))?;
    Ok(CliAction::PrintWithExitCode {
        exit_code: snapshot.exit_code(),
        text: snapshot.to_prometheus_text(),
    })
}

pub(in crate::cli::actions) fn workspace_integrity_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 3, "--workspace-integrity")?;
    let db_path = PathBuf::from(&args[2]);
    let report = workspace_integrity_report(db_path.clone())?;
    let mut text = report.to_cli_text();
    if let Some(note) = journal_integrity_check(&db_path, &report) {
        text.push_str(&format!("{note}\n"));
    }
    Ok(CliAction::PrintWithExitCode {
        exit_code: report.exit_code(),
        text,
    })
}

pub(in crate::cli::actions) fn workspace_integrity_json_action(
    args: &[String],
) -> Result<CliAction> {
    require_arg_count(args, 3, "--workspace-integrity-json")?;
    let db_path = PathBuf::from(&args[2]);
    let report = workspace_integrity_report(db_path.clone())?;
    if let Some(note) = journal_integrity_check(&db_path, &report) {
        eprintln!("{note}");
    }
    Ok(CliAction::PrintWithExitCode {
        exit_code: report.exit_code(),
        text: report.to_json_text()?,
    })
}

fn journal_integrity_check(db_path: &Path, report: &WorkspaceIntegrityReport) -> Option<String> {
    let repository = match Repository::open(db_path) {
        Ok(repository) => repository,
        Err(error) => {
            log::warn!("workspace integrity check was not journalled: {error}");
            return Some(format!(
                "warning: the journal entry could not be recorded: {error}"
            ));
        }
    };
    let summary = format!(
        "workspace integrity: {} — {} table(s) and {} index(es) checked, {} foreign-key violation(s)",
        report.status_label(),
        report.required_tables.len(),
        report.required_indexes.len(),
        report.foreign_key_violations.len(),
    );
    let (severity, message) = if report.is_success() {
        (EventSeverity::Info, summary)
    } else {
        (
            EventSeverity::Critical,
            format!("{summary} — {}", report.to_failure_text()),
        )
    };
    super::journal_cli_event(
        &repository,
        NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::WorkspaceIntegrityChecked,
            severity,
            message,
        },
    )
}

pub(in crate::cli::actions) fn workspace_diagnostics(db_path: &Path) -> Result<FleetDiagnostics> {
    ensure_workspace_database(db_path)?;
    let repository = Repository::open(db_path)
        .with_context(|| format!("failed to open workspace database {}", db_path.display()))?;
    let nodes = repository
        .list_nodes()
        .with_context(|| format!("failed to load nodes from {}", db_path.display()))?;
    let plugin_states = nodes
        .iter()
        .map(|node| {
            repository
                .list_plugin_states(&node.id)
                .map(|states| (node.id.clone(), states))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    // The readiness report describes the files a launch writes, so it needs
    // the signer route a signing node would resolve - and none at all when no
    // node in the workspace signs.
    let registry = crate::core::node_signer::signer_registry_for_any(&repository, &nodes)?;
    // The console and the API evaluate the fleet with the recorded duties and
    // the nodes root. Without either, a neo-cli node holding a signing duty
    // whose plugins load beside a shared binary read as ready here and as
    // blocked there - two answers to one question, from the two surfaces an
    // operator is most likely to compare. Both maps are read once instead of
    // once per node while resolving the expected configuration.
    let roles: BTreeMap<_, _> = repository
        .list_node_roles()
        .with_context(|| format!("failed to load node duties from {}", db_path.display()))?
        .into_iter()
        .collect();
    let labs = repository.lab_groups().with_context(|| {
        format!(
            "failed to load private lab membership from {}",
            db_path.display()
        )
    })?;
    let contexts =
        ConfigContextSource::with_fleet_context(&repository, registry.as_ref(), &roles, &labs);
    let nodes_root = db_path
        .parent()
        .map_or_else(|| PathBuf::from("nodes"), |parent| parent.join("nodes"));
    Ok(evaluate_fleet_with_roles(
        &nodes,
        &plugin_states,
        &roles,
        &nodes_root,
        &contexts,
    ))
}

fn workspace_integrity_report(db_path: PathBuf) -> Result<WorkspaceIntegrityReport> {
    WorkspaceIntegrityChecker::check(db_path, env!("CARGO_PKG_VERSION"))
}

fn workspace_metrics_snapshot(db_path: PathBuf) -> Result<MetricsSnapshot> {
    ensure_workspace_database(&db_path)?;
    let repository = Repository::open(&db_path)
        .with_context(|| format!("failed to open workspace database {}", db_path.display()))?;
    let nodes = repository
        .list_nodes()
        .with_context(|| format!("failed to load nodes from {}", db_path.display()))?;
    Ok(MetricsCollector::sample_settled(&nodes))
}
