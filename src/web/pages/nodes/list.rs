//! Node list page, filtering, density handling, and inventory tables.

use axum::{
    extract::{Query, RawQuery, State},
    response::{Html, IntoResponse, Response},
};

use crate::{
    core::node::{NodeConfig, NodeInventoryFilter, NodeStatus},
    repository::NodeListInventory,
    types::NodeLabels,
    web::{assets::DensityMode, chain_state_view as chain_view, html, WebState},
};

/// What `data-node-role` says when a node has no recorded duty.
///
/// Both tables and the instance drawer emit this one value. They used to differ
/// — the comfortable table said "Node", the compact table and the drawer said
/// "No duty assigned" — so the drawer, which reads the attribute, described the
/// same node differently depending on a display setting. "Node" also reads as a
/// duty when the point is that there is none.
const NO_DUTY_ATTRIBUTE: &str = "No duty assigned";

#[derive(Default, serde::Deserialize)]
pub struct NodeListQuery {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub node_type: String,
    #[serde(default)]
    pub network: String,
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub q: String,
}

pub async fn node_list(
    State(state): State<WebState>,
    RawQuery(flash): RawQuery,
    Query(params): Query<NodeListQuery>,
) -> Response {
    crate::web::control::blocking_read(move || {
        let density = resolve_density(&state);
        let body = match state.workspace.node_list_inventory() {
            Ok(inventory) => list_body(&state, &inventory, &params, density),
            Err(error) => {
                // Publish the repository's table-level context, never a path or a
                // database error that could contain the original field value.
                let context = error.to_string();
                let message = if error
                    .chain()
                    .any(|e| e.to_string().ends_with("has an invalid signer binding"))
                {
                    "The signer leases could not be read. Check for an invalid signer binding."
                } else if context.starts_with("the ")
                    && context.ends_with(" could not be read")
                    && context
                        .bytes()
                        .all(|b| b.is_ascii_alphabetic() || b == b' ')
                {
                    &context
                } else {
                    "The node list is unavailable. Reload to try again."
                };
                html::note(message)
            }
        };
        Html(html::layout_with_density(
            "Nodes",
            "nodes",
            html::flash(flash.as_deref()),
            &body,
            density,
        ))
        .into_response()
    })
    .await
}

/// Resolve the stored UI density preference, falling back to comfortable when
/// it is unset or the settings read fails, so the list still renders.
pub fn resolve_density(state: &WebState) -> DensityMode {
    state
        .workspace
        .load_app_ui_density()
        .ok()
        .flatten()
        .as_deref()
        .map_or(DensityMode::DEFAULT, DensityMode::from_str)
}

