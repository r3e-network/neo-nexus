//! Config: what each node's runtime configuration is, and the same workspace
//! export the CLI writes. The managed path shown here is the one the launch
//! pipeline computes, so what an operator reads is what `Start` will write.

use std::path::PathBuf;

use axum::{
    extract::{Query, RawQuery, State},
    response::{Html, IntoResponse, Redirect, Response},
};

#[derive(Default, serde::Deserialize)]
pub struct ConfigQuery {
    #[serde(default)]
    node: String,
}

use crate::{
    catalog::PluginState,
    config::{ConfigDriftDetector, ConfigDriftReport, ConfigDriftStatus, WorkspaceConfigExporter},
    core::operations::{EventKind, EventSeverity, NewRuntimeEvent},
    core::workspace::ConfigExporter,
    types::{node_workspace_path, NodeConfig},
};

use super::super::{html, WebState};

pub async fn config(
    State(state): State<WebState>,
    RawQuery(query): RawQuery,
    Query(params): Query<ConfigQuery>,
) -> Response {
    let state_for_task = state.clone();
    let focused = params.node.clone();
    let body = match tokio::task::spawn_blocking(move || {
        let nodes = state_for_task.workspace.list_nodes()?;
        Ok::<String, anyhow::Error>(render_body(&state_for_task, &nodes, focused.trim()))
    })
    .await
    {
        Ok(Ok(body)) => body,
        Ok(Err(error)) => html::note(&format!("failed to load nodes: {error}")),
        Err(error) => html::note(&format!("failed to render configuration: {error}")),
    };
    Html(html::layout(
        "Configuration",
        "config",
        html::flash(query.as_deref()),
        &body,
    ))
    .into_response()
}

/// A node, its plugin state, and the config path its launch would use.
struct ConfigRow {
    node: NodeConfig,
    plugins: Vec<PluginState>,
    managed_path: PathBuf,
    /// What the real comparator found, not whether a file happens to exist.
    ///
    /// `Err` when the check itself could not run — a node whose config cannot
    /// be rendered, most often because its runtime is unbound. That is its own
    /// answer and must not be shown as "in sync".
    drift: Result<ConfigDriftReport, String>,
}

fn collect_rows(state: &WebState, nodes: &[NodeConfig]) -> anyhow::Result<Vec<ConfigRow>> {
    let all_plugins = state.workspace.list_all_plugin_states()?;
    // Each node's expectation needs its duty and lab membership; reading both
    // per node cost two connections for every row on a page that opens one for
    // the whole inventory instead.
    let roles = state.workspace.list_node_roles()?;
    let engine = state.engine_state();
    let labs = engine.repository.lab_groups()?;
    let signer_registry = engine.signer_registry();
    nodes
        .iter()
        .map(|node| {
            let plugins = all_plugins.get(&node.id).cloned().unwrap_or_default();
            let managed_path =
                ConfigExporter::managed_target_path(node_work_dir(state, node)?, node);
            // The expectation is the file a launch writes, signer included. A
            // role-only context reported every signer-bound node as drifted and
            // offered to "fix" it by writing the duty off.
            let context = crate::core::node_signer::expected_config_context_with_parts(
                &engine.repository,
                Some(&signer_registry),
                node,
                &managed_path,
                roles.get(&node.id).copied(),
                labs.contains_key(&node.id),
            );
            // The page promised "configuration drift verification" and delivered
            // `Path::is_file()`. The real comparator hashes the rendered config
            // against the file and re-validates the file semantically; it was
            // reachable only from `--check-config-drift`. It runs here now, so a
            // node edited by hand since its last launch says so.
            let drift = context
                .and_then(|ctx| {
                    ConfigDriftDetector::check_with_context(node, &plugins, &ctx, &managed_path)
                })
                .map_err(|error| format!("{error:#}"));
            Ok(ConfigRow {
                node: node.clone(),
                plugins,
                managed_path,
                drift,
            })
        })
        .collect()
}

/// What the comparator found, with the first difference an operator would act
/// on.
///
/// Every outcome is its own badge. In particular a check that could not run is
/// neither drift nor agreement — treating it as either is how a page ends an
/// investigation early.
fn drift_badge(row: &ConfigRow) -> String {
    match &row.drift {
        Ok(report) => match report.status {
            ConfigDriftStatus::InSync => {
                r#"<span class="badge running">Matches</span>"#.to_string()
            }
            ConfigDriftStatus::Drifted => {
                let mut items = report
                    .differences
                    .iter()
                    .take(5)
                    .map(|difference| format!("<div>• {}</div>", html::escape(&difference.detail)))
                    .collect::<Vec<_>>();
                if items.is_empty() {
                    items.push("<div>• differs from what we would generate</div>".to_string());
                } else if report.differences.len() > 5 {
                    items.push(format!(
                        "<div>+{} more difference(s)</div>",
                        report.differences.len() - 5
                    ));
                }
                format!(
                    r#"<span class="badge error">Drifted</span><div class="muted" style="font-size: 11px;">{}</div>"#,
                    items.join("")
                )
            }
            ConfigDriftStatus::Missing => {
                r#"<span class="badge stopped">Not written yet</span><div class="muted" style="font-size: 11px;">it will be written on the next start</div>"#.to_string()
            }
        },
        Err(error) => format!(
            r#"<span class="badge">Cannot check</span><div class="muted" style="font-size: 11px;">{}</div>"#,
            html::escape(error)
        ),
    }
}

