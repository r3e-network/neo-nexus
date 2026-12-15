//! Roles: which duties each client actually supports, and what adopting a role
//! would change on a given node. The matrix is the same `role_availability`
//! table the launch planner consults, so an operator is never shown a duty the
//! planner would later refuse.

use axum::{
    extract::{Form, Path, Query, RawQuery, State},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;

use crate::{
    core::workspace::role_availability,
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    roles::{launch_support, LaunchSupport},
    roles::{NodeRole, RoleAvailability, RolePlanner},
    types::{NodeConfig, NodeType},
};

use super::super::{html, WebState};

#[derive(Default, Deserialize)]
pub struct RoleQuery {
    #[serde(default)]
    node: String,
    #[serde(default)]
    role: String,
}

pub async fn roles(
    State(state): State<WebState>,
    RawQuery(raw): RawQuery,
    Query(params): Query<RoleQuery>,
) -> Response {
    let body = match state.workspace.list_nodes() {
        Ok(nodes) => render_body(&nodes, &params),
        Err(error) => html::note(&format!("failed to load nodes: {error}")),
    };
    Html(html::layout(
        "Duties",
        "roles",
        html::flash(raw.as_deref()),
        &body,
    ))
    .into_response()
}

fn render_body(nodes: &[NodeConfig], params: &RoleQuery) -> String {
    format!(
        r#"<h1>Duties</h1>
<p class="muted">Review supported duties and assign a role to a node. <a href="/private-network">Create a private test network</a>.</p>
<h2>What each client supports</h2>
{matrix}
{planner}"#,
        matrix = support_matrix(),
        planner = role_planner(nodes, params),
    )
}

/// Every cell is stated, so a new client or duty cannot default to "supported".
fn support_matrix() -> String {
    let head = std::iter::once("Duty".to_string())
        .chain(NodeType::ALL.iter().map(|node_type| node_type.to_string()))
        .collect::<Vec<_>>();
    let rows = NodeRole::ALL
        .iter()
        .map(|role| {
            html::row(
                &std::iter::once(html::cell(role.label()))
                    .chain(NodeType::ALL.iter().map(|node_type| {
                        html::raw_cell(&availability_cell(
                            role_availability(*node_type, *role),
                            launch_support(*node_type, *role),
                        ))
                    }))
                    .collect::<Vec<_>>(),
            )
        })
        .collect::<Vec<_>>();
    let headers = head.iter().map(String::as_str).collect::<Vec<_>>();
    html::table(&headers, &rows)
}

/// Two questions, answered separately, because they lead an operator to
/// different places.
///
/// "Can this client do it" is about the client. "Can NeoNexus set it up" is
/// about this product — and the matrix only ever answered the first, while
/// `/roles` let the operator apply a duty the launch path would refuse every
/// way it could be reached.
fn availability_cell(availability: RoleAvailability, launch: LaunchSupport) -> String {
    if availability.is_supported() && !launch.is_launchable() {
        let reason = launch.reason().unwrap_or("not set up by NeoNexus");
        return format!(
            r#"<span class="badge starting" title="{}">the client can, we cannot</span>"#,
            html::escape(reason),
        );
    }
    if availability.is_supported() {
        return r#"<span class="badge running">supported</span>"#.to_string();
    }
    let class = match availability {
        RoleAvailability::Unverified(_) => "badge starting",
        _ => "badge error",
    };
    let reason = availability.reason().unwrap_or("unavailable");
    format!(
        r#"<span class="{class}" title="{}">{}</span>"#,
        html::escape(reason),
        html::escape(short_reason(reason))
    )
}

/// The matrix is a scan surface; the full sentence belongs in the tooltip and on
/// the planner below.
fn short_reason(reason: &str) -> &str {
    reason.split([':', '.']).next().unwrap_or(reason).trim()
}

fn role_planner(nodes: &[NodeConfig], params: &RoleQuery) -> String {
    let Some(node) = pick_node(nodes, &params.node) else {
        if !params.node.trim().is_empty() {
            let links = nodes
                .iter()
                .map(|node| {
                    format!(
                        r#"<a class="btn small" href="/roles?node={}">{}</a>"#,
                        html::urlencoding_lite(&node.id),
                        html::escape(&node.name)
                    )
                })
                .collect::<String>();
            return format!(
                "<h2>Role planner</h2>\n<nav class=\"actions\" aria-label=\"Select a node for duty planning\">{links}</nav>\n{}",
                html::notice(
                    "warn",
                    &format!(
                        "No instance named {} is registered in this workspace. It may have been deleted, or the link may be out of date. Nothing was selected for you: choose an instance above.",
                        params.node.trim()
                    )
                )
            );
        }
        return html::empty_state(
            "No instances registered",
            "Register a node instance to plan what adopting a duty would change.",
            r#"<a class="btn primary" href="/nodes/new">Launch an instance</a>"#,
        );
    };
    let filters = planner_form(nodes, node, &params.role);
    let Some(role) = pick_role(&params.role) else {
        if !params.role.trim().is_empty() {
            let known = NodeRole::ALL
                .iter()
                .map(|role| role.persist_key())
                .collect::<Vec<_>>()
                .join(", ");
            return format!(
                "<h2>Role planner</h2>\n{filters}\n{}",
                html::notice(
                    "warn",
                    &format!(
                        "The duty filter '{}' is not one this build knows ({known}), so no plan is shown.",
                        params.role.trim()
                    )
                )
            );
        }
        return format!(
            "<h2>Role planner</h2>\n{filters}\n{}",
            html::note("Choose a duty to see what adopting it would change.")
        );
    };
    let plan = RolePlanner::plan(node, role);
    let availability = role_availability(node.node_type, role);
    let launch = crate::roles::node_launch_support(node, role);
    let changes = plan
        .plugin_changes
        .iter()
        .map(|change| {
            html::row(&[
                html::cell(&change.plugin_id.to_string()),
                html::cell(if change.enabled { "enable" } else { "disable" }),
                html::cell(change.reason),
            ])
        })
        .collect::<Vec<_>>();
    let notes = plan
        .notes
        .iter()
        .map(|note| format!("<li>{}</li>", html::escape(note)))
        .collect::<String>();
    let apply = if availability.is_supported() && !launch.is_launchable() {
        html::notice(
            "warn",
            &format!(
                "{} can perform {}, but NeoNexus cannot set it up: {}",
                node.node_type,
                role.label(),
                launch
                    .reason()
                    .unwrap_or("the launch path has no route for it"),
            ),
        )
    } else if availability.is_supported() {
        if node.status.is_active() || node.pid.is_some() {
            super::nodes::stop_first(
                node,
                "A duty changes the config the node reads at startup, so it can only be applied while the node is stopped.",
            )
        } else {
            format!(
                r#"<form method="post" action="/nodes/{}/role"><input type="hidden" name="role" value="{}"><button class="primary" type="submit">Apply {} duty</button></form>"#,
                html::urlencoding_lite(&node.id),
                html::escape(role.persist_key()),
                html::escape(role.label()),
            )
        }
    } else {
        String::new()
    };
    format!(
        r#"<h2>Plan for {node} as {role}</h2>
{warning}
{filters}
{changes}
{notes}
{apply}"#,
        node = html::escape(&node.name),
        role = html::escape(role.label()),
        warning = availability
            .reason()
            .map(|reason| {
                html::note(&format!(
                    "this duty is not available on {}: {reason}",
                    node.node_type
                ))
            })
            .unwrap_or_default(),
        filters = filters,
        changes = if changes.is_empty() {
            html::empty_state(
                "No plugin changes",
                "Adopting this duty changes no plugins on this runtime.",
                "",
            )
        } else {
            html::table(&["Plugin", "Change", "Why"], &changes)
        },
        notes = if notes.is_empty() {
            String::new()
        } else {
            format!("<ul class=\"muted\">{notes}</ul>")
        },
        apply = apply,
    )
}

#[derive(Deserialize)]
pub struct ApplyRoleForm {
    role: String,
    #[serde(default)]
    return_to: String,
}

fn sanitize_role_redirect(id: &str, role: &str, return_to: &str, flash: &html::Flash) -> String {
    let enc_id = html::urlencoding_lite(id);
    let node_tab = format!("/nodes/{enc_id}?tab=tab-details");
    let node_plain = format!("/nodes/{enc_id}");
    match return_to.trim() {
        value if value == node_tab => format!("{node_tab}&{}", flash.query()),
        value if value == node_plain => flash.redirect(&node_plain),
        _ => format!(
            "/roles?node={}&role={}&{}",
            enc_id,
            html::urlencoding_lite(role.trim()),
            flash.query(),
        ),
    }
}

pub async fn apply_role(
    State(state): State<WebState>,
    Path(id): Path<String>,
    Form(input): Form<ApplyRoleForm>,
) -> Response {
    let result = (|| -> anyhow::Result<html::Flash> {
        let node = state
            .workspace
            .list_nodes()?
            .into_iter()
            .find(|node| node.id == id)
            .ok_or_else(|| anyhow::anyhow!("node {id} was not found"))?;
        if node.status.is_active() || node.pid.is_some() {
            anyhow::bail!(
                "stop {} and confirm its process exited before changing its duty",
                node.name
            );
        }
        let role = NodeRole::from_persist_key(input.role.trim())
            .ok_or_else(|| anyhow::anyhow!("{} is not a supported duty", input.role))?;
        let availability = role_availability(node.node_type, role);
        if !availability.is_supported() {
            anyhow::bail!(
                "{} cannot apply {}: {}",
                node.node_type,
                role.label(),
                availability.reason().unwrap_or("duty is unavailable")
            );
        }
        // The second gate. `role_availability` is consulted by nothing on the
        // launch path despite this module claiming it is, so a duty the client
        // supports but this product cannot configure was silently accepted and
        // simply never took effect.
        let launch = crate::roles::node_launch_support(&node, role);
        if !launch.is_launchable() {
            anyhow::bail!(
                "{} can perform {}, but NeoNexus cannot set it up: {}",
                node.node_type,
                role.label(),
                launch
                    .reason()
                    .unwrap_or("the launch path has no route for it")
            );
        }
        let plan = RolePlanner::plan(&node, role);
        state.commands.apply_node_role_plan(&node.id, &plan)?;
        let message = format!("{} duty set to {}", node.name, role.label());
        match state.commands.record_event(NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind: EventKind::RoleApplied,
            severity: EventSeverity::Info,
            message: message.clone(),
        }) {
            Ok(_) => Ok(html::Flash::ok(message)),
            Err(error) => {
                log::warn!(
                    "node {} duty set to {} but the journal entry could not be recorded: {error}",
                    node.id,
                    role.label()
                );
                Ok(html::Flash::warning(format!(
                    "{message} — the journal entry could not be recorded: {error}"
                )))
            }
        }
    })();
    let flash = result.unwrap_or_else(|error| {
        crate::web::html::Flash::danger(format!("duty not applied: {error}"))
    });
    Redirect::to(&sanitize_role_redirect(
        &id,
        &input.role,
        &input.return_to,
        &flash,
    ))
    .into_response()
}

