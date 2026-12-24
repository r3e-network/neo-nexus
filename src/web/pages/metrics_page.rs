//! Metrics: the workspace metrics snapshot as text, plus the Prometheus
//! exposition the release pipeline already consumes.
//!
//! Every reading comes from the server's one long-lived [`MetricsStore`]. This
//! page used to build its own `MetricsCollector::new(Duration::ZERO)` and
//! refresh it immediately, which is two `sysinfo` samples inside the 200 ms
//! minimum CPU interval — so its CPU figure was the constructor's first
//! reading, every time, on every surface that did the same.

use axum::{
    extract::State,
    response::{Html, IntoResponse, Response},
};

use crate::{metrics::MetricsSnapshot, types::NodeConfig};

use super::super::{html, WebState};

pub async fn metrics(State(state): State<WebState>) -> Response {
    crate::web::control::blocking_read(move || match render(&state) {
        Ok(body) => Html(html::layout("Metrics", "metrics", "", &body)).into_response(),
        Err(_) => Html(html::layout(
            "Metrics",
            "metrics",
            html::Flash::danger("Metrics unavailable. Check the workspace and retry.".to_owned()),
            "",
        ))
        .into_response(),
    })
    .await
}

fn render(state: &WebState) -> anyhow::Result<String> {
    let (nodes, snapshot) = workspace_snapshot(state)?;
    let prom = crate::web::api::metrics_exposition(state, &nodes, &snapshot)?;
    Ok(format!(
        r#"<h1>Metrics</h1>
<h2>Snapshot</h2>
<pre>{text}</pre>
<h2>Prometheus</h2>
<pre>{prom}</pre>
<p class="muted">Scrape the same exposition from <code>/api/metrics-prometheus</code>.</p>"#,
        text = html::escape(snapshot.to_cli_text().trim_end()),
        prom = html::escape(prom.trim_end()),
    ))
}

/// The server's current reading, shared with the JSON API and every page.
pub fn collect_snapshot(state: &WebState) -> anyhow::Result<MetricsSnapshot> {
    Ok(workspace_snapshot(state)?.1)
}

/// Read configuration once. A cached host sample can still refer to a
/// process that stopped or was replaced since the last supervision tick.
pub(crate) fn workspace_snapshot(
    state: &WebState,
) -> anyhow::Result<(Vec<NodeConfig>, MetricsSnapshot)> {
    let nodes = state.workspace.list_nodes()?;
    let mut snapshot = state.metrics().snapshot(&nodes);
    let active = nodes
        .iter()
        .filter(|n| n.status.is_running())
        .filter_map(|n| Some((n.id.as_str(), n.pid?)))
        .collect::<std::collections::HashMap<_, _>>();
    let current = crate::web::time::now_unix()
        .checked_sub(snapshot.captured_at_unix)
        .is_some_and(|age| age <= crate::metrics::PROCESS_MAX_AGE);
    let boundaries = state
        .engine_state()
        .repository
        .process_boundaries(None, snapshot.captured_at_unix)?;
    let matches = |id: &str, pid: u32| {
        current && active.get(id) == Some(&pid) && !boundaries.contains_key(id)
    };
    snapshot
        .node_processes
        .retain(|row| matches(&row.node_id, row.pid));
    snapshot
        .missing_processes
        .retain(|row| matches(&row.node_id, row.pid));
    Ok((nodes, snapshot))
}
