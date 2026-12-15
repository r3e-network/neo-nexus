//! Node list page, filtering, density handling, and inventory tables.

use axum::{
    extract::{Query, RawQuery, State},
    response::{Html, IntoResponse, Response},
};

use crate::{
    core::node::{filter_nodes, NodeConfig, NodeInventoryFilter, NodeStatus},
    types::NodeLabels,
    web::{assets::DensityMode, chain_state_view as chain_view, fleet::Fleet, html, WebState},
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
    let density = resolve_density(&state);
    let body = match Fleet::load(&state.workspace) {
        Ok(fleet) => list_body(&state, &fleet, &params, density),
        Err(error) => html::note(&format!("failed to load nodes: {error}")),
    };
    Html(html::layout_with_density(
        "Nodes",
        "nodes",
        html::flash(flash.as_deref()),
        &body,
        density,
    ))
    .into_response()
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
    fleet: &Fleet,
    params: &NodeListQuery,
    density: DensityMode,
) -> String {
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Nodes", "")]);
    let head = html::page_head(
        "Nodes",
        "Every node this workspace manages: what its process is doing, and what its chain says when asked.",
        &add_button(),
    );
    if fleet.rows.is_empty() {
        return format!(
            "{breadcrumb}\n{head}\n{}",
            html::empty_state(
                "No instances yet",
                "Launch a node instance to give the workbench something to configure, launch and monitor.",
                &add_button(),
            )
        );
    }

    let all = fleet
        .rows
        .iter()
        .map(|row| row.node.clone())
        .collect::<Vec<_>>();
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
    let visible: Vec<_> = if filter_problems.is_empty() {
        filter_nodes(&all, &NodeInventoryFilter::new(status, params.q.trim()))
            .into_iter()
            .filter(|node| wanted_type.is_none_or(|nt| node.node_type == nt))
            .filter(|node| wanted_network.is_none_or(|net| node.network == net))
            .collect()
    } else {
        Vec::new()
    };
    // Every cell below states something about the fleet — "no duty",
    // "Unbound", "0 consensus nodes" — so a read that failed cannot be
    // rendered as an empty one. `/api/fleet` returns 500 for exactly these
    // three reads for that reason; this page was the outlier.
    let all_roles = match state.workspace.list_node_roles() {
        Ok(roles) => roles,
        Err(error) => {
            return fleet_read_failed(&breadcrumb, &head, "instance duties", &error.to_string())
        }
    };
    let all_hermes = match state.workspace.list_hermes_agents() {
        Ok(agents) => agents,
        Err(error) => {
            return fleet_read_failed(
                &breadcrumb,
                &head,
                "guest agent associations",
                &error.to_string(),
            )
        }
    };
    let all_signers = match state.workspace.list_all_signer_bindings() {
        Ok(bindings) => bindings,
        Err(error) => {
            return fleet_read_failed(&breadcrumb, &head, "signer leases", &error.to_string())
        }
    };
    let all_labels = match state.workspace.list_node_labels() {
        Ok(labels) => labels,
        Err(error) => {
            return fleet_read_failed(&breadcrumb, &head, "grouping labels", &error.to_string())
        }
    };
    let role_query = params.role.trim();
    let visible = if role_query.is_empty() {
        visible
    } else {
        visible
            .into_iter()
            .filter(|node| {
                all_roles
                    .get(&node.id)
                    .is_some_and(|r| r.slug() == role_query || r.persist_key() == role_query)
            })
            .collect::<Vec<_>>()
    };
    let environment_query = params.environment.trim();
    let owner_query = params.owner.trim();
    let tag_query = params.tag.trim();
    let visible = if environment_query.is_empty() && owner_query.is_empty() && tag_query.is_empty()
    {
        visible
    } else {
        visible
            .into_iter()
            .filter(|node| {
                all_labels.get(&node.id).map_or_else(
                    || NodeLabels::default().matches(environment_query, owner_query, tag_query),
                    |labels| labels.matches(environment_query, owner_query, tag_query),
                )
            })
            .collect::<Vec<_>>()
    };
    let mut environment_choices: Vec<String> = all_labels
        .values()
        .map(|labels| labels.environment.clone())
        .filter(|value| !value.is_empty())
        .collect();
    environment_choices.sort_by_key(|value| value.to_lowercase());
    environment_choices.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    if !environment_query.is_empty()
        && !environment_choices
            .iter()
            .any(|value| value.eq_ignore_ascii_case(environment_query))
    {
        environment_choices.push(environment_query.to_string());
    }
    let mut environment_options = vec![("", "All environments")];
    environment_options.extend(
        environment_choices
            .iter()
            .map(|value| (value.as_str(), value.as_str())),
    );
    let mut owner_choices: Vec<String> = all_labels
        .values()
        .map(|labels| labels.owner.clone())
        .filter(|value| !value.is_empty())
        .collect();
    owner_choices.sort_by_key(|value| value.to_lowercase());
    owner_choices.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    if !owner_query.is_empty()
        && !owner_choices
            .iter()
            .any(|value| value.eq_ignore_ascii_case(owner_query))
    {
        owner_choices.push(owner_query.to_string());
    }
    let mut owner_options = vec![("", "All owners")];
    owner_options.extend(
        owner_choices
            .iter()
            .map(|value| (value.as_str(), value.as_str())),
    );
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
        manager_table_compact(
            fleet,
            &visible,
            &all_roles,
            &all_signers,
            &all_hermes,
            &all_labels,
        )
    } else {
        manager_table(
            state,
            fleet,
            &visible,
            &all_roles,
            &all_signers,
            &all_hermes,
            &all_labels,
        )
    };
    let drawer = if visible.is_empty() {
        String::new()
    } else {
        master_detail_drawer(&visible, &all_roles, &all_signers)
    };
    let problems = if filter_problems.is_empty() {
        String::new()
    } else {
        format!("{}\n", html::notice("warn", &filter_problems.join(" ")))
    };
    format!(
        "{breadcrumb}\n{head}\n{problems}{}\n{filters}\n{table}\n{drawer}",
        status_tiles(fleet, &all_roles, &all_hermes),
        table = table,
        drawer = drawer,
    )
}

