//! What to look at first.
//!
//! This page used to open with a panel captioned "AWS Health Dashboard"
//! reporting `● Operational` and `Open issues: 0` — literals, computed from
//! nothing — above a tile reading `2/2 checks passing` that was mapped straight
//! from `is_running()`, and an instance table whose "RPC health" column showed
//! the result of a probe that ran against one node per second. An operator
//! could open this console during an incident, read a screen of green, and stop
//! looking.
//!
//! What replaces it is an **attention queue**: the nodes whose state needs
//! someone, worst first, each with the reason it is there and one thing to do
//! about it. When the queue is empty the page says what it checked and when,
//! rather than asserting that all is well — the two are not the same claim, and
//! only the first is one this workspace can make.

use std::collections::BTreeMap;

use axum::{
    extract::State,
    response::{Html, IntoResponse, Response},
};

use crate::{
    core::node_health::{NodeChainDetail, NodeHealth},
    diagnostics::FleetDiagnostics,
    events::{RuntimeEvent, RuntimeEventFilter},
    observe::HealthState,
    types::NodeConfig,
};

use super::super::{chain_state_view as chain_view, html, time, WebState};

pub async fn home(State(state): State<WebState>) -> Response {
    crate::web::control::blocking_read(move || match render(&state) {
        Ok(body) => Html(html::layout("Console Home", "home", "", &body)).into_response(),
        Err(_) => Html(html::layout(
            "Console Home",
            "home",
            html::Flash::danger(
                "The fleet overview is unavailable. Reload to try again.".to_owned(),
            ),
            "",
        ))
        .into_response(),
    })
    .await
}

fn render(state: &WebState) -> anyhow::Result<String> {
    let now = time::now_unix();
    let nodes = state.workspace.list_nodes()?;
    let views = state.workspace.fleet_chain_details(&nodes, now)?;
    let current: Vec<_> = nodes
        .iter()
        .zip(&views)
        .filter_map(|(node, detail)| {
            crate::web::node_diagnosis::current_verdict(node, detail, now, None)
        })
        .collect();
    let mut plugin_states = state.workspace.list_all_plugin_states()?;
    for node in &nodes {
        plugin_states.entry(node.id.clone()).or_default();
    }
    let roles: BTreeMap<_, _> = state.workspace.list_node_roles()?.into_iter().collect();
    let engine = state.engine_state();
    let signer_registry = engine.signer_registry();
    let labs = engine.repository.lab_groups()?;
    let contexts = crate::diagnostics::ConfigContextSource::with_fleet_context(
        &engine.repository,
        Some(&signer_registry),
        &roles,
        &labs,
    );
    let diagnostics = crate::core::operations::evaluate_fleet_with_roles(
        &nodes,
        &plugin_states,
        &roles,
        &state.workspace_child_dir("nodes"),
        &contexts,
    );
    let events = state
        .workspace
        .list_events(RuntimeEventFilter::new(None, "", 6))?;

    Ok(format!(
        r#"{breadcrumb}
{head}
{stats}
{queue}
<div class="section-head"><h2>Fleet</h2><div class="actions"><a class="btn small" href="/nodes">All nodes</a><a class="btn small primary" href="/nodes/new">+ Add node</a></div></div>
{table}
<div class="dashboard-grid">
  {readiness}
  {activity}
</div>"#,
        breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Console Home", "")]),
        head = html::page_head(
            "Fleet overview",
            "Fleet totals reflect the time this page loaded. Reload for an updated summary.",
            r#"<a class="btn" href="/monitor">Monitoring</a> <a class="btn primary" href="/nodes/new">+ Add node</a>"#,
        ),
        stats = summary_stats(&nodes, &current, now),
        queue = attention_queue(&nodes, &views, &current, now),
        table = fleet_table(&nodes, &views, now),
        readiness = readiness_panel(&diagnostics),
        activity = activity_panel(&events, now),
    ))
}