fn list_body(
    state: &WebState,
    inventory: &NodeListInventory,
    params: &NodeListQuery,
    density: DensityMode,
) -> String {
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Nodes", "")]);
    let head = html::page_head(
        "Nodes",
        "Review process state, chain health and block indices.",
        &add_button(),
    );
    if inventory.nodes.is_empty() {
        return format!(
            "{breadcrumb}\n{head}\n{}",
            html::empty_state(
                "No instances yet",
                "Launch a node instance to give the workbench something to configure, launch and monitor.",
                &add_button(),
            )
        );
    }

    // A filter value this build cannot decode is not "every node". Leaving
    // it out filtered nothing while the URL claimed a filter, so the list
    // showed a full fleet under a filter it had silently ignored.
    let mut filter_problems = Vec::new();
    let status = match params.status.trim() {
        "" => None,
        raw => match status_filter(raw) {
            Some(status) => Some(status),
            None => {
                filter_problems.push(format!(
                    "The status filter '{}' is not one this build knows (running, starting, stopped, error), so no instance is listed.",
                    raw
                ));
                None
            }
        },
    };
    let wanted_type = match params.node_type.trim() {
        "" => None,
        raw => match raw.parse::<crate::types::NodeType>() {
            Ok(kind) => Some(kind),
            Err(_) => {
                filter_problems.push(format!(
                    "The client filter '{}' is not one this build knows (neo-cli, neo-go, neo-rs, neox-geth, neox-rs), so no instance is listed.",
                    raw
                ));
                None
            }
        },
    };
    let wanted_network = match params.network.trim() {
        "" => None,
        raw => match raw.parse::<crate::types::Network>() {
            Ok(network) => Some(network),
            Err(_) => {
                filter_problems.push(format!(
                    "The network filter '{}' is not one this build knows (mainnet, testnet, private), so no instance is listed.",
                    raw
                ));
                None
            }
        },
    };
    let all_roles = &inventory.roles;
    let all_labels = &inventory.labels;
    let role_query = params.role.trim();
    let role_known = role_query.is_empty()
        || crate::roles::NodeRole::ALL
            .iter()
            .any(|role| role.slug() == role_query || role.persist_key() == role_query);
    if !role_known {
        let known = crate::roles::NodeRole::ALL
            .iter()
            .map(|role| role.slug())
            .collect::<Vec<_>>()
            .join(", ");
        filter_problems.push(format!(
            "The role filter '{role_query}' is not one this build knows ({known}), so no instance is listed."
        ));
    }
    let environment_query = params.environment.trim();
    let owner_query = params.owner.trim();
    let tag_query = params.tag.trim();
    let match_labels =
        !environment_query.is_empty() || !owner_query.is_empty() || !tag_query.is_empty();
    let visible: Vec<_> = if filter_problems.is_empty() {
        NodeInventoryFilter::new(status, params.q.trim())
            .matching(&inventory.nodes)
            .filter(|node| wanted_type.is_none_or(|nt| node.node_type == nt))
            .filter(|node| wanted_network.is_none_or(|net| node.network == net))
            .filter(|node| {
                role_query.is_empty()
                    || all_roles
                        .get(&node.id)
                        .is_some_and(|r| r.slug() == role_query || r.persist_key() == role_query)
            })
            .filter(|node| {
                !match_labels
                    || all_labels.get(&node.id).map_or_else(
                        || NodeLabels::default().matches(environment_query, owner_query, tag_query),
                        |labels| labels.matches(environment_query, owner_query, tag_query),
                    )
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut environment_choices: Vec<&str> = all_labels
        .values()
        .map(|labels| labels.environment.as_str())
        .filter(|value| !value.is_empty())
        .collect();
    environment_choices.sort_by_key(|value| value.to_lowercase());
    environment_choices.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    if !environment_query.is_empty()
        && !environment_choices
            .iter()
            .any(|value| value.eq_ignore_ascii_case(environment_query))
    {
        environment_choices.push(environment_query);
    }
    let mut environment_options = vec![("", "All environments")];
    environment_options.extend(environment_choices.iter().map(|&value| (value, value)));
    let mut owner_choices: Vec<&str> = all_labels
        .values()
        .map(|labels| labels.owner.as_str())
        .filter(|value| !value.is_empty())
        .collect();
    owner_choices.sort_by_key(|value| value.to_lowercase());
    owner_choices.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    if !owner_query.is_empty()
        && !owner_choices
            .iter()
            .any(|value| value.eq_ignore_ascii_case(owner_query))
    {
        owner_choices.push(owner_query);
    }
    let mut owner_options = vec![("", "All owners")];
    owner_options.extend(owner_choices.iter().map(|&value| (value, value)));
    let filters = html::typed_filter_form(
        "/nodes",
        &[],
        &[
            html::FilterControl::Select {
                label: "Status",
                name: "status",
                selected: &params.status,
                options: &[
                    ("", "All statuses"),
                    ("running", "Running"),
                    ("starting", "Starting"),
                    ("stopped", "Stopped"),
                    ("error", "Error"),
                ],
            },
            html::FilterControl::Select {
                label: "Client",
                name: "node_type",
                selected: &params.node_type,
                options: &[
                    ("", "All clients"),
                    ("neo-cli", "neo-cli"),
                    ("neo-go", "neo-go"),
                    ("neo-rs", "neo-rs"),
                    ("neox-geth", "neox-geth"),
                    ("neox-rs", "neox-rs"),
                ],
            },
            html::FilterControl::Select {
                label: "Network",
                name: "network",
                selected: &params.network,
                options: &[
                    ("", "All networks"),
                    ("mainnet", "mainnet"),
                    ("testnet", "testnet"),
                    ("private", "private"),
                ],
            },
            html::FilterControl::Select {
                label: "Role",
                name: "role",
                selected: &params.role,
                options: &[
                    ("", "All roles"),
                    ("validator", "⚡ Validator"),
                    ("rpc-api", "🌐 RPC Gateway"),
                    ("auditor", "Execution auditor"),
                    ("state", "State"),
                    ("state-validator", "State validator"),
                    ("notary", "Notary"),
                    ("indexer", "📊 Indexer"),
                    ("oracle", "🔮 Oracle"),
                    ("observer", "👁️ Observer"),
                ],
            },
            html::FilterControl::Select {
                label: "Environment",
                name: "environment",
                selected: &params.environment,
                options: &environment_options,
            },
            html::FilterControl::Select {
                label: "Owner",
                name: "owner",
                selected: &params.owner,
                options: &owner_options,
            },
            html::FilterControl::Search {
                label: "Tag",
                name: "tag",
                value: &params.tag,
                placeholder: "Tag without #",
            },
            html::FilterControl::Search {
                label: "Search",
                name: "q",
                value: &params.q,
                placeholder: "Name, id, client, or network",
            },
        ],
    );
    let table = if visible.is_empty() {
        html::empty_state(
            "No matching instances",
            "No instance matches the current status, role or search filter.",
            r#"<a class="btn" href="/nodes">Clear the filters</a>"#,
        )
    } else if density == DensityMode::Compact {
        manager_table_compact(&visible, inventory)
    } else {
        manager_table(state, &visible, inventory)
    };
    let drawer = master_detail_drawer(&visible, inventory);
    let problems = if filter_problems.is_empty() {
        String::new()
    } else {
        format!("{}\n", html::notice("warn", &filter_problems.join(" ")))
    };
    let active = [
        &params.status,
        &params.role,
        &params.node_type,
        &params.network,
        &params.environment,
        &params.owner,
        &params.tag,
        &params.q,
    ]
    .iter()
    .any(|value| !value.trim().is_empty());
    let open = if active { " open" } else { "" };
    format!(
        r#"<div class="fleet-page">
{breadcrumb}
{head}
{problems}{}
<details class="fleet-tools"{open}><summary>Filter nodes</summary>{filters}</details>
{table}
{drawer}
</div>"#,
        status_tiles(inventory),
        table = table,
        drawer = drawer,
    )
}

fn master_detail_drawer(visible: &[&NodeConfig], inventory: &NodeListInventory) -> String {
    let first = match visible.first() {
        Some(node) => node,
        None => return String::new(),
    };
    let id = html::urlencoding_lite(&first.id);
    let role = inventory.roles.get(&first.id).copied();
    let role_label = role.map_or(NO_DUTY_ATTRIBUTE, crate::roles::NodeRole::label);
    let state_badge = html::status_badge(first.status.label());
    let signer = inventory.signer_bindings.get(&first.id);
    let signer_arn = signer.map_or_else(
        || "Unbound".to_string(),
        // The key id is the identifier the signer registry actually uses, and
        // the one an operator has to type to bind a node. Wrapping it in an
        // invented ARN added a region and an account number that do not exist,
        // and hid the only part that was real.
        |key| format!("{}/{}", key.backend_id, key.key_id),
    );

    format!(
        r#"<div class="aws-detail-drawer" id="ec2-instance-drawer">
            <div class="section-head">
                <div class="actions">
                    <span class="aws-pulse-dot"></span>
                    <span class="node-name">Instance: <span data-drawer-name>{}</span></span>
                    <span class="muted mono" data-drawer-id>({})</span>
                    <span data-drawer-status>{}</span>
                </div>
                <div class="actions">
                    <a class="btn small primary" data-drawer-studio-link href="/nodes/{}">Open Node Studio ↗</a>
                    <a class="btn small" data-drawer-log-link href="/logs?node={}">View System Log</a>
                </div>
            </div>
            <div class="aws-drawer-grid">
                <div><span class="muted">Client Engine:</span> <strong data-drawer-type>{}</strong></div>
                <div><span class="muted">Runtime Version:</span> <span class="badge" data-drawer-ami>{}</span></div>
                <div><span class="muted">Network / Chain:</span> <span class="badge" data-drawer-net>{}</span></div>
                <div><span class="muted">Runs on:</span> <strong>this host, as a child process</strong></div>
                <div><span class="muted">RPC Endpoint:</span> <span class="mono" data-drawer-rpc>{}</span></div>
                <div><span class="muted">P2P Port:</span> <span class="mono" data-drawer-p2p>{}</span></div>
                <div><span class="muted">Signing key:</span> <span class="mono muted" data-drawer-signer>{}</span></div>
                <div><span class="muted">Consensus Role:</span> <strong data-drawer-role>{}</strong></div>
            </div>
        </div>"#,
        html::escape(&first.name),
        html::escape(&first.id),
        state_badge,
        id,
        id,
        html::escape(&first.node_type.to_string()),
        html::escape(&first.runtime_version),
        html::escape(&first.network.to_string()),
        if first.rpc_port == 0 {
            "off".to_string()
        } else {
            format!(":{}", first.rpc_port)
        },
        if first.p2p_port == 0 {
            "off".to_string()
        } else {
            format!(":{}", first.p2p_port)
        },
        html::escape(&signer_arn),
        html::escape(role_label),
    )
}

fn status_tiles(inventory: &NodeListInventory) -> String {
    let now = crate::web::time::now_unix() as i64;
    let hermes_active = inventory
        .hermes_agents
        .values()
        .filter(|h| h.is_alive(now))
        .count();
    let running = inventory
        .nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Running)
        .count();
    let validators = inventory
        .nodes
        .iter()
        .filter(|node| inventory.roles.get(&node.id) == Some(&crate::roles::NodeRole::Consensus))
        .count();

    html::cards(&[
        ("Total Instances", inventory.nodes.len().to_string()),
        ("Running Instances", running.to_string()),
        ("Consensus Nodes", validators.to_string()),
        ("Hermes Copilots", format!("{hermes_active} active")),
    ])
}

fn add_button() -> String {
    r#"<details class="fleet-tools"><summary>Export fleet</summary><div class="actions"><a class="btn" href="/api/fleet/iac?format=cloudformation" download="fleet-cloudformation.yaml" title="Export entire fleet as CloudFormation manifest">CloudFormation</a> <a class="btn" href="/api/fleet/iac?format=terraform" download="fleet-main.tf" title="Export entire fleet as Terraform manifest">Terraform</a> <a class="btn" href="/api/fleet/iac?format=compose" download="docker-compose.yml" title="Export entire fleet as Docker Compose manifest">Compose</a> <a class="btn" href="/api/fleet/iac?format=k8s" download="k8s-fleet.yaml" title="Export entire fleet as Kubernetes Pod manifest">Kubernetes</a> <a class="btn" href="/api/fleet" download="fleet-inventory.json" title="Export complete fleet inventory as JSON">Fleet JSON</a></div></details> <a class="btn primary" href="/nodes/new">+ Launch Instance</a>"#.to_string()
}

fn status_filter(raw: &str) -> Option<NodeStatus> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "running" => Some(NodeStatus::Running),
        "starting" => Some(NodeStatus::Starting),
        "stopped" => Some(NodeStatus::Stopped),
        "error" => Some(NodeStatus::Error),
        _ => None,
    }
}

