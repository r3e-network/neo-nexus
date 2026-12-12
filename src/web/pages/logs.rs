//! Logs: the supervised output of one node, with the same pattern diagnosis the
//! CLI support bundle runs. Read-only viewing is the default — truncating log
//! files requires a deliberate POST with explicit confirmation.

use axum::{
    extract::{Query, RawQuery, State},
    http::{header, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
};

use crate::{
    core::{
        operations::format_bytes,
        runtime::{log_path_for, LogDiagnosis, LogLine, LogReader, LogSnapshot},
    },
    types::NodeConfig,
};

use super::super::{html, WebState};

/// How much of the tail to read. A supervised node can outwrite the page, so the
/// window is stated rather than hidden.
const READ_BUDGET_BYTES: usize = 256 * 1024;
const DEFAULT_VISIBLE_LINES: usize = 200;
const MAX_VISIBLE_LINES: usize = 2_000;

#[derive(Default, serde::Deserialize)]
pub struct LogQuery {
    #[serde(default)]
    node: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    level: String,
    #[serde(default)]
    lines: String,
}

pub async fn logs(
    State(state): State<WebState>,
    RawQuery(flash): RawQuery,
    Query(params): Query<LogQuery>,
) -> Response {
    let body = tokio::task::spawn_blocking(move || match state.workspace.list_nodes() {
        Ok(nodes) => render_body(&state, &nodes, &params),
        Err(error) => html::note(&format!("failed to load nodes: {error}")),
    })
    .await
    .unwrap_or_else(|_| html::note("Log reader unavailable."));
    Html(html::layout(
        "Logs",
        "logs",
        html::flash(flash.as_deref()),
        &body,
    ))
    .into_response()
}

/// Download the redacted tail of the selected node's log as plain text.
pub async fn download_logs(
    State(state): State<WebState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Query(params): Query<LogQuery>,
) -> Response {
    let nodes = match state.workspace.list_nodes() {
        Ok(nodes) => nodes,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to load nodes: {error}"),
            )
                .into_response();
        }
    };
    let Some(selected) = nodes.iter().find(|node| node.id == id) else {
        return (StatusCode::NOT_FOUND, format!("node {id} was not found")).into_response();
    };
    let log_path = log_path_for(state.workspace_child_dir("logs"), selected);
    let snapshot = match LogReader::snapshot(&log_path, READ_BUDGET_BYTES) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to read log: {error}"),
            )
                .into_response();
        }
    };
    let visible = visible_lines(&params.lines);
    let (_, shown) = matching_tail(&snapshot, &params, visible);
    let body = numbered_lines(&shown);

    let slug = super::nodes::sanitize_k8s_slug(&selected.name);
    let filename = format!("node-{slug}.log");
    let mut response = body.into_response();
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    if let Ok(val) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, val);
    }
    response
}

/// The confirmation page for the one destructive action on this page.
///
/// Reaching it is a GET, so the operator arrives here by choosing to, and the
/// deletion itself is the POST that follows. Nothing about the confirmation
/// depends on scripting.
pub async fn clear_logs_confirmation(
    State(state): State<WebState>,
    Query(params): Query<LogQuery>,
) -> Response {
    let nodes = match state.workspace.list_nodes() {
        Ok(nodes) => nodes,
        Err(error) => {
            let body = html::notice("danger", &format!("failed to load nodes: {error}"));
            return Html(html::layout("Clear logs", "logs", "", &body)).into_response();
        }
    };
    // The node the operator was reading is remembered, so the page they land
    // on is about the stream they were looking at. The deletion itself clears
    // the whole directory either way, and the page says so.
    let selected = pick_node(&nodes, &params.node);
    let body = clear_logs_confirmation_page(selected);
    Html(html::layout("Clear logs", "logs", "", &body)).into_response()
}

