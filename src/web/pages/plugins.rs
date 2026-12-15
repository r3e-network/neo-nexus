//! Plugins: the capabilities a node's runtime can load, and which of them this
//! node has switched on. The catalogue comes from `PluginCatalog::for_node_type`,
//! so a neo-go node is never offered a NeoFS plugin, and toggling writes through
//! the same `set_plugin_enabled` the readiness evaluation reads back.

use axum::{
    extract::{Form, Path, Query, RawQuery, State},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;

use crate::{
    catalog::{PluginCatalog, PluginDefinition, PluginId, PluginState},
    core::operations::{format_bytes, EventKind, EventSeverity, NewRuntimeEvent},
    plugins::{
        ensure_plugin_installable, ensure_plugin_removable, ensure_plugin_toggle_supported,
        plugin_support_guidance, plugin_toggle_changes_launch, PluginPackageManager,
    },
    types::{node_workspace_path, NodeConfig, NodeType, NodeTypeTraits},
};

use super::super::{html, jobs::JobStatus, plugin_ops, WebState};

/// The workspace child that holds each node's managed working directory, the
/// same `nodes/<id>` convention the installer uses.
const NODES_DIR: &str = "nodes";

#[derive(Default, Deserialize)]
pub struct PluginQuery {
    #[serde(default)]
    node: String,
}

pub async fn plugins(
    State(state): State<WebState>,
    RawQuery(raw): RawQuery,
    Query(params): Query<PluginQuery>,
) -> Response {
    let body = match state.workspace.list_nodes() {
        Ok(nodes) => render_body(&state, &nodes, &params.node),
        Err(error) => html::note(&format!("failed to load nodes: {error}")),
    };
    Html(html::layout(
        "Plugins",
        "plugins",
        html::flash(raw.as_deref()),
        &body,
    ))
    .into_response()
}

/// Back to the plugins page for the node the operator was working on.
fn plugins_flash(node_id: &str, flash: html::Flash) -> Response {
    let mut target = flash.redirect("/plugins");
    if !node_id.trim().is_empty() {
        target.push_str(&format!("&node={}", html::urlencoding_lite(node_id)));
    }
    Redirect::to(&target).into_response()
}

/// The package this control is about, resolved from the URL.
///
/// The plugin id is parsed against the catalogue rather than used as a path
/// component, so a URL cannot name a directory outside the node's `Plugins`
/// tree.
fn removal_target(
    state: &WebState,
    node_id: &str,
    plugin_id: &str,
) -> Result<(NodeConfig, PluginId), html::Flash> {
    let parsed: PluginId = plugin_id
        .parse()
        .map_err(|_| html::Flash::danger(format!("{plugin_id} is not a plugin")))?;
    let node = state
        .workspace
        .list_nodes()
        .map_err(|error| html::Flash::danger(format!("failed to load nodes: {error}")))?
        .into_iter()
        .find(|node| node.id == node_id)
        .ok_or_else(|| html::Flash::danger(format!("node {node_id} was not found")))?;
    Ok((node, parsed))
}

/// What the removal confirmation page says about the package directory now.
///
/// Only NotFound says the directory is absent. A stat that failed for any other
/// reason — a parent that is not a directory, a permission refusal — does not
/// say the package is gone, and this page used to render it as one that is
/// not there.
fn package_presence_label(metadata: std::io::Result<std::fs::Metadata>) -> String {
    match metadata {
        Ok(_) => "yes".to_string(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            "no — the removal will be refused rather than reported as done".to_string()
        }
        Err(error) => {
            format!("could not be read ({error}); whether the directory is there is unknown")
        }
    }
}

/// GET /plugins/{node_id}/packages/{plugin_id}/remove — the confirmation step.
///
/// Removing a package deletes a directory, and there was no way to do it at
/// all: turning a plugin off only takes it out of the launch configuration, so
/// a package installed by mistake stayed on the node's disk for good.
pub async fn remove_package_form(
    State(state): State<WebState>,
    Path((node_id, plugin_id)): Path<(String, String)>,
) -> Response {
    let (node, plugin_id) = match removal_target(&state, &node_id, &plugin_id) {
        Ok(target) => target,
        Err(flash) => return plugins_flash(&node_id, flash),
    };
    let record = match state.workspace.list_plugin_installations(&node.id) {
        Ok(list) => list
            .into_iter()
            .find(|installation| installation.plugin_id == plugin_id),
        Err(error) => {
            return plugins_flash(
                &node_id,
                html::Flash::danger(format!(
                    "installed plugin packages could not be read: {error}"
                )),
            )
        }
    };
    let enabled = match state.workspace.list_plugin_states(&node.id) {
        Ok(states) => states
            .iter()
            .any(|state| state.plugin_id == plugin_id && state.enabled),
        Err(error) => {
            return plugins_flash(
                &node_id,
                html::Flash::danger(format!("plugin state could not be read: {error}")),
            )
        }
    };
    let path = match node_workspace_path(state.workspace_child_dir(NODES_DIR), &node.id) {
        Ok(dir) => dir.join("Plugins").join(plugin_id.to_string()),
        Err(error) => {
            return plugins_flash(
                &node_id,
                html::Flash::danger(format!("node workspace path is not usable: {error}")),
            )
        }
    };
    let present = package_presence_label(std::fs::symlink_metadata(&path));

    // Two refusals, each with the way out stated on the page rather than in a
    // flash the operator may never see.
    let blocker = if let Err(error) = ensure_plugin_removable(&node) {
        Some(error.to_string())
    } else if enabled {
        Some(format!(
            "{plugin_id} is still in this node's launch configuration. Removing the package would \
             leave an entry the client cannot load; take it out of the launch configuration on \
             the Plugins page first, then remove the package."
        ))
    } else {
        None
    };

    let detail = format!(
        "This deletes {} and everything in it. It cannot be undone from the console: the package \
         has to be uploaded again. The launch configuration is not changed, the uploaded archive \
         is not touched, and nothing else in the node's directory is removed.",
        path.display()
    );
    let record_text = record.as_ref().map_or_else(
        || "no installation record — the directory is still deleted if it is there".to_string(),
        |record| {
            format!(
                "{} · sha256 {} · {} file(s) · installed {}",
                format_bytes(record.package_bytes),
                record.sha256.chars().take(12).collect::<String>(),
                record.installed_files,
                super::super::time::time_cell(Some(record.installed_at_unix)),
            )
        },
    );
    let form = blocker.as_ref().map_or_else(
        || {
            format!(
                r#"<form method="post" action="/plugins/{}/packages/{}/remove">
<div class="form-actions">
<button class="danger" type="submit">Delete this package</button>
<a class="btn" href="/plugins?node={}">Cancel</a>
</div>
</form>"#,
                html::urlencoding_lite(&node.id),
                html::urlencoding_lite(&plugin_id.to_string()),
                html::urlencoding_lite(&node.id),
            )
        },
        |reason| {
            format!(
                "{}{}",
                html::notice("warn", reason),
                r#"<div class="form-actions"><a class="btn" href="/plugins?node=__NODE__">Back to Plugins</a></div>"#
                    .replace("__NODE__", &html::urlencoding_lite(&node.id)),
            )
        },
    );
    let body = format!(
        r#"{breadcrumb}
{head}
{detail}
<dl class="token-meta" style="display: grid; grid-template-columns: 160px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Node</dt>
    <dd>{node}</dd>
    <dt class="muted">Plugin</dt>
    <dd>{plugin}</dd>
    <dt class="muted">Directory</dt>
    <dd class="mono">{path}</dd>
    <dt class="muted">On disk now</dt>
    <dd>{present}</dd>
    <dt class="muted">Record</dt>
    <dd>{record}</dd>
</dl>
{form}"#,
        breadcrumb = html::breadcrumb(&[
            ("NeoNexus", "/"),
            ("Plugins", "/plugins"),
            ("Remove package", ""),
        ]),
        head = html::page_head(
            &format!("Remove the {plugin_id} package from {}?", node.name),
            "This deletes the package directory. It cannot be undone.",
            "",
        ),
        detail = html::notice("danger", &detail),
        node = html::escape(&node.name),
        plugin = html::escape(&plugin_id.to_string()),
        path = html::escape(&path.display().to_string()),
        present = html::escape(&present),
        record = html::escape(&record_text),
        form = form,
    );
    Html(html::layout(
        "Remove plugin package",
        "plugins",
        html::Flash::default(),
        &body,
    ))
    .into_response()
}

/// POST /plugins/{node_id}/packages/{plugin_id}/remove — delete the package.
pub async fn remove_package(
    State(state): State<WebState>,
    Path((node_id, plugin_id)): Path<(String, String)>,
) -> Response {
    let (node, plugin_id) = match removal_target(&state, &node_id, &plugin_id) {
        Ok(target) => target,
        Err(flash) => return plugins_flash(&node_id, flash),
    };
    // An install writes into the same tree, so a removal must not race it.
    if state
        .jobs
        .recent()
        .into_iter()
        .any(|job| job.lane == plugin_ops::LANE && job.status == JobStatus::Running)
    {
        return plugins_flash(
            &node_id,
            html::Flash::danger("not removed: a plugin install is still running"),
        );
    }
    if let Err(error) = ensure_plugin_removable(&node) {
        return plugins_flash(
            &node_id,
            html::Flash::danger(format!("not removed: {error}")),
        );
    }
    match state.workspace.list_plugin_states(&node.id) {
        Ok(states) => {
            if states
                .iter()
                .any(|state| state.plugin_id == plugin_id && state.enabled)
            {
                return plugins_flash(
                    &node_id,
                    html::Flash::danger(format!(
                        "not removed: {plugin_id} is still in this node's launch configuration. \
                         Take it out of the launch configuration first."
                    )),
                );
            }
        }
        Err(error) => {
            return plugins_flash(
                &node_id,
                html::Flash::danger(format!(
                    "not removed: plugin state could not be read: {error}"
                )),
            )
        }
    }
    let work_dir = match node_workspace_path(state.workspace_child_dir(NODES_DIR), &node.id) {
        Ok(dir) => dir,
        Err(error) => {
            return plugins_flash(
                &node_id,
                html::Flash::danger(format!("not removed: {error}")),
            )
        }
    };
    let managed_source = match state.workspace.list_plugin_installations(&node.id) {
        Ok(rows) => rows
            .into_iter()
            .find(|row| row.plugin_id == plugin_id)
            .map(|row| row.source_path),
        Err(error) => {
            return plugins_flash(
                &node_id,
                html::Flash::danger(format!(
                    "not removed: plugin installation record could not be read: {error}"
                )),
            )
        }
    };
    let removal = match PluginPackageManager::remove(&node, plugin_id, &work_dir) {
        Ok(removal) => removal,
        Err(error) => {
            return plugins_flash(
                &node_id,
                html::Flash::danger(format!("not removed: {error:#}")),
            )
        }
    };
    let mut message = format!(
        "removed the {plugin_id} package from {} — {} file(s), {}",
        node.name,
        removal.files,
        format_bytes(removal.bytes)
    );
    // The files are already gone. A record that cannot be deleted is reported
    // as exactly that, not as a removal that never happened.
    match state
        .commands
        .delete_plugin_installation(&node.id, &plugin_id.to_string())
    {
        Ok(_) => {
            if let Some(source) = managed_source {
                if let Some(warning) = plugin_ops::remove_managed_upload(&state, &source) {
                    message.push_str(&format!(" — {warning}"));
                }
            }
            if let Err(error) = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::PluginPackageRemoved,
                severity: EventSeverity::Info,
                message: message.clone(),
            }) {
                log::warn!("plugin package removal was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
            plugins_flash(&node_id, html::Flash::ok(message))
        }
        Err(error) => plugins_flash(
            &node_id,
            html::Flash::danger(format!(
                "the package was deleted from disk, but its installation record could not be \
                 removed: {error}"
            )),
        ),
    }
}

fn render_body(state: &WebState, nodes: &[NodeConfig], wanted: &str) -> String {
    let Some(node) = pick_node(nodes, wanted) else {
        if !wanted.trim().is_empty() {
            return format!(
                "<h1>Plugins</h1>\n<nav class=\"actions\" aria-label=\"Select a node for plugin management\">{picker}</nav>\n{}",
                html::notice(
                    "warn",
                    &format!(
                        "No instance named {} is registered in this workspace. It may have been deleted, or the link may be out of date. Nothing was selected for you: choose an instance above.",
                        wanted.trim()
                    )
                ),
                picker = node_picker(nodes, None),
            );
        }
        return format!(
            "<h1>Plugins</h1>\n{}",
            html::empty_state(
                "No instances registered",
                "Register a node instance to enable the plugins its runtime supports.",
                r#"<a class="btn primary" href="/nodes/new">Launch an instance</a>"#,
            )
        );
    };

    let catalog = PluginCatalog;
    let applicable = catalog.for_node_type(node.node_type);
    let enabled = match state.workspace.list_plugin_states(&node.id) {
        Ok(states) => states,
        Err(error) => return html::note(&format!("failed to load plugin state: {error}")),
    };
    // A package list that could not be read says nothing about which packages
    // are present, so it must not render as "none" beside a live toggle.
    let installed_pkgs = match state.workspace.list_plugin_installations(&node.id) {
        Ok(pkgs) => pkgs,
        Err(error) => {
            return html::note(&format!(
                "failed to load installed plugin packages: {error}"
            ))
        }
    };
    let rows = applicable
        .iter()
        .map(|definition| {
            let toggles = plugin_toggle_changes_launch(node.node_type, definition.id);
            let is_enabled = entry_is_on(node, definition.id, &enabled);
            let pkg_cell = installed_pkgs
                .iter()
                .find(|pkg| pkg.plugin_id == definition.id)
                .map_or_else(
                    || r#"<span class="muted">none</span>"#.to_string(),
                    |pkg| {
                        let short: String = pkg.sha256.chars().take(10).collect();
                        let remove = format!(
                            r#"<a class="btn small danger" href="/plugins/{}/packages/{}/remove">Remove package</a>"#,
                            html::urlencoding_lite(&node.id),
                            html::urlencoding_lite(&pkg.plugin_id.to_string()),
                        );
                        let files = pkg.files_state();
                        let badge = if files.is_installed() {
                            r#"<span class="badge running">installed</span>"#.to_string()
                        } else {
                            format!(
                                r#"<span class="badge stopped">record only — {}</span>"#,
                                html::escape(&files.label())
                            )
                        };
                        format!(
                            r#"{badge} <span class="mono muted" style="font-size:11px;">{} ({short})</span> {remove}"#,
                            format_bytes(pkg.package_bytes),
                        )
                    },
                );
            html::row(&[
                html::cell(definition.name),
                html::cell(&definition.category.to_string()),
                html::cell(definition.description),
                html::cell(if definition.requires_restart {
                    "restart required"
                } else {
                    "see runtime documentation"
                }),
                html::raw_cell(&pkg_cell),
                html::raw_cell(&if toggles {
                    state_badge(is_enabled)
                } else {
                    port_badge(node)
                }),
                html::raw_cell(&if toggles {
                    toggle_form(node, definition.id, is_enabled)
                } else {
                    no_switch_cell(node)
                }),
            ])
        })
        .collect::<Vec<_>>();

    format!(
        r#"<h1>Plugins</h1>
<nav class="actions" aria-label="Select a node for plugin management">{picker}</nav>
<h2>Runtime compatibility</h2>
{compatibility}
{tiles}
<h2>Launch configuration</h2>
{configuration_note}
{table}
{install}
{jobs}"#,
        picker = node_picker(nodes, Some(node)),
        compatibility = html::notice(
            if node.node_type.supports_plugins() {
                "ok"
            } else {
                "warn"
            },
            plugin_support_guidance(node.node_type),
        ),
        tiles = html::cards(&[
            ("Node", node.name.clone()),
            ("Runtime", node.node_type.to_string()),
            ("Configurable entries", applicable.len().to_string()),
            (
                "Configured enabled",
                applicable
                    .iter()
                    .filter(|definition| entry_is_on(node, definition.id, &enabled))
                    .count()
                    .to_string(),
            ),
        ]),
        configuration_note = if node.status.is_active() || node.pid.is_some() {
            // One stop control above the table rather than a dead-end tooltip on
            // every disabled row.
            super::nodes::stop_first(
                node,
                "These controls save launch configuration, not live runtime state. The node has already read its configuration, so the controls stay disabled until it is stopped; start it again to apply the change.",
            )
        } else {
            html::note(
                "These controls save launch configuration, not live runtime state. Start the node again to apply a change. Being in the launch configuration does not confirm that a package is installed or loaded — and taking a plugin out of it does not remove an installed package: neo-cli loads a plugin whose assembly directory is present, so the package stays on disk.",
            )
        },
        table = if rows.is_empty() {
            html::empty_state(
                "No configurable plugins",
                "This runtime has no plugin entries in the managed catalog, so there is nothing \
                 to enable here.",
                "",
            )
        } else {
            html::table(
                &[
                    "Capability",
                    "Category",
                    "Purpose",
                    "Applies",
                    "Package",
                    "Configuration",
                    "Control",
                ],
                &rows,
            )
        },
        install = install_form(node, &applicable),
        jobs = job_panel(state, node),
    )
}

/// The upload form that installs a plugin package onto the selected node.
///
/// Plugin packages are a neo-cli capability, so for any other runtime the form
/// is replaced by a plain note rather than offering an action that can only
/// fail. The node is fixed to the one the page is showing, and the plugin choice
/// is confined to the catalogue entries that node's runtime can actually load.
fn install_form(node: &NodeConfig, applicable: &[&PluginDefinition]) -> String {
    if let Err(error) = ensure_plugin_installable(node) {
        return format!(
            "<h2>Install a package</h2>\n{}\n{}",
            support_badge(node.node_type),
            html::notice("warn", &error.to_string()),
        );
    }
    let options = applicable
        .iter()
        .map(|definition| {
            format!(
                r#"<option value="{}">{}</option>"#,
                html::escape(&definition.id.to_string()),
                html::escape(definition.name),
            )
        })
        .collect::<String>();
    format!(
        r#"<h2>Install a package</h2>
{support}
<p class="muted">Upload a C# DLL ZIP package. NeoNexus checks it against the SHA-256 digest you supply; it does not verify a publisher signature. Installation writes files only; save the required configuration and start the node to load them. Managed entries require restart.</p>
<form class="filters" method="post" action="/plugins/install" enctype="multipart/form-data">
<input type="hidden" name="node_id" value="{node_id}">
<label class="field"><span>Plugin</span><select name="plugin_id">{options}</select></label>
<label class="field"><span>Label</span><input name="label" required></label>
<label class="field"><span>Package (.zip)</span><input type="file" name="package" accept=".zip" required></label>
<label class="field"><span>Expected SHA-256</span><input name="expected_sha256" class="mono" required></label>
<button type="submit">Install plugin</button>
</form>"#,
        support = support_badge(node.node_type),
        node_id = html::escape(&node.id),
        options = options,
    )
}

fn support_badge(node_type: NodeType) -> String {
    let (class, label) = if node_type.supports_plugins() {
        ("badge running", "✅ Plugin packages supported")
    } else {
        ("badge event-warning", "⚠️ Plugin packages not supported")
    };
    format!(r#"<span class="{class}">{label}</span>"#)
}

fn job_panel(state: &WebState, node: &NodeConfig) -> String {
    let rows = state
        .jobs
        .recent()
        .iter()
        .filter(|job| job.lane == plugin_ops::LANE)
        .take(5)
        .map(|job| {
            let class = match job.status {
                JobStatus::Running => "badge starting",
                JobStatus::Succeeded => "badge running",
                JobStatus::Failed => "badge error",
            };
            html::row(&[
                html::raw_cell(&format!(
                    r#"<span class="{class}">{}</span>"#,
                    html::escape(job.status.label()),
                )),
                html::cell(&job.description),
                html::cell(&job.detail),
            ])
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return String::new();
    }
    format!(
        r#"<h2>Recent package jobs (workspace)</h2><p class="muted">Started means queued, not installed or loaded. Refresh to see the final result.</p>{}<a class="btn small" href="/plugins?node={}">Refresh package status</a>"#,
        html::table(&["State", "Work", "Result"], &rows),
        html::urlencoding_lite(&node.id),
    )
}

fn state_badge(enabled: bool) -> String {
    let class = if enabled {
        "badge running"
    } else {
        "badge stopped"
    };
    format!(
        r#"<span class="{class}">{}</span>"#,
        if enabled {
            "in launch configuration"
        } else {
            "not in launch configuration"
        }
    )
}

/// Whether this entry is on for the node as it will be launched.
///
/// An entry the runtime decides itself is answered by the setting that decides
/// it, not by a stored row that nothing reads.
fn entry_is_on(node: &NodeConfig, plugin_id: PluginId, states: &[PluginState]) -> bool {
    if !plugin_toggle_changes_launch(node.node_type, plugin_id) {
        return node.rpc_port > 0;
    }
    states
        .iter()
        .any(|state| state.plugin_id == plugin_id && state.enabled)
}

/// The state of a capability the runtime decides itself.
fn port_badge(node: &NodeConfig) -> String {
    if node.rpc_port > 0 {
        format!(
            r#"<span class="badge running">served on port {}</span>"#,
            node.rpc_port
        )
    } else {
        r#"<span class="badge stopped">off: no RPC port</span>"#.to_string()
    }
}

/// The control for a capability that has no switch, naming the setting that
/// does decide it.
fn no_switch_cell(node: &NodeConfig) -> String {
    format!(
        r#"<span class="muted">No switch: {} serves JSON-RPC whenever it has an RPC port.</span> <a class="btn small" href="/nodes/{}/edit">Change the RPC port</a>"#,
        html::escape(&node.node_type.to_string()),
        html::urlencoding_lite(&node.id),
    )
}
fn toggle_form(node: &NodeConfig, plugin_id: PluginId, enabled: bool) -> String {
    let label = if enabled { "Disable" } else { "Enable" };
    if node.status.is_active() || node.pid.is_some() {
        // The reason, and the control that resolves it, are stated once above
        // the table rather than repeated into every row's tooltip.
        return format!(
            r#"<button type="button" disabled title="{} is running">{}</button>"#,
            html::escape(&node.name),
            html::escape(label),
        );
    }
    // Turning a plugin off removes a capability from the instance; turning it
    // on restores one. Only the first is a thing that can go wrong.
    let action = format!("/plugins/{}/toggle", html::urlencoding_lite(&node.id));
    let plugin = plugin_id.to_string();
    let intent = if enabled { "false" } else { "true" };
    let fields = [("plugin", plugin.as_str()), ("enable", intent)];
    if enabled {
        html::danger_control_form(&action, &fields, label)
    } else {
        html::control_form(&action, &fields, label)
    }
}

fn node_picker(nodes: &[NodeConfig], selected: Option<&NodeConfig>) -> String {
    nodes
        .iter()
        .map(|node| {
            let current = if selected.is_some_and(|chosen| chosen.id == node.id) {
                " primary"
            } else {
                ""
            };
            format!(
                r#"<a class="btn{current}" href="/plugins?node={}">{} · {} {}</a>"#,
                html::urlencoding_lite(&node.id),
                html::escape(&node.name),
                html::escape(&node.node_type.to_string()),
                support_badge(node.node_type),
            )
        })
        .collect()
}

/// The node this page is about.
///
/// An empty parameter means no choice has been made yet, so the first
/// instance is a reasonable default. A parameter that names nothing is a
/// different case — a stale bookmark, or a link to an instance that has
/// since been deleted — and substituting another instance there shows its
/// plugin toggles under a URL that names the first one, where a click lands
/// on the wrong node. Nothing is selected on the operator's behalf.
fn pick_node<'a>(nodes: &'a [NodeConfig], wanted: &str) -> Option<&'a NodeConfig> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return nodes.first();
    }
    nodes
        .iter()
        .find(|node| node.name == wanted || node.id == wanted)
}