/// Render grouping labels as compact badges for the instance list.
fn labels_badges(labels: &NodeLabels) -> String {
    let mut parts = Vec::new();
    if !labels.environment.is_empty() {
        parts.push(format!(
            r#"<span class="badge" title="Environment">{}</span>"#,
            html::escape(&labels.environment)
        ));
    }
    if !labels.owner.is_empty() {
        parts.push(format!(
            r#"<span class="muted">owner: {}</span>"#,
            html::escape(&labels.owner)
        ));
    }
    for tag in &labels.tags {
        parts.push(format!(
            r#"<span class="badge">#{}</span>"#,
            html::escape(tag)
        ));
    }
    parts.join(" ")
}

fn manager_table(
    state: &WebState,
    visible: &[&NodeConfig],
    inventory: &NodeListInventory,
) -> String {
    const HEADERS: [&str; 12] = [
        "Select",
        "Instance",
        "Process",
        "Chain health",
        "Block index",
        "Role",
        "Labels",
        "Client / Net",
        "Ports (P2P/RPC)",
        "Signing Key",
        "Hermes AI",
        "Actions",
    ];
    let now_unix = crate::web::time::now_unix();
    let now = now_unix as i64;
    // Fleet-wide, because a node's lag is measured against the highest height
    // among the nodes sharing its chain — one row's answer needs the group.
    // Both of these are rendered per row as facts about the instance, so a
    // failed read cannot be rendered as an empty one: "no verdict yet" and
    // an absent Hold badge are both claims the workspace cannot make.
    let chain = match state
        .workspace
        .fleet_chain_details(&inventory.nodes, now_unix)
    {
        Ok(view) => view,
        Err(_) => {
            return html::notice(
                "danger",
                "The chain status could not be read. Reload before using the instance table.",
            );
        }
    };

    // Chain details follow inventory order. The filtered rows are a
    // subsequence, so each detail is visited at most once.
    let mut details = chain.iter();
    let rows = visible
        .iter()
        .map(|&node| {
            let id = html::urlencoding_lite(&node.id);
            let role = inventory.roles.get(&node.id).copied();
            let signer = inventory.signer_bindings.get(&node.id);
            let hermes = inventory.hermes_agents.get(&node.id);
            let labels_cell = inventory.labels.get(&node.id).map_or_else(
                || r#"<span class="muted">—</span>"#.to_string(),
                |labels| {
                    if labels.is_empty() {
                        r#"<span class="muted">—</span>"#.to_string()
                    } else {
                        labels_badges(labels)
                    }
                },
            );

            // What the chain says, kept on its own axis. A process can be up
            // while the node it runs has not produced a block in an hour, and
            // that pair is the failure this workspace exists to catch — so the
            // two are never fused into a single "checks passed" score.
            let detail = details.find(|d| d.view.node_id == node.id);
            let (health_cell,chain_cell) = chain_view::fleet_cells(node, detail, now_unix);

            let role_badge = match role {
                Some(crate::roles::NodeRole::Consensus) => "<span class=\"badge\">⚡ Validator</span>".to_string(),
                Some(crate::roles::NodeRole::RpcApi) => "<span class=\"badge\">🌐 RPC Gateway</span>".to_string(),
                Some(crate::roles::NodeRole::Indexer) => "<span class=\"badge\">📊 Indexer</span>".to_string(),
                Some(crate::roles::NodeRole::Oracle) => "<span class=\"badge\">🔮 Oracle</span>".to_string(),
                Some(crate::roles::NodeRole::Observer) => "<span class=\"badge\">👁️ Observer</span>".to_string(),
                Some(other) => format!("<span class=\"badge\">{}</span>", html::escape(other.label())),
                // Not "Node", which reads as a duty. A node with no duty
                // assigned is a fact, and the fleet list is where an operator
                // notices it.
                None => "<span class=\"muted\">no duty</span>".to_string(),
            };

            let signer_badge = match signer {
                Some(key) => format!(
                    r#"<span class="badge" title="{backend}/{key_id}">🔒 {backend}</span>"#,
                    backend = html::escape(&key.backend_id),
                    key_id = html::escape(&key.key_id),
                ),
                None => r#"<span class="muted">Unbound</span>"#.to_string(),
            };

            let hermes_badge = match hermes {
                Some(h) if h.is_alive(now) => r#"<span class="badge running">🤖 Active</span>"#.to_string(),
                Some(h) if !h.enabled => r#"<span class="badge stopped">🤖 Disabled</span>"#.to_string(),
                Some(h) if h.heartbeat_age_seconds(now).is_some() => r#"<span class="badge stopped">🤖 Stale</span>"#.to_string(),
                Some(h) if h.last_heartbeat_unix.is_some() => r#"<span class="badge stopped">🤖 Check time</span>"#.to_string(),
                Some(_) => r#"<span class="badge stopped">🤖 Ready</span>"#.to_string(),
                None => r#"<span class="muted">—</span>"#.to_string(),
            };

            let ports_cell = if node.rpc_port == 0 {
                format!(r#"<span class="num">:{}</span> <span class="badge">RPC Off</span>"#, node.p2p_port)
            } else {
                format!(r#"<span class="num">:{}</span> <span class="muted">/</span> <span class="num">:{}</span>"#, node.p2p_port, node.rpc_port)
            };

            let quick_power = if node.status.is_running() {
                format!(
                    r#"<form method="post" action="/nodes/{id}/restart"><button class="btn small" type="submit" title="Restart Node Instance">🔄</button></form>
<form method="post" action="/nodes/{id}/stop"><button class="btn small danger" type="submit" title="Stop Node Instance">⏹</button></form>"#
                )
            } else {
                format!(
                    r#"<form method="post" action="/nodes/{id}/start"><button class="btn small primary" type="submit" title="Start Node Instance">▶</button></form>"#
                )
            };

            let actions = format!(
                r#"<div class="row-actions">{quick_power}<a class="btn small" href="/nodes/{id}">Studio</a><a class="btn small" href="/nodes/{id}/edit">Edit</a><a class="btn small danger" href="/nodes/{id}/delete">Delete</a></div>"#
            );

            let instance_cell = format!(
                r#"<div class="actions"><a href="/nodes/{id}">{name}</a><a class="btn small" href="/nodes/{id}?tab=tab-status">Health</a></div><div class="muted mono">{raw_id}</div>"#,
                name = html::escape(&node.name),
                raw_id = html::escape(&node.id),
            );

            let select_cell = format!(r#"<input aria-label="Select {}" type="checkbox" name="node_ids" value="{}" form="fleet-batch-form">"#, html::escape(&node.name), html::escape(&node.id));
            let hold_badge = if inventory.restart_holds.contains_key(&node.id) {
                r#" <span class="badge stopped" title="Watchdog auto-restart held">Hold</span>"#
            } else {
                ""
            };
            let process_cell = format!(
                "{}{}",
                html::status_badge(node.status.label()),
                hold_badge
            );

            let client = format!(r#"<span class="badge">{}</span> <span class="badge">{}</span>"#,
                html::escape(&node.node_type.to_string()), html::escape(&node.network.to_string()));
            // Keep the narrow layout's labels and table headings in lockstep.
            let cells = [&select_cell, &instance_cell, &process_cell, &health_cell, &chain_cell,
                &role_badge, &labels_cell, &client, &ports_cell, &signer_badge, &hermes_badge, &actions];
            let cells = HEADERS.iter().zip(cells)
                .map(|(heading, content)| format!(r#"<td data-label="{heading}">{content}</td>"#))
                .collect::<String>();
            let signer_arn_attr = signer.map_or_else(
                || "none".to_string(),
                |key| format!("{}/{}", key.backend_id, key.key_id),
            );
            // Not "Node", which reads as a duty. A node with no duty assigned
            // is a fact, and the fleet list is where an operator notices it.
            let role_str = role.map_or(NO_DUTY_ATTRIBUTE, |r| r.label());
            format!(
                r#"<tr data-node-id="{raw_id}" data-node-name="{name}" data-node-type="{node_type}" data-node-net="{net}" data-node-ver="{ver}" data-node-rpc-port="{rpc}" data-node-p2p-port="{p2p}" data-node-role="{role}" data-node-signer="{signer}" data-node-status="{status}">{}</tr>"#,
                cells,
                raw_id = html::escape(&node.id),
                name = html::escape(&node.name),
                node_type = html::escape(&node.node_type.to_string()),
                net = html::escape(&node.network.to_string()),
                ver = html::escape(&node.runtime_version),
                rpc = node.rpc_port,
                p2p = node.p2p_port,
                role = html::escape(role_str),
                signer = html::escape(&signer_arn_attr),
                status = html::escape(node.status.label()),
            )
        })
        .collect::<Vec<_>>();

    let batch_bar = r#"<details class="fleet-tools"><summary>Batch actions</summary><div class="batch-bar aws-action-bar">
        <div class="actions">
            <button type="button" class="btn small" data-action="toggle-all-nodes">☑ Toggle All</button>
            <span class="stat-label">Instance State:</span>
            <button type="submit" form="fleet-batch-form" name="action" value="start" class="btn small primary" title="Start all selected instances">▶ Start</button>
            <button type="submit" form="fleet-batch-form" name="action" value="restart" class="btn small" title="Restart all selected instances">🔄 Reboot</button>
            <button type="submit" form="fleet-batch-form" name="action" value="stop" class="btn small danger" title="Stop all selected instances">⏹ Stop</button>
            <span class="stat-label">Actions:</span>
            <button type="submit" form="fleet-batch-form" name="action" value="smoke" class="btn small" title="Run bounded binary probes across all selected instances; the running instances are not tested">🩺 Probe Binaries</button>
        </div>
        <div class="muted">
            Select nodes before using a batch action.
        </div>
    </div></details>"#;

    let table = html::table(&HEADERS, &rows);

    format!(
        r#"<form method="post" action="/nodes/batch-action" id="fleet-batch-form"></form>{batch_bar}<div class="fleet-inventory">{table}</div>"#
    )
}

fn manager_table_compact(visible: &[&NodeConfig], inventory: &NodeListInventory) -> String {
    let now = crate::web::time::now_unix() as i64;

    let rows = visible
        .iter()
        .map(|&node| {
            let id = html::urlencoding_lite(&node.id);
            let role = inventory.roles.get(&node.id).copied();
            let hermes = inventory.hermes_agents.get(&node.id);
            let labels = inventory.labels
                .get(&node.id)
                .filter(|labels| !labels.is_empty())
                .map(|labels| format!(r#"<span class="node-labels">{}</span>"#, labels_badges(labels)))
                .unwrap_or_default();
            let hermes_badge = if hermes.is_some_and(|h| h.is_alive(now)) {
                r#"<span class="badge running">🤖 Active</span>"#
            } else {
                ""
            };
            let quick_power = if node.status.is_running() {
                format!(
                    r#"<form method="post" action="/nodes/{id}/restart"><button class="btn small" type="submit" title="Restart">🔄</button></form>
<form method="post" action="/nodes/{id}/stop"><button class="btn small danger" type="submit" title="Stop">⏹</button></form>"#
                )
            } else {
                format!(
                    r#"<form method="post" action="/nodes/{id}/start"><button class="btn small primary" type="submit" title="Start">▶</button></form>"#
                )
            };
            let actions = format!(
                r#"<div class="row-actions">{quick_power}<a class="btn small" href="/nodes/{id}">View</a><a class="btn small" href="/nodes/{id}/edit">Edit</a><a class="btn small danger" href="/nodes/{id}/delete">Delete</a></div>"#
            );
            let rpc_text = if node.rpc_port == 0 {
                "RPC off".to_string()
            } else {
                format!("RPC {}", node.rpc_port)
            };
            let line = format!(
                r#"<div class="node-line">{dot}<a class="node-name" href="/nodes/{id}">{name}</a><a class="btn small" href="/nodes/{id}?tab=tab-status">Health</a><span class="badge">{node_type}</span><span class="badge">{network}</span>{labels}<span class="num node-port">{rpc}</span>{hermes}{pill}</div>"#,
                dot = html::status_dot(node.status.label()),
                name = html::escape(&node.name),
                node_type = html::escape(&node.node_type.to_string()),
                network = html::escape(&node.network.to_string()),
                labels = labels,
                rpc = html::escape(&rpc_text),
                hermes = hermes_badge,
                pill = html::status_badge(node.status.label()),
            );
            // The drawer is populated by script from `tr[data-node-id]`, which
            // only the comfortable table emitted — so on the density setting
            // intended for large fleets the drawer stayed pinned to the first
            // node while the operator believed they had clicked another. The
            // attributes travel with both tables now.
            format!(
                r#"<tr data-node-id="{raw_id}" data-node-name="{name}" data-node-type="{node_type}" data-node-net="{net}" data-node-ver="{ver}" data-node-rpc-port="{rpc}" data-node-p2p-port="{p2p}" data-node-role="{role}" data-node-signer="{signer}" data-node-status="{status}">{cells}</tr>"#,
                cells = [html::raw_cell(&line), html::raw_cell(&actions)].concat(),
                raw_id = html::escape(&node.id),
                name = html::escape(&node.name),
                node_type = html::escape(&node.node_type.to_string()),
                net = html::escape(&node.network.to_string()),
                ver = html::escape(&node.runtime_version),
                rpc = node.rpc_port,
                p2p = node.p2p_port,
                role = html::escape(role.map_or(NO_DUTY_ATTRIBUTE, crate::roles::NodeRole::label)),
                signer = html::escape(
                    &inventory.signer_bindings.get(&node.id).map_or_else(
                            || "none".to_string(),
                            |key| format!("{}/{}", key.backend_id, key.key_id)
                        )
                ),
                status = html::escape(node.status.label()),
            )
        })
        .collect::<Vec<_>>();
    html::table(&["Node", "Actions"], &rows)
}