/// Counts of what the workspace knows, with "not judged" kept separate from
/// "judged and fine".
///
/// The tile this replaces read `2/2 checks passing` for every running node,
/// including nodes whose RPC had never once answered. Here a node that has not
/// been judged is counted as not judged, because it is.
fn summary_stats(nodes: &[NodeConfig], current: &[(&NodeHealth, u64)], now: u64) -> String {
    let running = nodes.iter().filter(|node| node.status.is_running()).count();
    let healthy = current
        .iter()
        .filter(|(h, _)| h.state == HealthState::Healthy)
        .count();
    let attention = current
        .iter()
        .filter(|(h, _)| h.state.needs_attention())
        .count();
    let unjudged = nodes.len() - current.len();
    let oldest_verdict = current
        .iter()
        .map(|(h, _)| h.evaluated_seconds_ago(now))
        .max();
    let tone = if attention > 0 {
        " danger"
    } else {
        " positive"
    };
    let freshness = match oldest_verdict {
        Some(age) => format!(
            "oldest current verdict {} old",
            chain_view::duration_label(age)
        ),
        None => "waiting for fresh assessments".to_string(),
    };
    format!(
        r#"<div class="stat-grid" aria-label="Fleet summary">
<div class="stat"><div class="stat-value">{total}</div><div class="stat-label">Nodes</div><div class="stat-detail">{running} with a process running</div></div>
<div class="stat{tone}"><div class="stat-value">{attention}</div><div class="stat-label">Need attention</div><div class="stat-detail">unreachable, stalled, isolated or degraded</div></div>
<div class="stat positive"><div class="stat-value">{healthy}</div><div class="stat-label">Healthy</div><div class="stat-detail">answering and keeping up</div></div>
<div class="stat"><div class="stat-value">{unjudged}</div><div class="stat-label">No current verdict</div><div class="stat-detail">{freshness}</div></div>
</div>"#,
        total = nodes.len(),
        freshness = html::escape(&freshness),
    )
}

/// The nodes that need someone, worst first.
///
/// Ordered by the state machine's own precedence, which is the order the guard
/// chain evaluates: `Unreachable` before `Stalled` before `Isolated` before
/// `Degraded`. Within a state, the node that has been there longest leads —
/// it has been broken longest and is the one nobody has looked at.
fn attention_queue(
    nodes: &[NodeConfig],
    views: &[NodeChainDetail],
    current: &[(&NodeHealth, u64)],
    now: u64,
) -> String {
    let namer = |node_id: &str| {
        nodes
            .iter()
            .find(|node| node.id == node_id)
            .map_or_else(|| node_id.to_string(), |node| node.name.clone())
    };
    let mut queue: Vec<_> = current
        .iter()
        .filter(|(health, _)| health.state.needs_attention())
        .collect();
    queue.sort_by_key(|(health, _)| (health.state, health.since_unix));

    if queue.is_empty() {
        return quiet_queue(views, now);
    }

    let rows = queue
        .iter()
        .map(|(health, ttl)| {
            let id = html::urlencoding_lite(&health.node_id);
            format!(
                r#"<li data-sample-ttl="{ttl}">
<div>
  <div class="actions">{badge}<a href="/nodes/{id}?tab=tab-status">{name}</a><span class="muted">for {held}</span></div>
  <p>{reason}{cause}</p>
</div>
{next}
</li>"#,
                badge = chain_view::health_badge(health.state),
                name = html::escape(&namer(&health.node_id)),
                held = html::escape(&chain_view::duration_label(health.held_for_seconds(now))),
                reason = chain_view::assessment_text(&health.reason),
                cause = health
                    .cause
                    .as_deref()
                    .map(|cause| format!(" {}", chain_view::assessment_text(cause)))
                    .unwrap_or_default(),
                next = chain_view::next_step(&health.node_id, &health.next),
            )
        })
        .collect::<String>();

    format!(
        r#"<section class="surface">
<div class="section-head"><h2>Needs attention</h2><span class="muted">{count} of {total} nodes</span></div>
<ul class="activity-list">{rows}</ul>
</section>"#,
        count = queue.len(),
        total = views.len(),
    )
}

/// What an empty queue says.
///
/// Not "all systems operational". The workspace can state what it checked and
/// when it last checked; it cannot state that nothing is wrong with something
/// it has not looked at, and the difference is the whole reason this page was
/// rewritten.
fn quiet_queue(views: &[NodeChainDetail], now: u64) -> String {
    if views.is_empty() {
        return html::empty_state(
            "No nodes registered",
            "Add a node to bring its configuration, process supervision and chain state into this workspace.",
            r#"<a class="btn primary" href="/nodes/new">+ Add node</a>"#,
        );
    }
    let judged = views.iter().filter(|d| d.view.health.is_some()).count();
    // Include historical assessments here. The summary counts only current
    // verdicts and should not obscure how old the other assessments are.
    let oldest = views
        .iter()
        .filter_map(|d| d.view.health.as_ref())
        .map(|health| health.evaluated_at_unix)
        .filter(|at| *at <= now)
        .min();
    let checked = match oldest {
        Some(at) => format!("oldest verdict {}", time::relative(at, now)),
        None if judged > 0 => "check the verdict timestamps".to_string(),
        None => "nothing has been judged yet".to_string(),
    };
    format!(
        r#"<section class="surface">
<div class="section-head"><h2>Needs attention</h2><span class="muted">{checked}</span></div>
<p class="muted">No active alert at page load. {judged} of {total} nodes have a recorded assessment. Check each node for fresh readings.</p>
</section>"#,
        checked = html::escape(&checked),
        total = views.len(),
    )
}

