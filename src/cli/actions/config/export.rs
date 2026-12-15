use super::*;

pub(in crate::cli::actions) fn export_node_configs_text(args: &[String]) -> Result<String> {
    let (export, note) = export_node_configs(args, "--export-node-configs")?;
    let mut text = export.to_cli_text();
    if let Some(note) = note {
        text.push_str(&format!("{note}\n"));
    }
    Ok(text)
}

pub(in crate::cli::actions) fn export_node_configs_json_text(args: &[String]) -> Result<String> {
    let (export, note) = export_node_configs(args, "--export-node-configs-json")?;
    if let Some(note) = note {
        eprintln!("{note}");
    }
    export.report.to_json_text()
}

fn export_node_configs(
    args: &[String],
    option: &str,
) -> Result<(WorkspaceConfigExport, Option<String>)> {
    require_arg_count(args, 4, option)?;
    let db_path = PathBuf::from(&args[2]);
    ensure_workspace_database(&db_path)?;
    let repository = Repository::open(&db_path)
        .with_context(|| format!("failed to open workspace database {}", db_path.display()))?;
    let nodes = repository
        .list_nodes()
        .with_context(|| format!("failed to load nodes from {}", db_path.display()))?;
    let mut plugins_by_node = repository
        .list_all_plugin_states()
        .with_context(|| format!("failed to load plugin states from {}", db_path.display()))?;
    let nodes_with_plugins = nodes
        .into_iter()
        .map(|node| {
            let plugins = plugins_by_node.remove(&node.id).unwrap_or_default();
            (node, plugins)
        })
        .collect::<Vec<_>>();

    // Each exported file is the one a launch writes, so a signing node needs
    // the same signer registry a launch would use.
    let registry = super::drift::signer_registry_for_any(
        &repository,
        nodes_with_plugins.iter().map(|(node, _)| node),
    )?;

    let export = WorkspaceConfigExporter::write(
        PathBuf::from(&args[3]),
        &repository,
        registry.as_ref(),
        &nodes_with_plugins,
        env!("CARGO_PKG_VERSION"),
    )?;
    let note = super::super::journal_cli_event(
        &repository,
        NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::ConfigExported,
            severity: EventSeverity::Info,
            message: format!(
                "exported {} node configs ({} files) to {}",
                export.report.node_count,
                export.report.exported_file_count,
                export.output_dir.display()
            ),
        },
    );
    Ok((export, note))
}