fn render_body(state: &WebState, nodes: &[NodeConfig], params: &LogQuery) -> String {
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Logs", "")]);
    let head = html::page_head(
        "Logs",
        "Search recent node output, review diagnostics and download masked logs.",
        r#"<a class="btn" href="/monitor">Health Metrics</a> <a class="btn" href="/alerts">🚨 Alarms</a>"#,
    );

    let Some(selected) = pick_node(nodes, &params.node) else {
        if !params.node.trim().is_empty() {
            return format!(
                "{breadcrumb}{head}{}<a class=\"btn\" href=\"/logs\">Choose a node</a>",
                html::notice("warn", "The selected node no longer exists.")
            );
        }
        return format!(
            "{breadcrumb}\n{head}\n{}",
            html::empty_state(
                "No instances registered",
                "Register a node instance to give this workspace a log stream to read.",
                r#"<a class="btn primary" href="/nodes/new">Launch an instance</a>"#,
            )
        );
    };

    let log_stream_name = format!("neonexus/nodes/{}", selected.name);
    let log_stream_breadcrumb =
        html::breadcrumb(&[("NeoNexus", "/"), ("Logs", "/logs"), (&log_stream_name, "")]);

    let visible = visible_lines(&params.lines);
    let log_path = log_path_for(state.workspace_child_dir("logs"), selected);
    let enc_id = html::urlencoding_lite(&selected.id);
    let mut dl_query = Vec::new();
    if !params.query.trim().is_empty() {
        dl_query.push(format!(
            "query={}",
            html::urlencoding_lite(params.query.trim())
        ));
    }
    if !params.level.trim().is_empty() {
        dl_query.push(format!(
            "level={}",
            html::urlencoding_lite(params.level.trim())
        ));
    }
    if !params.lines.trim().is_empty() {
        dl_query.push(format!(
            "lines={}",
            html::urlencoding_lite(&visible.to_string())
        ));
    }
    let dl_suffix = if dl_query.is_empty() {
        String::new()
    } else {
        format!("?{}", dl_query.join("&"))
    };
    let download_link = format!(
        r#"<a class="btn" href="/nodes/{enc_id}/logs/download{dl_suffix}" download>Download log</a>"#
    );
    let clear_node_form = format!(
        r#"<form method="post" action="/nodes/{enc_id}/logs/clear" data-confirm="Clear the log file for this node? This cannot be undone." style="display:inline;"><button class="btn danger" type="submit">Clear this node's log</button></form>"#
    );
    format!(
        r#"{breadcrumb}
{head}
<div class="panel" style="margin-bottom: 14px; padding: 12px 16px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 8px;">
    <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px; flex-wrap: wrap; gap: 8px;">
        <span style="font-size: 11px; font-weight: 600; text-transform: uppercase; color: var(--muted);">Instance Log Streams:</span>
        <div class="mono muted" style="font-size: 11px;">Read from the workspace log directory. Secrets are masked before display.</div>
    </div>
    <div class="actions" style="display: flex; gap: 8px; flex-wrap: wrap; align-items: center;">
        {picker}
        {download_link}
        {clear_node_form}
        {clear_button}
    </div>
</div>
{filters}
<div class="actions">
    <a class="btn small" data-log-refresh href="/logs?node={enc_id}{refresh_filters}">Refresh</a>
    <button type="button" class="btn small" data-log-toggle aria-pressed="false" hidden>Auto-refresh every 5s</button>
    <span class="muted" role="status" data-log-status>Snapshot</span>
</div>
<section data-log-node="{enc_id}">{content}</section>"#,
        refresh_filters = html::escape(&dl_suffix.replace('?', "&")),
        breadcrumb = log_stream_breadcrumb,
        head = head,
        picker = node_picker(nodes, selected),
        download_link = download_link,
        clear_node_form = clear_node_form,
        clear_button = clear_logs_link(&enc_id),
        filters = html::typed_filter_form(
            "/logs",
            &[("node", &selected.id)],
            &[
                html::FilterControl::Select {
                    label: "Level",
                    name: "level",
                    selected: &params.level,
                    options: &[
                        ("", "All levels"),
                        ("warn", "Warnings & errors"),
                        ("error", "Errors only"),
                    ],
                },
                html::FilterControl::Search {
                    label: "Filter pattern",
                    name: "query",
                    value: &params.query,
                    placeholder: "e.g. error, panic, timeout",
                },
                html::FilterControl::Number {
                    label: "Max lines",
                    name: "lines",
                    value: &visible.to_string(),
                    min: 1,
                    max: MAX_VISIBLE_LINES,
                },
            ],
        ),
        content = render_log(selected, &log_path, params, visible),
    )
}

