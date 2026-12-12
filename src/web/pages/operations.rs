//! Fleet readiness: one focused view of launch and operational findings.

use axum::{
    extract::State,
    response::{Html, IntoResponse, Response},
};

use crate::core::operations::evaluate_fleet_with_roles;

use super::super::{html, WebState};

pub async fn operations(
    State(state): State<WebState>,
    axum::extract::RawQuery(flash): axum::extract::RawQuery,
) -> Response {
    let flash = html::flash(flash.as_deref());
    match render(&state) {
        Ok(body) => Html(html::layout("Operations", "operations", &flash, &body)).into_response(),
        Err(error) => Html(html::layout(
            "Operations",
            "operations",
            html::Flash::danger(format!("failed to load operations data: {error}")),
            "",
        ))
        .into_response(),
    }
}

fn render(state: &WebState) -> anyhow::Result<String> {
    let workspace = &state.workspace;
    let nodes = workspace.list_nodes()?;
    let roles: std::collections::BTreeMap<_, _> =
        workspace.list_node_roles()?.into_iter().collect();
    let mut plugin_states = workspace.list_all_plugin_states()?;
    for node in &nodes {
        plugin_states.entry(node.id.clone()).or_default();
    }
    let diagnostics = evaluate_fleet_with_roles(
        &nodes,
        &plugin_states,
        &roles,
        &state.workspace_child_dir("nodes"),
    );
    let readiness = diagnostics_text(&diagnostics);
    let smoke_node_inputs = nodes
        .iter()
        .map(|node| {
            format!(
                r#"<input type="hidden" name="node_ids" value="{}">"#,
                html::escape(&node.id)
            )
        })
        .collect::<String>();
    let smoke_disabled = if nodes.is_empty() { " disabled" } else { "" };

    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Operations", "")]);
    let head = html::page_head(
        "Operations",
        "Whether each node could start cleanly, and the artifacts to hand someone when one did not.",
        r#"<a class="btn" href="/events">Journal</a> <a class="btn" href="/monitor">Host health</a> <a class="btn primary" href="/nodes">Nodes</a>"#,
    );

    // Every artifact below was implemented, tested and reachable only from the
    // CLI — including the support bundle, whose whole purpose is to be handed
    // to someone else by the operator who is least likely to have a shell.
    let ssm_bar = format!(
        r#"<div class="aws-action-bar" style="display: flex; align-items: center; justify-content: space-between; margin-bottom: 14px; padding: 10px 14px; flex-wrap: wrap; gap: 8px;">
        <div style="display: flex; align-items: center; gap: 8px; flex-wrap: wrap;">
            <span style="font-size: 11px; font-weight: 600; text-transform: uppercase; color: var(--muted);">Produce:</span>
            <form method="post" action="/operations/support-bundle" style="display: inline; margin: 0;">
                <button class="btn small primary" type="submit" title="Readiness, integrity, metrics and a redacted log diagnosis, checksummed — the thing to attach to a ticket">Support bundle</button>
                {support_bundle_pending}
            </form>
            <form method="post" action="/operations/readiness-report" style="display: inline; margin: 0;">
                <button class="btn small" type="submit" title="Write the readiness findings below to a file, as text and JSON">Readiness report</button>
                {readiness_report_pending}
            </form>
            <form method="post" action="/operations/integrity-check" style="display: inline; margin: 0;">
                <button class="btn small" type="submit" title="Check the workspace database itself: schema, indexes, foreign keys">Check the workspace database</button>
                {integrity_check_pending}
            </form>
            <span style="font-size: 11px; font-weight: 600; text-transform: uppercase; color: var(--muted); margin-left: 6px;">Fleet:</span>
            <form method="post" action="/nodes/batch-action" style="display: inline; margin: 0;">
                <input type="hidden" name="action" value="smoke">
                {smoke_node_inputs}
                <button class="btn small" type="submit" title="Check every node's binary and RPC socket now"{smoke_disabled}>Check every node</button>
            </form>
            <a class="btn small" href="/api/fleet" download="fleet-inventory.json" title="Download the fleet inventory as JSON">Inventory (JSON)</a>
        </div>
        <div class="muted" style="font-size: 11px;">
            Artifacts are written beside the workspace and recorded in the journal.
        </div>
    </div>"#,
        // Each of these reads the whole workspace, writes a file and checksums
        // it. The operator used to click and watch nothing happen.
        support_bundle_pending = html::pending_marker("Collecting…"),
        readiness_report_pending = html::pending_marker("Writing…"),
        integrity_check_pending = html::pending_marker("Checking…"),
    );

    let opsitems_table = render_opsitems_table(&diagnostics);

    Ok(format!(
        r#"{breadcrumb}
{head}
{stats}
{ssm_bar}
<section class="surface">
    <div class="section-head">
        <h2>Operational Findings</h2>
        <a href="/events">Open Event Journal</a>
    </div>
    {opsitems_table}
</section>
<details style="margin-top: 16px;">
    <summary style="cursor: pointer; font-size: 12px; color: var(--muted);">Raw Diagnostic Evidence</summary>
    <pre>{readiness}</pre>
</details>"#,
        breadcrumb = breadcrumb,
        head = head,
        stats = html::cards(&[
            ("Fleet score", format!("{}/100", diagnostics.score)),
            ("Ready instances", diagnostics.ready_nodes.to_string()),
            ("Warning findings", diagnostics.warning_count.to_string()),
            ("Critical findings", diagnostics.critical_count.to_string()),
        ]),
        ssm_bar = ssm_bar,
        opsitems_table = opsitems_table,
        readiness = html::escape(readiness.trim_end()),
    ))
}