#[derive(Deserialize)]
pub struct ToggleForm {
    #[serde(default)]
    plugin: String,
    /// What the button asked for: `true` puts the plugin in the node's launch
    /// configuration, `false` takes it out. The page states it, so the handler
    /// can refuse anything that does not.
    #[serde(default)]
    enable: String,
    #[serde(default)]
    return_to: String,
}

fn sanitize_toggle_redirect(id: &str, return_to: &str, flash: &html::Flash) -> String {
    let enc_id = html::urlencoding_lite(id);
    let node_tab = format!("/nodes/{enc_id}?tab=tab-storage");
    let node_plain = format!("/nodes/{enc_id}");
    match return_to.trim() {
        value if value == node_tab => format!("{node_tab}&{}", flash.query()),
        value if value == node_plain => flash.redirect(&node_plain),
        _ => format!("/plugins?node={enc_id}&{}", flash.query()),
    }
}

/// Toggling is a plain post so it works without JavaScript. The state the
/// button asks for travels with the form, and the plugin must be one this
/// node's runtime can actually load.
pub async fn toggle(
    State(state): State<WebState>,
    Path(id): Path<String>,
    Form(input): Form<ToggleForm>,
) -> Response {
    let outcome = (|| -> anyhow::Result<String> {
        let node = state
            .workspace
            .list_nodes()?
            .into_iter()
            .find(|node| node.id == id)
            .ok_or_else(|| anyhow::anyhow!("node {id} was not found"))?;
        if node.status.is_active() || node.pid.is_some() {
            anyhow::bail!(
                "stop {} and confirm its process exited before changing plugins",
                node.name
            );
        }
        let plugin: PluginId = input
            .plugin
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("{} is not a plugin", input.plugin))?;
        ensure_plugin_toggle_supported(node.node_type, plugin)?;
        // A control that negates whatever the workspace happens to hold means a
        // double click, a stale tab or a replayed form undoes the change it was
        // meant to make — under a success banner, with nothing in the journal
        // saying so. Enabling a governance plugin is an on-chain commitment, so
        // the record of what the operator asked for matters more here than for
        // most controls.
        let wanted = match input.enable.trim().to_ascii_lowercase().as_str() {
            "yes" | "1" | "true" | "on" => true,
            "no" | "0" | "false" | "off" => false,
            _ => anyhow::bail!(
                "This control was submitted without saying what it should do. Use the button on the plugins page."
            ),
        };
        let currently_enabled = state
            .workspace
            .list_plugin_states(&node.id)?
            .into_iter()
            .any(|record| record.plugin_id == plugin && record.enabled);
        if wanted == currently_enabled {
            return Ok(format!(
                "{} is already {} in the launch configuration for {}",
                plugin,
                if wanted { "enabled" } else { "disabled" },
                node.name
            ));
        }
        state
            .commands
            .set_plugin_enabled(&node.id, plugin, wanted)?;
        let mut message = format!(
            "{} {} in launch configuration for {}; takes effect on the next launch, not a live plugin load. An installed package stays on disk: neo-cli loads a plugin whose assembly directory is present, so turning one off does not remove it.",
            plugin,
            if wanted { "enabled" } else { "disabled" },
            node.name
        );
        // Enabling a governance plugin is an on-chain commitment, so the record
        // of who flipped it matters more here than for most toggles.
        if let Err(error) = state.commands.record_event(NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind: EventKind::PluginUpdated,
            severity: EventSeverity::Info,
            message: message.clone(),
        }) {
            log::warn!("plugin toggle was not journalled: {error}");
            message.push_str(&format!(
                " — the journal entry could not be recorded: {error}"
            ));
        }
        Ok(message)
    })();
    let flash = match outcome {
        Ok(message) => html::Flash::ok(message),
        Err(error) => html::Flash::danger(format!("not changed: {error}")),
    };
    Redirect::to(&sanitize_toggle_redirect(&id, &input.return_to, &flash)).into_response()
}

#[cfg(test)]
#[path = "../../../tests/unit/web/plugins.rs"]
mod tests;