fn master_detail_drawer(
    visible: &[NodeConfig],
    all_roles: &std::collections::HashMap<String, crate::roles::NodeRole>,
    all_signers: &[(String, crate::signing::SignerKeyRef)],
) -> String {
    let first = match visible.first() {
        Some(node) => node,
        None => return String::new(),
    };
    let id = html::urlencoding_lite(&first.id);
    let role = all_roles.get(&first.id).copied();
    let role_label = role.map_or(NO_DUTY_ATTRIBUTE, crate::roles::NodeRole::label);
    let state_badge = html::status_badge(first.status.label());
    let signer = all_signers
        .iter()
        .find(|(nid, _)| nid == &first.id)
        .map(|(_, k)| k);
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
            <div style="display: flex; align-items: center; justify-content: space-between; border-bottom: 1px solid var(--line); padding-bottom: 12px; margin-bottom: 14px; flex-wrap: wrap; gap: 8px;">
                <div style="display: flex; align-items: center; gap: 10px;">
                    <span class="aws-pulse-dot"></span>
                    <span style="font-weight: 700; font-size: 14px; color: #fff;">Instance: <span data-drawer-name>{}</span></span>
                    <span class="muted mono" style="font-size: 12px;" data-drawer-id>({})</span>
                    <span data-drawer-status>{}</span>
                </div>
                <div style="display: flex; align-items: center; gap: 8px;">
                    <a class="btn small primary" data-drawer-studio-link href="/nodes/{}">Open Node Studio ↗</a>
                    <a class="btn small" data-drawer-log-link href="/logs?node={}">View System Log</a>
                </div>
            </div>
            <div class="aws-drawer-grid">
                <div><span class="muted">Client Engine:</span> <strong style="color: #fff;" data-drawer-type>{}</strong></div>
                <div><span class="muted">Runtime Version:</span> <span class="badge" data-drawer-ami>{}</span></div>
                <div><span class="muted">Network / Chain:</span> <span class="badge" data-drawer-net>{}</span></div>
                <div><span class="muted">Runs on:</span> <strong style="color: #fff;">this host, as a child process</strong></div>
                <div><span class="muted">RPC Endpoint:</span> <span class="mono" data-drawer-rpc>{}</span></div>
                <div><span class="muted">P2P Port:</span> <span class="mono" data-drawer-p2p>{}</span></div>
                <div><span class="muted">Signing key:</span> <span class="mono muted" style="font-size: 11px;" data-drawer-signer>{}</span></div>
                <div><span class="muted">Consensus Role:</span> <strong style="color: var(--jade);" data-drawer-role>{}</strong></div>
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

/// The page an operator gets when a read the list is built from failed.
///
/// Not the list with the failed read rendered as "none": every cell in it
/// is a claim about the workspace, so a fleet page built from a read that
/// failed would say the opposite of what is true — no duties, no signing
/// keys, no agents — and send the operator looking for a problem that is
/// not there.
fn fleet_read_failed(breadcrumb: &str, head: &str, what: &str, error: &str) -> String {
    format!(
        "{breadcrumb}\n{head}\n{}",
        html::notice(
            "danger",
            &format!(
                "The {what} could not be read ({error}), so the instance list was not rendered. Rendering it anyway would state that every instance has no duty, no signing key and no guest agent, which is a claim this workspace cannot make right now. Reload to try again."
            ),
        )
    )
}

fn status_tiles(
    fleet: &Fleet,
    roles: &std::collections::HashMap<String, crate::roles::NodeRole>,
    all_hermes: &[crate::agents::HermesAgentAssociation],
) -> String {
    let counts = fleet.count_by_status();
    let now = crate::web::time::now_unix() as i64;
    let hermes_active = all_hermes.iter().filter(|h| h.is_alive(now)).count();
    let validators = fleet
        .rows
        .iter()
        .filter(|r| roles.get(&r.node.id) == Some(&crate::roles::NodeRole::Consensus))
        .count();

    html::cards(&[
        ("Total Instances", counts.total.to_string()),
        ("Running Instances", counts.running.to_string()),
        ("Consensus Nodes", validators.to_string()),
        ("Hermes Copilots", format!("{hermes_active} active")),
    ])
}

fn add_button() -> String {
    r#"<a class="btn" href="/api/fleet/iac?format=cloudformation" download="fleet-cloudformation.yaml" title="Export entire fleet as CloudFormation manifest">☁️ Export CloudFormation</a> <a class="btn" href="/api/fleet/iac?format=terraform" download="fleet-main.tf" title="Export entire fleet as Terraform manifest">🏗️ Export Terraform</a> <a class="btn" href="/api/fleet/iac?format=compose" download="docker-compose.yml" title="Export entire fleet as Docker Compose manifest">🐳 Export Compose</a> <a class="btn" href="/api/fleet/iac?format=k8s" download="k8s-fleet.yaml" title="Export entire fleet as Kubernetes Pod manifest">☸️ Export K8s Fleet</a> <a class="btn" href="/api/fleet" download="fleet-inventory.json" title="Export complete fleet inventory as JSON">📥 Fleet JSON</a> <a class="btn primary" href="/nodes/new">+ Launch Instance</a>"#.to_string()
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
            r#"<span class="muted" style="font-size: 12px;">owner: {}</span>"#,
            html::escape(&labels.owner)
        ));
    }
    for tag in &labels.tags {
        parts.push(format!(
            r#"<span class="badge" style="background: rgba(255,255,255,0.06);">#{}</span>"#,
            html::escape(tag)
        ));
    }
    parts.join(" ")
}