/// The directory a node owns inside the workspace — the same layout the
/// lifecycle pipeline and the supervisor use.
fn node_work_dir(state: &WebState, node: &NodeConfig) -> anyhow::Result<PathBuf> {
    node_workspace_path(state.workspace_child_dir("nodes"), &node.id)
}

fn render_body(state: &WebState, nodes: &[NodeConfig], focused_query: &str) -> String {
    // Three crumbs, two of which linked to the page they were on, none of
    // which was the word "Configuration" that the operator clicked to get here.
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Configuration", "")]);
    let head = html::page_head(
        "Configuration · Node Files",
        "Managed node runtime parameters, configuration drift verification, and deterministic workspace exports.",
        r#"<a class="btn" href="/operations">Operations</a> <a class="btn" href="/api/fleet/iac?format=compose" download="docker-compose.yml">🐳 Docker Compose</a>"#,
    );

    if nodes.is_empty() {
        return format!(
            "{breadcrumb}\n{head}\n{}",
            html::empty_state(
                "No instances registered",
                "Register a node instance to give this workspace a runtime configuration to manage.",
                r#"<a class="btn primary" href="/nodes/new">Launch an instance</a>"#,
            )
        );
    }
    let rows = match collect_rows(state, nodes) {
        Ok(rows) => rows,
        Err(error) => return html::note(&format!("failed to load plugin state: {error}")),
    };
    let in_sync = rows
        .iter()
        .filter(|row| {
            row.drift
                .as_ref()
                .is_ok_and(|report| report.status.is_in_sync())
        })
        .count();
    let drifted = rows
        .iter()
        .filter(|row| {
            row.drift
                .as_ref()
                .is_ok_and(|report| report.status == ConfigDriftStatus::Drifted)
        })
        .count();
    let unknown = rows.len() - in_sync - drifted;
    let focused_node = if focused_query.is_empty() {
        None
    } else {
        nodes
            .iter()
            .find(|node| node.id == focused_query || node.name == focused_query)
    };
    let focused_missing = !focused_query.is_empty() && focused_node.is_none();
    let node_problem = if focused_missing {
        html::notice(
            "warn",
            &format!(
                "No instance named {focused_query} is registered in this workspace. It may have been deleted, or the link may be out of date, so no configuration row is shown."
            ),
        )
    } else {
        String::new()
    };
    let visible_rows: Vec<&ConfigRow> = if let Some(target) = focused_node {
        rows.iter().filter(|row| row.node.id == target.id).collect()
    } else if focused_missing {
        Vec::new()
    } else {
        rows.iter().collect()
    };
    let node_banner = focused_node.map_or_else(String::new, |node| {
        format!(
            r#"<div class="notice info" style="margin-top: 12px;">Showing configuration for <strong>{}</strong> — <a href="/nodes/{}">View node</a> · <a href="/config">Show all nodes</a></div>"#,
            html::escape(&node.name),
            html::urlencoding_lite(&node.id),
        )
    });
    let batch_reconcile = if drifted > 0 {
        html::pending_control_form(
            "/config/reconcile-all",
            &[],
            "Reconcile all drifted",
            "Rewriting drifted configs…",
        )
    } else {
        String::new()
    };
    format!(
        r#"{breadcrumb}
{head}
{tiles}
{node_banner}
{node_problem}
<div class="section-head" style="margin-top: 20px;">
    <h2>Managed configuration</h2>
    <span class="muted" style="font-size: 12px;">Each file is hashed against what this workspace would generate now.</span>
</div>
{table}
<div class="panel" style="margin-top: 24px; padding: 18px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 8px;">
    <h3 style="margin-top: 0;">Workspace Configuration Synchronization</h3>
    {export_note}
    <div style="margin-top: 12px; display: flex; gap: 10px; flex-wrap: wrap;">
        {export_form}
        {batch_reconcile}
    </div>
</div>"#,
        breadcrumb = breadcrumb,
        head = head,
        // "KMS Encryption: AWS-KMS (active)" asserted encryption that does not
        // exist: there is no AWS SDK in this project and no encryption anywhere
        // under src/config/. The files *are* written 0600, which is a real and
        // different guarantee — and one worth stating, because the generated
        // configs embed plaintext wallet unlock passwords.
        tiles = html::cards(&[
            ("Nodes", rows.len().to_string()),
            ("Match what we would generate", in_sync.to_string()),
            ("Drifted", drifted.to_string()),
            ("Not checked", unknown.to_string()),
        ]),
        table = html::table(
            &[
                "Config file",
                "Client",
                "Network",
                "Storage",
                "Ports (P2P / RPC)",
                "Sidecars",
                "Matches what we would generate",
                "",
            ],
            &visible_rows.iter().map(|row| config_row(row)).collect::<Vec<_>>(),
        ),
        export_note = html::note(
            "Export writes every node runtime config plus report files — the same artifact --export-node-configs produces. Each file is the one a launch writes, so a signing node's file carries its wallet unlock password: the directory is written owner-only and should be kept as private as a node directory.",
        ),
        export_form = html::pending_control_form(
            "/config/export",
            &[],
            "Export workspace configs",
            "Writing every config…",
        ),
    )
}

