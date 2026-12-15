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
    match render(&state, &ReleaseVerifyDraft::default(), None) {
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

/// What the operator typed into the release verification form.
///
/// Kept so a refusal comes back with the fields as posted: a path with a typo
/// in it is the one thing a message cannot put back.
#[derive(Debug, Clone, Default)]
pub struct ReleaseVerifyDraft {
    pub package_path: String,
    pub trusted_public_key: String,
    pub signature_path: String,
}

/// One verification attempt: what the verifier reported, or why it refused.
pub type ReleaseVerifyOutcome = Result<crate::release_pack::ReleasePackageVerification, String>;

pub(crate) fn render(
    state: &WebState,
    draft: &ReleaseVerifyDraft,
    outcome: Option<&ReleaseVerifyOutcome>,
) -> anyhow::Result<String> {
    let workspace = &state.workspace;
    let nodes = workspace.list_nodes()?;
    let roles: std::collections::BTreeMap<_, _> =
        workspace.list_node_roles()?.into_iter().collect();
    let mut plugin_states = workspace.list_all_plugin_states()?;
    for node in &nodes {
        plugin_states.entry(node.id.clone()).or_default();
    }
    let engine = state.engine_state();
    let signer_registry = engine.signer_registry();
    let labs = engine.repository.lab_groups()?;
    let contexts = crate::diagnostics::ConfigContextSource::with_fleet_context(
        &engine.repository,
        Some(&signer_registry),
        &roles,
        &labs,
    );
    let diagnostics = evaluate_fleet_with_roles(
        &nodes,
        &plugin_states,
        &roles,
        &state.workspace_child_dir("nodes"),
        &contexts,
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
                <button class="btn small" type="submit" title="Run bounded --version/--help probes on every node's installed binary; no RPC call is made"{smoke_disabled}>Probe every binary</button>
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
    let upgrade_reviews =
        crate::core::chain_comparison::upgrade::workspace_reviews(&engine.repository, &nodes)?;
    let bundle_dir = state.workspace_child_dir("export").join("support");
    let bundle_panel = support_bundle_panel(
        &bundle_dir,
        crate::support_bundle::list_support_bundle_archives(&bundle_dir),
    );
    let release_panel = release_panel(draft, outcome);

    Ok(format!(
        r#"{breadcrumb}
{head}
{stats}
{ssm_bar}
{upgrade_panel}
{bundle_panel}
{release_panel}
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
            (
                "Fleet score",
                if diagnostics.evaluated() {
                    format!("{}/100", diagnostics.score)
                } else {
                    "not evaluated".to_string()
                },
            ),
            ("Ready instances", diagnostics.ready_nodes.to_string()),
            ("Warning findings", diagnostics.warning_count.to_string()),
            ("Critical findings", diagnostics.critical_count.to_string()),
        ]),
        ssm_bar = ssm_bar,
        upgrade_panel = upgrade_reviews_panel(&upgrade_reviews),
        bundle_panel = bundle_panel,
        release_panel = release_panel,
        opsitems_table = opsitems_table,
        readiness = html::escape(readiness.trim_end()),
    ))
}

fn support_bundle_panel(
    export_dir: &std::path::Path,
    archives: anyhow::Result<Vec<crate::support_bundle::SupportBundleArchiveListing>>,
) -> String {
    let archives = match archives {
        Err(error) => {
            return html::notice(
                "danger",
                &format!(
                    "The support bundle archives in {} could not be read: {error}",
                    export_dir.display()
                ),
            );
        }
        Ok(archives) if archives.is_empty() => return String::new(),
        Ok(archives) => archives,
    };
    let rows = archives
        .iter()
        .map(|archive| {
            let link = format!(
                r#"<a class="btn small" href="/operations/support-bundles/{}">Download</a>"#,
                html::urlencoding_lite(&archive.file_name)
            );
            html::row(&[
                html::cell(&archive.file_name),
                html::cell(&crate::core::operations::format_bytes(archive.bytes)),
                html::raw_cell(&crate::web::time::time_cell(archive.modified_at_unix)),
                html::raw_cell(&link),
            ])
        })
        .collect::<Vec<_>>();
    format!(
        r#"<section class="surface" style="margin-top: 16px;">
    <div class="section-head">
        <h2>Support bundles</h2>
    </div>
    {}
</section>"#,
        html::table(&["Archive", "Size", "Modified", "Actions"], &rows)
    )
}