fn render_opsitems_table(diagnostics: &crate::diagnostics::FleetDiagnostics) -> String {
    let mut rows = Vec::new();
    let mut count = 0;
    for node in &diagnostics.nodes {
        for check in &node.checks {
            if check.severity == crate::diagnostics::CheckSeverity::Critical
                || check.severity == crate::diagnostics::CheckSeverity::Warning
            {
                count += 1;
                let id_cell = format!(
                    r#"<span class="mono" style="font-size: 11px;">ops-{:03}</span>"#,
                    count
                );
                let node_cell = format!(
                    r#"<a href="/nodes/{}" style="font-weight: 600;">{}</a>"#,
                    html::urlencoding_lite(&node.node_id),
                    html::escape(&node.node_name)
                );
                let sev_badge = match check.severity {
                    crate::diagnostics::CheckSeverity::Critical => {
                        r#"<span class="badge error">▲ CRITICAL</span>"#
                    }
                    crate::diagnostics::CheckSeverity::Warning => {
                        r#"<span class="badge event-warning">▲ WARNING</span>"#
                    }
                    _ => r#"<span class="badge">INFO</span>"#,
                };
                let action_cell = format!(
                    r#"<a class="btn small" href="{}" title="{}">{}</a>"#,
                    check.resolution.href(&node.node_id, html::urlencoding_lite),
                    html::escape(check.resolution.hint()),
                    check.resolution.action_label()
                );
                rows.push(html::row(&[
                    html::raw_cell(&id_cell),
                    html::raw_cell(&node_cell),
                    html::raw_cell(sev_badge),
                    html::cell(check.title),
                    html::cell(&check.detail),
                    html::raw_cell(r#"<span class="badge starting">● OPEN</span>"#),
                    html::raw_cell(&action_cell),
                ]));
            }
        }
    }

    if rows.is_empty() {
        r#"<div class="notice ok" role="status" style="margin: 12px 0;"><strong>All Systems Operational</strong> — All status checks and operational configurations pass. No open operational findings requiring remediation.</div>"#.to_string()
    } else {
        html::table(
            &[
                "OpsItem ID",
                "Resource",
                "Severity",
                "Title",
                "Finding Detail",
                "Status",
                "Remediation Action",
            ],
            &rows,
        )
    }
}

fn diagnostics_text(diagnostics: &crate::diagnostics::FleetDiagnostics) -> String {
    let mut lines = vec![format!(
        "fleet score {}/100 — {} nodes ready, {} warnings, {} critical findings",
        diagnostics.score,
        diagnostics.ready_nodes,
        diagnostics.warning_count,
        diagnostics.critical_count,
    )];
    for node in &diagnostics.nodes {
        if node.critical_count() > 0 || node.warning_count() > 0 {
            lines.push(format!(
                "{} — score {}, {} warnings, {} critical",
                node.node_name,
                node.score,
                node.warning_count(),
                node.critical_count(),
            ));
        }
    }
    if lines.len() == 1 {
        lines.push("every node is launch-ready".to_string());
    }
    lines.join("\n")
}