fn config_row(row: &ConfigRow) -> String {
    let enabled = row
        .plugins
        .iter()
        .filter(|plugin| plugin.enabled)
        .map(|plugin| format!(r#"<span class="badge">{}</span>"#, plugin.plugin_id))
        .collect::<Vec<_>>()
        .join(" ");
    let sync_badge = drift_badge(row);
    // Seeing that a file has drifted and having no way to put it back is half a
    // feature. `ConfigReconciler` keeps a timestamped copy of whatever was
    // there before it writes.
    let action = match row.drift.as_ref().map(|report| report.status) {
        Ok(ConfigDriftStatus::Drifted) => format!(
            r#"<form method="post" action="/nodes/{id}/config/reconcile" style="display:inline;"><button type="submit" class="btn small" title="Rewrite this file from what NeoNexus would generate, keeping a copy of the current one">Put it back</button>{pending}</form>"#,
            id = html::urlencoding_lite(&row.node.id),
            // The reconciler writes the file and checksums what it replaced.
            pending = html::pending_marker("Rewriting…"),
        ),
        Ok(ConfigDriftStatus::Missing) => format!(
            r#"<form method="post" action="/nodes/{id}/config/reconcile" style="display:inline;"><button type="submit" class="btn small" title="Write the initial managed configuration to disk now">Write config</button>{pending}</form>"#,
            id = html::urlencoding_lite(&row.node.id),
            pending = html::pending_marker("Writing…"),
        ),
        _ => String::new(),
    };
    // The cell led with an invented `/neo/fleet/{name}/config.json` parameter
    // path that exists nowhere in this product — not a route, not an API field,
    // not a file. The managed path is the only identifier this workspace has.
    let param_key = format!(
        r#"<div class="mono" style="font-weight: 600;">{path}</div><div class="muted" style="font-size: 11px;">{name}</div>"#,
        name = html::escape(&row.node.name),
        path = html::escape(&row.managed_path.display().to_string()),
    );
    html::row(&[
        html::raw_cell(&param_key),
        html::raw_cell(&format!(
            r#"<span class="badge">{}</span>"#,
            html::escape(&row.node.node_type.to_string())
        )),
        html::raw_cell(&format!(
            r#"<span class="badge">{}</span>"#,
            html::escape(&row.node.network.to_string())
        )),
        html::raw_cell(&format!(
            r#"<span class="badge">{}</span>"#,
            html::escape(&row.node.storage_engine.to_string())
        )),
        html::raw_cell(&format!(
            r#"<span class="mono">:{}</span> <span class="muted">/</span> <span class="mono">:{}</span>"#,
            row.node.p2p_port, row.node.rpc_port
        )),
        html::raw_cell(if enabled.is_empty() {
            r#"<span class="muted" style="font-size: 12px;">none</span>"#
        } else {
            &enabled
        }),
        html::raw_cell(&sync_badge),
        html::raw_cell(&action),
    ])
}

pub async fn export_all(State(state): State<WebState>) -> Response {
    crate::web::control::blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let nodes = state.workspace.list_nodes()?;
            let rows = collect_rows(&state, &nodes)?;
            let paired = rows
                .iter()
                .map(|row| (row.node.clone(), row.plugins.clone()))
                .collect::<Vec<_>>();
            let output = state.workspace_child_dir("export").join("configs");
            let engine = state.engine_state();
            let signer_registry = engine.signer_registry();
            let export = WorkspaceConfigExporter::write(
                &output,
                &engine.repository,
                Some(&signer_registry),
                &paired,
                env!("CARGO_PKG_VERSION"),
            )?;
            let mut message = format!(
                "exported {} node configs ({} files) to {}",
                export.report.node_count,
                export.report.exported_file_count,
                export.output_dir.display()
            );
            if let Err(error) = state.commands.record_event(NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::ConfigExported,
                severity: EventSeverity::Info,
                message: message.clone(),
            }) {
                log::warn!("config export was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
            Ok(message)
        })();
        let flash = match outcome {
            Ok(message) => html::Flash::ok(message),
            Err(error) => html::Flash::danger(format!("export failed: {error}")),
        };
        Redirect::to(&flash.redirect("/config")).into_response()
    })
    .await
}