fn manager_table(
    state: &WebState,
    fleet: &Fleet,
    visible: &[NodeConfig],
    all_roles: &std::collections::HashMap<String, crate::roles::NodeRole>,
    all_signers: &[(String, crate::signing::SignerKeyRef)],
    all_hermes: &[crate::agents::HermesAgentAssociation],
    all_labels: &std::collections::HashMap<String, NodeLabels>,
) -> String {
    let now_unix = crate::web::time::now_unix();
    let now = now_unix as i64;
    let all_nodes: Vec<NodeConfig> = fleet.rows.iter().map(|row| row.node.clone()).collect();
    // Fleet-wide, because a node's lag is measured against the highest height
    // among the nodes sharing its chain — one row's answer needs the group.
    // Both of these are rendered per row as facts about the instance, so a
    // failed read cannot be rendered as an empty one: "no verdict yet" and
    // an absent Hold badge are both claims the workspace cannot make.
    let chain = match state.workspace.fleet_chain_view(&all_nodes, now_unix) {
        Ok(view) => view,
        Err(error) => {
            return html::notice(
                "danger",
                &format!(
                    "The chain view could not be read ({error}), so the instance table was not rendered. Rendering it anyway would report every instance as having no verdict yet, which is a claim this workspace cannot make right now."
                ),
            );
        }
    };
    let held_ids = match state.workspace.held_node_ids() {
        Ok(ids) => ids,
        Err(error) => {
            return html::notice(
                "danger",
                &format!(
                    "The restart holds could not be read ({error}), so the instance table was not rendered. Rendering it anyway would report that no instance is held, so the watchdog would appear free to restart each one."
                ),
            );
        }
    };

    let rows = visible
        .iter()
        .filter_map(|node| fleet.rows.iter().find(|row| row.node.id == node.id))
        .map(|row| {
            let id = html::urlencoding_lite(&row.node.id);
            let role = all_roles.get(&row.node.id).copied();
            let signer = all_signers.iter().find(|(nid, _)| nid == &row.node.id).map(|(_, k)| k);
            let hermes = all_hermes.iter().find(|a| a.node_id == row.node.id);
            let labels_cell = all_labels.get(&row.node.id).map_or_else(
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
            let view = chain.iter().find(|view| view.node_id == row.node.id);
            let health_cell = view.map_or_else(chain_view::not_judged_badge, |view| {
                chain_view::health_cell(view, now_unix)
            });
            let chain_cell = view.map(chain_view::chain_cell).unwrap_or_else(|| {
                r#"<span class="muted">not checked yet</span>"#.to_string()
            });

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
                None => "<span class=\"muted\" style=\"font-size: 12px;\">no duty</span>".to_string(),
            };

            let signer_badge = match signer {
                Some(key) => format!(
                    r#"<span class="badge" title="{backend}/{key_id}">🔒 {backend}</span>"#,
                    backend = html::escape(&key.backend_id),
                    key_id = html::escape(&key.key_id),
                ),
                None => r#"<span class="muted" style="font-size: 12px;">Unbound</span>"#.to_string(),
            };

            let hermes_badge = match hermes {
                Some(h) if h.is_alive(now) => r#"<span class="badge running">🤖 Active</span>"#.to_string(),
                Some(h) if h.enabled => r#"<span class="badge stopped">🤖 Ready</span>"#.to_string(),
                _ => r#"<span class="muted" style="font-size: 12px;">—</span>"#.to_string(),
            };

            let ports_cell = if row.node.rpc_port == 0 {
                format!(r#"<span class="num">:{}</span> <span class="badge">RPC Off</span>"#, row.node.p2p_port)
            } else {
                format!(r#"<span class="num">:{}</span> <span class="muted">/</span> <span class="num">:{}</span>"#, row.node.p2p_port, row.node.rpc_port)
            };

            let quick_power = if row.node.status.is_running() {
                format!(
                    r#"<form method="post" action="/nodes/{id}/restart" style="display:inline;"><button class="btn small" type="submit" title="Restart Node Instance">🔄</button></form>
<form method="post" action="/nodes/{id}/stop" style="display:inline; margin-left:2px;"><button class="btn small danger" type="submit" title="Stop Node Instance">⏹</button></form>"#
                )
            } else {
                format!(
                    r#"<form method="post" action="/nodes/{id}/start" style="display:inline;"><button class="btn small primary" type="submit" title="Start Node Instance">▶</button></form>"#
                )
            };

            let actions = format!(
                r#"<div class="row-actions">{quick_power}<a class="btn small" href="/nodes/{id}">Studio</a><a class="btn small" href="/nodes/{id}/edit">Edit</a><a class="btn small danger" href="/nodes/{id}/delete">Delete</a></div>"#
            );

            let instance_cell = format!(
                r#"<div><a href="/nodes/{id}" style="font-weight: 600;">{name}</a></div><div class="muted mono" style="font-size: 11px;">{raw_id}</div>"#,
                name = html::escape(&row.node.name),
                raw_id = html::escape(&row.node.id),
            );

            let select_cell = format!(r#"<input type="checkbox" name="node_ids" value="{}" form="fleet-batch-form" style="cursor: pointer;">"#, html::escape(&row.node.id));
            let hold_badge = if held_ids.contains(&row.node.id) {
                r#" <span class="badge stopped" title="Watchdog auto-restart held">Hold</span>"#
            } else {
                ""
            };
            let process_cell = format!(
                "{}{}",
                html::status_badge(row.node.status.label()),
                hold_badge
            );

            let cells = [
                html::raw_cell(&select_cell),
                html::raw_cell(&instance_cell),
                html::raw_cell(&process_cell),
                html::raw_cell(&health_cell),
                html::raw_cell(&chain_cell),
                html::raw_cell(&role_badge),
                html::raw_cell(&labels_cell),
                html::raw_cell(&format!(r#"<span class="badge">{}</span> <span class="badge">{}</span>"#, html::escape(&row.node.node_type.to_string()), html::escape(&row.node.network.to_string()))),
                html::raw_cell(&ports_cell),
                html::raw_cell(&signer_badge),
                html::raw_cell(&hermes_badge),
                html::raw_cell(&actions),
            ];
            let signer_arn_attr = signer.map_or_else(
                || "none".to_string(),
                |key| format!("{}/{}", key.backend_id, key.key_id),
            );
            // Not "Node", which reads as a duty. A node with no duty assigned
            // is a fact, and the fleet list is where an operator notices it.
            let role_str = role.map_or(NO_DUTY_ATTRIBUTE, |r| r.label());
            format!(
                r#"<tr data-node-id="{raw_id}" data-node-name="{name}" data-node-type="{node_type}" data-node-net="{net}" data-node-ver="{ver}" data-node-rpc-port="{rpc}" data-node-p2p-port="{p2p}" data-node-role="{role}" data-node-signer="{signer}" data-node-status="{status}">{}</tr>"#,
                cells.join(""),
                raw_id = html::escape(&row.node.id),
                name = html::escape(&row.node.name),
                node_type = html::escape(&row.node.node_type.to_string()),
                net = html::escape(&row.node.network.to_string()),
                ver = html::escape(&row.node.runtime_version),
                rpc = row.node.rpc_port,
                p2p = row.node.p2p_port,
                role = html::escape(role_str),
                signer = html::escape(&signer_arn_attr),
                status = html::escape(row.node.status.label()),
            )
        })
        .collect::<Vec<_>>();

    let batch_bar = r#"<div class="batch-bar aws-action-bar" style="display: flex; align-items: center; justify-content: space-between; margin-bottom: 12px; padding: 10px 14px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 6px; flex-wrap: wrap; gap: 8px;">
        <div style="display: flex; align-items: center; gap: 8px; flex-wrap: wrap;">
            <button type="button" class="btn small" data-action="toggle-all-nodes">☑ Toggle All</button>
            <span style="font-size: 12px; font-weight: 600; margin-left: 4px; text-transform: uppercase; color: var(--muted);">Instance State:</span>
            <button type="submit" form="fleet-batch-form" name="action" value="start" class="btn small primary" title="Start all selected instances">▶ Start</button>
            <button type="submit" form="fleet-batch-form" name="action" value="restart" class="btn small" title="Restart all selected instances">🔄 Reboot</button>
            <button type="submit" form="fleet-batch-form" name="action" value="stop" class="btn small danger" title="Stop all selected instances">⏹ Stop</button>
            <span style="font-size: 12px; font-weight: 600; margin-left: 8px; text-transform: uppercase; color: var(--muted);">Actions:</span>
            <button type="submit" form="fleet-batch-form" name="action" value="smoke" class="btn small" title="Run bounded binary probes across all selected instances; the running instances are not tested">🩺 Probe Binaries</button>
        </div>
        <div class="muted" style="font-size: 11px;">
            Select instances to dispatch fleet orchestration commands
        </div>
    </div>"#;

    let table = html::table(
        &[
            "Select",
            "Instance",
            "Process",
            "Chain health",
            "Height",
            "Role",
            "Labels",
            "Client / Net",
            "Ports (P2P/RPC)",
            "Signing Key",
            "Hermes AI",
            "Actions",
        ],
        &rows,
    );

    format!(
        r#"<form method="post" action="/nodes/batch-action" id="fleet-batch-form"></form>{batch_bar}{table}"#
    )
}

fn manager_table_compact(
    fleet: &Fleet,
    visible: &[NodeConfig],
    all_roles: &std::collections::HashMap<String, crate::roles::NodeRole>,
    all_signers: &[(String, crate::signing::SignerKeyRef)],
    all_hermes: &[crate::agents::HermesAgentAssociation],
    all_labels: &std::collections::HashMap<String, NodeLabels>,
) -> String {
    let now = crate::web::time::now_unix() as i64;

    let rows = visible
        .iter()
        .filter_map(|node| fleet.rows.iter().find(|row| row.node.id == node.id))
        .map(|row| {
            let id = html::urlencoding_lite(&row.node.id);
            let role = all_roles.get(&row.node.id).copied();
            let hermes = all_hermes.iter().find(|a| a.node_id == row.node.id);
            let labels = all_labels
                .get(&row.node.id)
                .filter(|labels| !labels.is_empty())
                .map(|labels| format!(r#"<span class="node-labels">{}</span>"#, labels_badges(labels)))
                .unwrap_or_default();
            let hermes_badge = if hermes.is_some_and(|h| h.is_alive(now)) {
                r#"<span class="badge running">🤖 Active</span>"#
            } else {
                ""
            };
            let quick_power = if row.node.status.is_running() {
                format!(
                    r#"<form method="post" action="/nodes/{id}/restart" style="display:inline;"><button class="btn small" type="submit" title="Restart">🔄</button></form>
<form method="post" action="/nodes/{id}/stop" style="display:inline; margin-left:2px;"><button class="btn small danger" type="submit" title="Stop">⏹</button></form>"#
                )
            } else {
                format!(
                    r#"<form method="post" action="/nodes/{id}/start" style="display:inline;"><button class="btn small primary" type="submit" title="Start">▶</button></form>"#
                )
            };
            let actions = format!(
                r#"<div class="row-actions">{quick_power}<a class="btn small" href="/nodes/{id}">View</a><a class="btn small" href="/nodes/{id}/edit">Edit</a><a class="btn small danger" href="/nodes/{id}/delete">Delete</a></div>"#
            );
            let rpc_text = if row.node.rpc_port == 0 {
                "RPC off".to_string()
            } else {
                format!("RPC {}", row.node.rpc_port)
            };
            let line = format!(
                r#"<div class="node-line">{dot}<a class="node-name" href="/nodes/{id}">{name}</a><span class="badge">{node_type}</span><span class="badge">{network}</span>{labels}<span class="num node-port">{rpc}</span>{hermes}{pill}</div>"#,
                dot = html::status_dot(row.node.status.label()),
                name = html::escape(&row.node.name),
                node_type = html::escape(&row.node.node_type.to_string()),
                network = html::escape(&row.node.network.to_string()),
                labels = labels,
                rpc = html::escape(&rpc_text),
                hermes = hermes_badge,
                pill = html::status_badge(row.node.status.label()),
            );
            // The drawer is populated by script from `tr[data-node-id]`, which
            // only the comfortable table emitted — so on the density setting
            // intended for large fleets the drawer stayed pinned to the first
            // node while the operator believed they had clicked another. The
            // attributes travel with both tables now.
            format!(
                r#"<tr data-node-id="{raw_id}" data-node-name="{name}" data-node-type="{node_type}" data-node-net="{net}" data-node-ver="{ver}" data-node-rpc-port="{rpc}" data-node-p2p-port="{p2p}" data-node-role="{role}" data-node-signer="{signer}" data-node-status="{status}">{cells}</tr>"#,
                cells = [html::raw_cell(&line), html::raw_cell(&actions)].concat(),
                raw_id = html::escape(&row.node.id),
                name = html::escape(&row.node.name),
                node_type = html::escape(&row.node.node_type.to_string()),
                net = html::escape(&row.node.network.to_string()),
                ver = html::escape(&row.node.runtime_version),
                rpc = row.node.rpc_port,
                p2p = row.node.p2p_port,
                role = html::escape(role.map_or(NO_DUTY_ATTRIBUTE, crate::roles::NodeRole::label)),
                signer = html::escape(
                    &all_signers
                        .iter()
                        .find(|(node_id, _)| node_id == &row.node.id)
                        .map_or_else(
                            || "none".to_string(),
                            |(_, key)| format!("{}/{}", key.backend_id, key.key_id)
                        )
                ),
                status = html::escape(row.node.status.label()),
            )
        })
        .collect::<Vec<_>>();
    html::table(&["Node", "Actions"], &rows)
}
