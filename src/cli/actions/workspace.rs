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
    let report = workspace_integrity_report(PathBuf::from(&args[2]))?;
    Ok(CliAction::PrintWithExitCode {
        exit_code: report.exit_code(),
        text: report.to_cli_text(),
    })
}

pub(in crate::cli::actions) fn workspace_integrity_json_action(
    args: &[String],
) -> Result<CliAction> {
    require_arg_count(args, 3, "--workspace-integrity-json")?;
    let report = workspace_integrity_report(PathBuf::from(&args[2]))?;
    Ok(CliAction::PrintWithExitCode {
        exit_code: report.exit_code(),
        text: report.to_json_text()?,
    })
}

pub(in crate::cli::actions) fn workspace_diagnostics(db_path: &Path) -> Result<FleetDiagnostics> {
    if !db_path.is_file() {
        anyhow::bail!(
            "workspace database {} does not exist; pass an existing neonexus.db",
            db_path.display()
        );
    }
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
    let contexts = ConfigContextSource::new(&repository, registry.as_ref());
    Ok(evaluate_fleet(&nodes, &plugin_states, &contexts))
}

fn workspace_integrity_report(db_path: PathBuf) -> Result<WorkspaceIntegrityReport> {
    WorkspaceIntegrityChecker::check(db_path, env!("CARGO_PKG_VERSION"))
}

fn workspace_metrics_snapshot(db_path: PathBuf) -> Result<MetricsSnapshot> {
    if !db_path.is_file() {
        anyhow::bail!(
            "workspace database {} does not exist; pass an existing neonexus.db",
            db_path.display()
        );
    }
    let repository = Repository::open(&db_path)
        .with_context(|| format!("failed to open workspace database {}", db_path.display()))?;
    let nodes = repository
        .list_nodes()
        .with_context(|| format!("failed to load nodes from {}", db_path.display()))?;
    Ok(MetricsCollector::sample_settled(&nodes))
}