fn upgrade_reviews_panel(reviews: &serde_json::Value) -> String {
    let Some(holds) = reviews["scope_holds"]
        .as_array()
        .filter(|holds| !holds.is_empty())
    else {
        return String::new();
    };
    let details = reviews["reviews"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let rows = holds
        .iter()
        .map(|hold| {
            let subject_id = hold["subject"]["node_id"].as_str().unwrap_or_default();
            let subject_name = hold["subject"]["node_name"]
                .as_str()
                .unwrap_or(subject_id);
            let subject = format!(
                r#"<a href="/nodes/{}" style="font-weight: 600;">{}</a>"#,
                html::urlencoding_lite(subject_id),
                html::escape(subject_name)
            );
            let scope = hold["scope"].as_str().unwrap_or("unknown");
            let held = hold["held_nodes"]
                .as_array()
                .map(|nodes| {
                    if nodes.is_empty() {
                        r#"<span class="muted">none</span>"#.to_string()
                    } else {
                        nodes
                            .iter()
                            .filter_map(|node| {
                                node["node_id"].as_str().map(|id| {
                                    let name = node["node_name"].as_str().unwrap_or(id);
                                    format!(
                                        r#"<a href="/nodes/{}">{}</a>"#,
                                        html::urlencoding_lite(id),
                                        html::escape(name)
                                    )
                                })
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                })
                .unwrap_or_else(|| r#"<span class="muted">none</span>"#.to_string());
            let summary = details
                .iter()
                .find(|row| row["node_id"].as_str() == Some(subject_id))
                .and_then(|row| row["review"]["summary"].as_str())
                .unwrap_or_default();
            html::row(&[
                html::raw_cell(&subject),
                html::cell(scope),
                html::raw_cell(&format!(
                    r#"<span class="badge starting">● Pending</span><div class="muted" style="font-size: 11px;">{}</div>"#,
                    html::escape(summary)
                )),
                html::raw_cell(&held),
            ])
        })
        .collect::<Vec<_>>();
    format!(
        r#"<section class="surface" style="margin-top: 16px;">
    <div class="section-head">
        <h2>Runtime upgrade acceptances</h2>
    </div>
    <p class="muted" style="font-size: 12px;">A pending acceptance holds scheduled upgrades for the other nodes on the same client family, network and private-lab scope. Open the subject node to review or abandon it.</p>
    {}
</section>"#,
        html::table(
            &["Subject", "Scope", "Pending review", "Nodes held back"],
            &rows
        )
    )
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
        if diagnostics.nodes.is_empty() {
            // Nothing was evaluated, so nothing can have passed. A workspace
            // with no instances has no checks to fail, and printing a green
            // "All Systems Operational" for it states the opposite of what
            // the page did. The fleet overview already refuses this move.
            return html::notice(
                "warn",
                "No instances are registered, so no status check or operational configuration was evaluated. This is not a clean bill of health: there is nothing to check yet.",
            );
        }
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
    if !diagnostics.evaluated() {
        return "fleet readiness not evaluated — no nodes are registered".to_string();
    }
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

/// The release verification form, and whatever the last attempt reported.
///
/// Verifying a downloaded build was CLI-only, so the operator who had just
/// downloaded one needed a shell on the host to find out whether it was intact.
fn release_panel(draft: &ReleaseVerifyDraft, outcome: Option<&ReleaseVerifyOutcome>) -> String {
    let open = if outcome.is_some() { " open" } else { "" };
    let result = match outcome {
        None => String::new(),
        Some(Ok(verification)) => {
            let authenticity = if verification.publisher_authenticated {
                "the publisher signature was checked against the public key you supplied"
            } else {
                "integrity only — no publisher signature was checked"
            };
            let rows = [
                ("What was checked", authenticity.to_string()),
                ("Package id", verification.package_id.clone()),
                ("Archive", verification.archive_path.display().to_string()),
                ("Archive SHA-256", verification.archive_sha256.clone()),
                ("Archive bytes", verification.archive_bytes.to_string()),
                ("Binary", verification.binary_name.clone()),
                ("Binary SHA-256", verification.binary_sha256.clone()),
                ("Binary bytes", verification.binary_bytes.to_string()),
                ("Manifest", verification.manifest_path.display().to_string()),
                (
                    "Checksum file",
                    verification.checksum_path.display().to_string(),
                ),
            ]
            .into_iter()
            .map(|(label, value)| html::row(&[html::cell(label), html::cell(&value)]))
            .collect::<Vec<_>>();
            format!(
                "{}{}",
                html::notice(
                    "ok",
                    "The verifier finished and reported no difference between this package and its manifest."
                ),
                html::table(&["Field", "Value"], &rows),
            )
        }
        Some(Err(message)) => {
            html::notice("warn", &format!("This package did not verify: {message}"))
        }
    };
    format!(
        r#"<details{open} style="margin-top: 16px;">
    <summary style="cursor: pointer; font-size: 12px; color: var(--muted);">Verify a release package</summary>
    <div class="panel" style="margin-top: 10px; padding: 14px;">
        <p class="muted" style="font-size: 12px; margin-top: 0;">Reads a package on this host — a dist directory, its .manifest.json, or its .zip — and checks the manifest encoding, the archive checksum and size, the checksum file, every ZIP entry name, and the binary's checksum and size. Nothing is written. Supply a trusted Ed25519 public key and a detached signature path to authenticate the publisher as well; leave both blank for integrity only.</p>
        <form method="post" action="/operations/release-verify">
            <div class="grid">
                <label class="field"><span>Package path on this host</span><input class="mono" name="package_path" value="{package}" placeholder="/srv/dist/neo-nexus.manifest.json"></label>
                <label class="field"><span>Trusted Ed25519 public key (base64, optional)</span><input class="mono" name="trusted_public_key" value="{key}"></label>
                <label class="field"><span>Detached signature path (optional)</span><input class="mono" name="signature_path" value="{signature}" placeholder="/srv/dist/neo-nexus.manifest.json.sig"></label>
            </div>
            <div class="form-actions"><button class="btn small" type="submit">Verify package</button>{pending}</div>
        </form>
        {result}
    </div>
</details>"#,
        open = open,
        package = html::escape(&draft.package_path),
        key = html::escape(&draft.trusted_public_key),
        signature = html::escape(&draft.signature_path),
        pending = html::pending_marker("Verifying…"),
        result = result,
    )
}