/// Plain links: switching nodes is a GET, so it works with JavaScript off and
/// the result stays bookmarkable. The id travels, the name is what is read.
fn node_picker(nodes: &[NodeConfig], selected: &NodeConfig) -> String {
    nodes
        .iter()
        .map(|node| {
            let current = if node.id == selected.id {
                " primary"
            } else {
                ""
            };
            format!(
                r#"<a class="btn small{current}" href="/logs?node={}">{}</a>"#,
                html::urlencoding_lite(&node.id),
                html::escape(&node.name)
            )
        })
        .collect()
}

fn pick_node<'a>(nodes: &'a [NodeConfig], wanted: &str) -> Option<&'a NodeConfig> {
    let wanted = wanted.trim();
    if wanted.is_empty() {
        return nodes.first();
    }
    nodes
        .iter()
        .find(|node| node.id == wanted)
        .or_else(|| nodes.iter().find(|node| node.name == wanted))
}

fn visible_lines(raw: &str) -> usize {
    raw.trim()
        .parse::<usize>()
        .unwrap_or(DEFAULT_VISIBLE_LINES)
        .clamp(1, MAX_VISIBLE_LINES)
}

fn matches_level(line: &str, level: &str) -> bool {
    let lower = level.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    let line_lower = line.to_ascii_lowercase();
    match lower.as_str() {
        "error" => {
            line_lower.contains("error")
                || line_lower.contains("fatal")
                || line_lower.contains("panic")
        }
        "warn" => {
            line_lower.contains("warn")
                || line_lower.contains("error")
                || line_lower.contains("fatal")
                || line_lower.contains("panic")
        }
        _ => true,
    }
}

fn render_log(
    node: &NodeConfig,
    log_path: &std::path::Path,
    params: &LogQuery,
    visible: usize,
) -> String {
    let snapshot = match LogReader::snapshot(log_path, READ_BUDGET_BYTES) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            return html::note(&format!("failed to read {}: {error}", log_path.display()))
        }
    };
    let diagnosis = LogReader::diagnose(&snapshot);
    let (matching, shown) = matching_tail(&snapshot, params, visible);

    let stream_header = format!(
        r#"<div class="aws-log-header" style="margin-top: 18px; margin-bottom: 10px;">
            <div style="display: flex; align-items: center; gap: 8px;">
                <strong style="color: #fff; font-size: 13px;">Log Stream: {}</strong>
            </div>
            <span class="mono muted" style="font-size: 11px;">Path: {}</span>
        </div>"#,
        html::escape(&node.name),
        html::escape(&snapshot.path.display().to_string())
    );

    format!(
        r#"{stream_header}
{tiles}
{diagnosis}
{body}"#,
        stream_header = stream_header,
        tiles = html::cards(&[
            ("Size", format_bytes(snapshot.bytes)),
            ("Lines", snapshot.lines.len().to_string()),
            ("Matching", matching.to_string()),
            ("Diagnosis", diagnosis.status.label().to_string()),
        ]),
        diagnosis = diagnosis_panel(&diagnosis),
        body = log_body(node, &shown, snapshot.truncated, params),
    )
}

// Search the same masked representation used by display and download.
// Retain only the requested tail, even for a window with many short lines.
fn matching_tail(
    snapshot: &LogSnapshot,
    params: &LogQuery,
    visible: usize,
) -> (usize, Vec<LogLine>) {
    let query = params.query.trim().to_ascii_lowercase();
    let mut matching = 0;
    let mut shown = Vec::new();
    for (index, line) in snapshot.lines.iter().enumerate().rev() {
        if query.is_empty() && params.level.trim().is_empty() && shown.len() == visible {
            matching += index + 1;
            break;
        }
        let text = crate::redaction::redact_sensitive_text(line);
        if (!query.is_empty() && !text.to_ascii_lowercase().contains(&query))
            || !matches_level(&text, &params.level)
        {
            continue;
        }
        matching += 1;
        if shown.len() < visible {
            shown.push(LogLine {
                number: index + 1,
                text,
            });
        }
    }
    shown.reverse();
    (matching, shown)
}

fn numbered_lines(lines: &[LogLine]) -> String {
    lines
        .iter()
        .map(|line| format!("{:>6} | {}\n", line.number, line.text))
        .collect()
}