/// Every node, on its two independent axes.
///
/// **Process** is what the supervisor sees; **chain** is what the node says
/// when asked. `Running` and `Stalled` together is a legal, expensive state and
/// the failure this workspace exists to catch, so the two are never fused into
/// one badge.
fn fleet_table(nodes: &[NodeConfig], views: &[NodeChainDetail], now: u64) -> String {
    if nodes.is_empty() {
        return html::empty_state(
            "No nodes registered",
            "Add a node to bring its configuration, process supervision and chain state into this workspace.",
            r#"<a class="btn primary" href="/nodes/new">+ Add node</a>"#,
        );
    }
    let rows = nodes
        .iter()
        .zip(views)
        .map(|(node, detail)| {
            let (health,chain)=chain_view::fleet_cells(node,Some(detail),now);
            let id = html::urlencoding_lite(&node.id);
            format!(
                r#"<tr data-node-id="{raw_id}">
<td data-label="Node"><div><a class="node-name" href="/nodes/{id}">{name}</a></div><div class="muted mono">{client} · {network}</div></td>
<td data-label="Process">{status}</td>
<td data-label="Chain health">{health}</td>
<td data-label="Block index">{chain}</td>
<td data-label="Actions"><div class="row-actions"><a class="btn small primary" href="/nodes/{id}?tab=tab-status">Health</a><a class="btn small" href="/logs?node={id}">Logs</a></div></td>
</tr>"#,
                raw_id = html::escape(&node.id),
                name = html::escape(&node.name),
                client = html::escape(&node.node_type.to_string()),
                network = html::escape(&node.network.to_string()),
                status = html::status_badge(node.status.label()),
            )
        })
        .collect::<String>();
    format!(
        r#"<table class="dashboard-table">
<thead><tr><th scope="col">Node</th><th scope="col">Process</th><th scope="col">Chain health</th><th scope="col">Block index</th><th scope="col">Actions</th></tr></thead>
<tbody>{rows}</tbody>
</table>"#
    )
}

fn readiness_panel(diagnostics: &FleetDiagnostics) -> String {
    if !diagnostics.evaluated() {
        return r#"<section class="surface">
<div class="section-head"><h2>Configuration readiness</h2><a href="/operations">Full report</a></div>
<p class="muted">Whether each node could start cleanly — ports, binaries, plugins. Separate from chain health, which is what a node says once it has started.</p>
<div class="readiness-score"><strong>not evaluated</strong><span>no nodes registered</span></div>
<ul class="issue-list"><li><span>No node is registered, so configuration readiness was not checked.</span><span class="tone-info">not checked</span></li></ul>
</section>"#
            .to_string();
    }
    let issues = diagnostics
        .nodes
        .iter()
        .filter(|node| node.critical_count() > 0 || node.warning_count() > 0)
        .take(4)
        .map(|node| {
            format!(
                r#"<li><a href="/nodes/{id}">{name}</a><span>{critical} critical · {warnings} warning</span></li>"#,
                id = html::urlencoding_lite(&node.node_id),
                name = html::escape(&node.node_name),
                critical = node.critical_count(),
                warnings = node.warning_count(),
            )
        })
        .collect::<String>();
    let issues = if issues.is_empty() {
        r#"<li><span>Every registered node is launch-ready.</span><span class="tone-info">clear</span></li>"#.to_string()
    } else {
        issues
    };
    format!(
        r#"<section class="surface">
<div class="section-head"><h2>Configuration readiness</h2><a href="/operations">Full report</a></div>
<p class="muted">Whether each node could start cleanly — ports, binaries, plugins. Separate from chain health, which is what a node says once it has started.</p>
<div class="readiness-score"><strong>{score}/100</strong><span>{ready} nodes ready</span></div>
<progress max="100" value="{score}">{score}%</progress>
<ul class="issue-list">{issues}</ul>
</section>"#,
        score = diagnostics.score,
        ready = diagnostics.ready_nodes,
    )
}

fn activity_panel(events: &[RuntimeEvent], now: u64) -> String {
    let rows = events
        .iter()
        .map(|event| {
            let node = event.node_name.as_deref().unwrap_or("Workspace");
            format!(
                r#"<li><div><strong>{kind}</strong><p>{node} · {message}</p></div><span class="muted">{when}</span></li>"#,
                kind = html::escape(event.kind.label()),
                node = html::escape(&super::events::journal_text(node)),
                message = html::escape(&super::events::journal_text(&event.message)),
                when = html::escape(&time::relative(event.occurred_at_unix, now)),
            )
        })
        .collect::<String>();
    let rows = if rows.is_empty() {
        r#"<li><div><strong>No recent events</strong><p>The journal is quiet.</p></div></li>"#
            .to_string()
    } else {
        rows
    };
    format!(
        r#"<section class="surface">
<div class="section-head"><h2>Recent activity</h2><a href="/events">All events</a></div>
<ul class="activity-list">{rows}</ul>
</section>"#
    )
}