fn planner_form(nodes: &[NodeConfig], selected_node: &NodeConfig, selected_role: &str) -> String {
    let node_options = nodes
        .iter()
        .map(|node| {
            let selected = if node.id == selected_node.id {
                " selected"
            } else {
                ""
            };
            format!(
                r#"<option value="{}"{selected}>{}</option>"#,
                html::escape(&node.id),
                html::escape(&node.name)
            )
        })
        .collect::<String>();
    let role_options = std::iter::once(r#"<option value="">Choose a duty</option>"#.to_string())
        .chain(NodeRole::ALL.iter().map(|role| {
            let label = role.label();
            let selected = if pick_role(selected_role) == Some(*role) {
                " selected"
            } else {
                ""
            };
            format!(
                r#"<option value="{}"{selected}>{}</option>"#,
                html::escape(label),
                html::escape(label)
            )
        }))
        .collect::<String>();
    format!(
        r#"<form class="filters" method="get" action="/roles">
<label class="field" for="role-node"><span>Node</span><select id="role-node" name="node">{node_options}</select></label>
<label class="field" for="role-duty"><span>Duty</span><select id="role-duty" name="role">{role_options}</select></label>
<button type="submit">Show plan</button>
</form>"#
    )
}

/// The node the planner is about.
///
/// An empty parameter means no choice has been made yet, so the first
/// instance is a reasonable default. A parameter that names nothing is a
/// different case — a stale bookmark, or a link to an instance that has
/// since been deleted — and substituting another instance there presets the
/// apply form to a node the URL never named, where one click assigns a duty
/// to it. Nothing is selected on the operator's behalf.
fn pick_node<'a>(nodes: &'a [NodeConfig], wanted: &str) -> Option<&'a NodeConfig> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return nodes.first();
    }
    nodes
        .iter()
        .find(|node| node.name == wanted || node.id == wanted)
}

/// Accept both the human label used by the planner form and the stable key used
/// by the apply form/redirect. Keeping the redirect on the stable key avoids a
/// URL contract tied to presentation text, while still accepting bookmarked
/// label URLs from earlier versions.
fn pick_role(raw: &str) -> Option<NodeRole> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    NodeRole::ALL.iter().copied().find(|role| {
        role.label().eq_ignore_ascii_case(raw) || role.persist_key().eq_ignore_ascii_case(raw)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_query_round_trips_labels_and_persisted_keys() {
        for role in NodeRole::ALL {
            assert_eq!(pick_role(role.label()), Some(role));
            assert_eq!(pick_role(role.persist_key()), Some(role));
        }
        assert_eq!(pick_role("  VALIDATOR  "), Some(NodeRole::Consensus));
        assert_eq!(pick_role(""), None);
        assert_eq!(pick_role("unknown"), None);
    }
}