fn log_body(node: &NodeConfig, lines: &[LogLine], truncated: bool, params: &LogQuery) -> String {
    if lines.is_empty() {
        // Two different empties: the instance has written nothing, or the
        // search matched nothing. The second has a way out the first does not.
        let (title, body, actions) =
            if params.query.trim().is_empty() && params.level.trim().is_empty() {
                (
                    "No log output yet",
                    format!("{} has not written anything to its log yet.", node.name),
                    String::new(),
                )
            } else {
                (
                    "No matching lines",
                    format!("No line in {}'s log matches the active filter.", node.name),
                    format!(
                        r#"<a class="btn" href="/logs?node={}">Clear the search</a>"#,
                        html::urlencoding_lite(&node.id)
                    ),
                )
            };
        return format!(
            "{}\n{}",
            html::empty_state(title, &body, &actions),
            truncation_note(truncated)
        );
    }
    let text = numbered_lines(lines);
    format!(
        "{}\n{}",
        html::text_block(&text),
        truncation_note(truncated)
    )
}

fn truncation_note(truncated: bool) -> String {
    if truncated {
        html::note("Only complete lines from the last 256 KiB are shown. Read the log file on the node host for older entries.")
    } else {
        String::new()
    }
}

fn diagnosis_panel(diagnosis: &LogDiagnosis) -> String {
    if diagnosis.findings.is_empty() {
        return format!("<h2>Diagnosis</h2>\n{}", html::note(&diagnosis.summary));
    }
    let rows = diagnosis
        .findings
        .iter()
        .map(|finding| {
            html::row(&[
                html::cell(finding.status.label()),
                html::cell(&finding.label),
                html::cell(&finding.line_number.to_string()),
                html::cell(&crate::redaction::redact_sensitive_text(&finding.excerpt)),
                html::cell(&finding.recommendation),
            ])
        })
        .collect::<Vec<_>>();
    format!(
        "<h2>Diagnosis</h2>\n{}\n{}",
        html::note(&diagnosis.summary),
        html::table(
            &["Severity", "Pattern", "Line", "Excerpt", "Recommendation"],
            &rows
        )
    )
}

/// Keep the selected stream when returning from workspace cleanup.
fn clear_logs_link(enc_id: &str) -> String {
    format!(r#"<a class="btn danger" href="/logs/clear?node={enc_id}">Clear all logs</a>"#)
}

/// The destructive action needs a confirmation step of its own.
///
/// This used to be a single button whose `onclick="return confirm(...)"` was
/// the only thing standing between the operator and the deletion. The content
/// security policy pins `script-src` to a hash of the one bundled script and
/// allows no `'unsafe-inline'`, so the browser refused to run that inline
/// handler outright — the prompt never appeared and the form posted straight
/// through, deleting every log file in the workspace.
///
/// The confirmation is therefore a server-rendered page, reached by GET and
/// completed by POST. It works with scripting disabled, and it can state what
/// exactly is about to be destroyed.
fn clear_logs_confirmation_page(selected: Option<&NodeConfig>) -> String {
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Logs", "/logs"), ("Clear", "")]);
    let head = html::page_head(
        "Clear all logs?",
        "This permanently clears saved log output across the workspace.",
        "",
    );
    // The action clears the whole directory, so the page must not read as
    // though it were about the stream of a single instance.
    let scope = match selected {
        Some(node) => format!(
            "Registered node and NeoFS log files will be truncated, for all instances including {}. Running processes can continue writing. Other .log files directly in the logs directory will be removed. This cannot be undone.",
            node.name
        ),
        None => "All registered streams will be cleared. Other .log files directly in the logs directory will be removed. This cannot be undone.".to_string(),
    };
    let cancel = match selected {
        Some(node) => format!("/logs?node={}", html::urlencoding_lite(&node.id)),
        None => "/logs".to_string(),
    };
    // The node travels with the POST, so the operator lands back on the
    // stream they were reading rather than on the first one.
    let carried = match selected {
        Some(node) => format!(
            r#"<input type="hidden" name="node" value="{}">"#,
            html::escape(&node.id)
        ),
        None => String::new(),
    };
    format!(
        r#"{breadcrumb}
{head}
{detail}
<form method="post" action="/logs">
<div class="form-actions">
<button class="danger" type="submit">Clear all log files</button>
<a class="btn" href="{cancel}">Cancel</a>
{pending}
</div>
{carried}
</form>"#,
        breadcrumb = breadcrumb,
        head = head,
        detail = html::notice("danger", &scope),
        cancel = cancel,
        carried = carried,
        // Truncating every log file in the workspace is not instant, and the
        // operator must not click twice wondering whether the first landed.
        pending = html::pending_marker("Clearing…"),
    )
}
