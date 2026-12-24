//! Logs: the supervised output of one node, with the same pattern diagnosis the
//! CLI support bundle runs. Read-only viewing is the default — truncating log
//! files requires a deliberate POST with explicit confirmation.

use std::fmt::{self, Write};

use axum::{
    extract::{Path, Query, RawQuery, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
};
use sha2::{Digest, Sha256};

use crate::{
    core::{
        operations::format_bytes,
        runtime::{log_path_for, LogDiagnosis, LogReader, LogSnapshot},
    },
    types::NodeConfig,
};

use super::super::{html, WebState};

/// How much of the tail to read. A supervised node can outwrite the page, so the
/// window is stated rather than hidden.
const READ_BUDGET_BYTES: usize = 256 * 1024;
const MIN_VALIDATOR_BYTES: usize = 32 * 1024;
const DEFAULT_VISIBLE_LINES: usize = 200;
const MAX_VISIBLE_LINES: usize = 2_000;
const LOG_UNAVAILABLE: &str =
    "Log unavailable. Check the workspace log directory and read permissions.";
const NODES_UNAVAILABLE: &str = "The node list is temporarily unavailable. Try again.";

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
    #[serde(default)]
    stream: String,
}

pub async fn logs(
    State(state): State<WebState>,
    RawQuery(flash): RawQuery,
    Query(params): Query<LogQuery>,
    request: Request,
) -> Response {
    // Only one exact tag for a full representation may yield a 304.
    // Release the request and its authentication headers before doing I/O.
    let previous = stream_validator(request);
    if params.stream == "1" {
        // A refresh may only replace the stream that was explicitly requested.
        // Never fall back to the first node or return a full workbench page.
        return crate::web::control::blocking_read(move || {
            let node = match state.workspace.node_by_id(&params.node) {
                Ok(Some(node)) => node,
                Ok(None) => return StatusCode::NOT_FOUND.into_response(),
                Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
            };
            match stream_panel(&state, &node, &params) {
                Ok(panel) => stream_response(panel, previous.as_deref()),
                Err(_) => (StatusCode::SERVICE_UNAVAILABLE, LOG_UNAVAILABLE).into_response(),
            }
        })
        .await;
    }
    crate::web::control::blocking_read(move || {
        let body = match state.workspace.list_nodes() {
            Ok(nodes) => render_body(&state, &nodes, &params),
            Err(_) => html::note(NODES_UNAVAILABLE),
        };
        Html(html::layout(
            "Logs",
            "logs",
            html::flash(flash.as_deref()),
            &body,
        ))
        .into_response()
    })
    .await
}

/// Download the redacted tail of the selected node's log as plain text.
pub async fn download_logs(
    State(state): State<WebState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    Query(params): Query<LogQuery>,
) -> Response {
    crate::web::control::blocking_read(move || download(&state, &id, params)).await
}

fn download(state: &WebState, id: &str, params: LogQuery) -> Response {
    let selected = match state.workspace.node_by_id(id) {
        Ok(Some(node)) => node,
        Ok(None) => return (StatusCode::NOT_FOUND, "Node not found.").into_response(),
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, NODES_UNAVAILABLE).into_response(),
    };
    if !valid_level(&params.level) {
        return (
            StatusCode::BAD_REQUEST,
            "Choose a log level of warn or error, or leave it empty.",
        )
            .into_response();
    }
    if let Some(problem) = lines_problem(&params.lines) {
        return (StatusCode::BAD_REQUEST, problem).into_response();
    }
    let log_path = log_path_for(state.workspace_child_dir("logs"), &selected);
    let snapshot =
        match LogReader::redacted_snapshot_with_file_positions(&log_path, READ_BUDGET_BYTES) {
            Ok(snapshot) => snapshot,
            Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, LOG_UNAVAILABLE).into_response(),
        };
    // A download is not the page: the operator asked for the log, so the whole
    // read window is written unless they narrowed it themselves. `lines` still
    // caps it when they did, and the header says which of the two happened.
    let visible = if params.lines.trim().is_empty() {
        usize::MAX
    } else {
        visible_lines(&params.lines)
    };
    let (matching, shown) = matching_tail(&snapshot, &params, visible);
    let mut body = download_header(&selected, &snapshot, &params, matching, shown.indices.len());
    body.reserve(shown.bytes);
    write!(body, "{shown}").expect("write to String");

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

/// What the downloaded file says about itself.
///
/// A download used to be the page's 200-line window with nothing said about
/// it, so a complete log file arrived as a truncated one and the reader had no
/// way to know. Every limit that applies is stated here. The search pattern is
/// named rather than echoed: it is what the operator typed, and it may be the
/// very secret they were checking for.
fn download_header(
    node: &NodeConfig,
    snapshot: &LogSnapshot,
    params: &LogQuery,
    matching: usize,
    shown: usize,
) -> String {
    let window = if snapshot.truncated {
        format!("the last {READ_BUDGET_BYTES} bytes of the file, complete lines only")
    } else {
        "the whole file".to_string()
    };
    let mut filters = Vec::new();
    if !params.query.trim().is_empty() {
        filters.push("a search pattern".to_string());
    }
    if !params.level.trim().is_empty() {
        // The two levels the form offers are named; anything else is a value
        // somebody typed, and this file is meant to be shared.
        filters.push(match params.level.trim() {
            level @ ("warn" | "error") => format!("level {level}"),
            _ => "a level filter".to_string(),
        });
    }
    let filters = if filters.is_empty() {
        "none".to_string()
    } else {
        filters.join(", ")
    };
    let numbers = if snapshot.numbers_are_file_positions() {
        "# line numbers are positions in the log file\n"
    } else {
        "# line numbers count from the first complete line in this window, before filtering\n"
    };
    let mut header = format!(
        "# NeoNexus log export\n# node: {}\n# file: {}\n# window: {window}\n# filters: {filters}\n# lines: {shown} of {matching} matching lines in that window\n{numbers}# common credentials are masked. Review before sharing.\n",
        node.name,
        snapshot.path.file_name().unwrap_or_default().to_string_lossy()
    );
    if shown < matching {
        header.push_str(&format!(
            "# truncated: this file holds the last {shown} matching lines of the {matching} in the window. Ask for more with ?lines=N (up to {MAX_VISIBLE_LINES}), or read the log file on the node host.\n"
        ));
    }
    header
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
        Err(_) => {
            let body = html::notice("danger", NODES_UNAVAILABLE);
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

/// The confirmation step before one node's log is truncated.
///
/// The control used to post straight to the truncation with a `data-confirm`
/// attribute, which is behaviour of the bundled script: with scripting
/// disabled, the first click truncated the file with nothing in between to
/// read. Truncation cannot be undone, so it gets a page of its own.
pub async fn clear_node_logs_confirmation(
    State(state): State<WebState>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    let nodes = match state.workspace.list_nodes() {
        Ok(nodes) => nodes,
        Err(_) => {
            let body = html::notice("danger", NODES_UNAVAILABLE);
            return Html(html::layout("Clear log", "logs", "", &body)).into_response();
        }
    };
    let Some(node) = nodes.into_iter().find(|node| node.id == id) else {
        let body = html::notice(
            "danger",
            "That node no longer exists, so there is no log of its own to clear.",
        );
        return Html(html::layout("Clear log", "logs", "", &body)).into_response();
    };
    let log_path = log_path_for(state.workspace_child_dir("logs"), &node);
    let size = std::fs::metadata(&log_path).map(|meta| meta.len());
    let enc_id = html::urlencoding_lite(&node.id);
    let monitoring = format!("/nodes/{enc_id}?tab=tab-monitoring");
    // Only the one return path this control defines is carried through. An
    // arbitrary value in the query is not echoed into the form, so the page
    // cannot be used to post somewhere else.
    let return_to =
        html::query_value(query.as_deref(), "return_to").filter(|value| *value == monitoring);
    let name = html::escape(&node.name);
    let size_text = match size {
        Ok(bytes) => format_bytes(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            "no log file exists yet, so clearing it creates an empty one".to_string()
        }
        // This is the one sentence on a destructive confirmation page that
        // changes the decision. A stat that failed for any other reason —
        // permissions, a lock, a busy volume — does not mean there is nothing
        // to lose.
        Err(_) => "The size could not be read. Download the log before clearing it.".to_owned(),
    };
    let process = if node.status.is_running() {
        "running — it is still writing to this file"
    } else {
        "not running"
    };
    let hidden = return_to.as_ref().map_or_else(String::new, |value| {
        format!(
            r#"<input type="hidden" name="return_to" value="{}">"#,
            html::escape(value)
        )
    });
    let cancel = return_to.unwrap_or_else(|| format!("/logs?node={enc_id}"));
    let detail = format!(
        "This truncates {name}'s log file to zero bytes. What it holds cannot be recovered from \
         the console — download the log first if you may need it. A running node keeps writing \
         to the same file and its open handle stays valid; nothing else in the workspace is \
         touched."
    );
    let body = format!(
        r#"{breadcrumb}
{head}
{detail}
<dl class="token-meta">
    <dt class="muted">Node</dt>
    <dd>{name}</dd>
    <dt class="muted">Log file</dt>
    <dd class="mono">{path}</dd>
    <dt class="muted">Size now</dt>
    <dd>{size}</dd>
    <dt class="muted">Process</dt>
    <dd>{process}</dd>
</dl>
<form method="post" action="/nodes/{enc_id}/logs/clear">
{hidden}
<div class="form-actions">
<button class="danger" type="submit">Truncate {name}'s log</button>
<a class="btn" href="{cancel}">Cancel</a>
</div>
</form>"#,
        breadcrumb =
            html::breadcrumb(&[("NeoNexus", "/"), ("Logs", "/logs"), ("Clear one log", ""),]),
        head = html::page_head(
            &format!("Clear {}'s log?", node.name),
            "This truncates the file. It cannot be undone.",
            "",
        ),
        detail = html::notice("danger", &detail),
        name = name,
        path = html::escape(&log_path.file_name().unwrap_or_default().to_string_lossy()),
        size = size_text,
        process = process,
        hidden = hidden,
        cancel = html::escape(&cancel),
        enc_id = enc_id,
    );
    Html(html::layout("Clear log", "logs", "", &body)).into_response()
}

fn render_body(state: &WebState, nodes: &[NodeConfig], params: &LogQuery) -> String {
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Logs", "")]);
    let head = html::page_head("Logs", "Check for sensitive data before sharing.", "");

    let Some(selected) = pick_node(nodes, &params.node) else {
        if !params.node.trim().is_empty() {
            return format!(
                "{breadcrumb}{head}{}<a class=\"btn\" href=\"/logs\">Choose a node</a>",
                html::notice(
                    "warn",
                    &format!(
                        "The selected node no longer exists: {} is not registered in this workspace.",
                        params.node.trim()
                    )
                )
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
    // Keep invalid limits invalid until the operator applies the form.
    // The refresh URL needs only the class of error, never the raw input.
    let mut refresh_filters = String::new();
    for field in &dl_query {
        refresh_filters.push('&');
        refresh_filters.push_str(field);
    }
    if !params.lines.trim().is_empty() {
        let requested = match params.lines.trim().parse::<usize>() {
            Ok(value) => value.min(MAX_VISIBLE_LINES + 1).to_string(),
            Err(_) => "invalid".to_owned(),
        };
        write!(refresh_filters, "&lines={requested}").expect("write to String");
        dl_query.push(format!("lines={visible}"));
    }
    let (control_state, summary) = filter_summary(params, visible);
    let dl_suffix = if dl_query.is_empty() {
        String::new()
    } else {
        format!("?{}", dl_query.join("&"))
    };
    let download_link = format!(
        r#"<a class="btn" href="/nodes/{enc_id}/logs/download{dl_suffix}" download>Download log</a>"#
    );
    // A link to a confirmation page rather than a form that truncates on the
    // first click: `data-confirm` is behaviour of the bundled script, and with
    // scripting disabled there is nothing between the click and the loss.
    let clear_node_form = format!(
        r#"<a class="btn danger" href="/nodes/{enc_id}/logs/clear">Clear this node's log</a>"#
    );
    format!(
        r#"{breadcrumb}
{head}
<div class="panel log-streams">
    <div class="section-head"><h2>Instance log streams</h2>
      <a class="btn small" href="/nodes/{enc_id}?tab=tab-status">Health</a>
    </div>
    {picker}
</div>
<details class="log-controls"{control_state}>
    <summary>Filter and manage logs{summary}</summary>
    {filters}
    <div class="actions">
        <a class="btn" href="/monitor">Host metrics</a>
        <a class="btn" href="/alerts">Alarms</a>
        {download_link}
        {clear_node_form}
        {clear_button}
    </div>
</details>
<div class="actions">
    <a class="btn small" data-log-refresh href="/logs?node={enc_id}{refresh_filters}">Refresh</a>
    <button type="button" class="btn small" data-log-toggle aria-pressed="false" hidden>Auto-refresh every 5s</button>
    <span class="muted" role="status" data-log-status>Snapshot</span>
</div>
{content}"#,
        refresh_filters = html::escape(&refresh_filters),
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
        content = stream_panel(state, selected, params).unwrap_or_else(|_| format!(
            r#"<section data-log-node="{enc_id}">{}</section>"#,
            html::notice("warn", LOG_UNAVAILABLE),
        )),
    )
}

/// Keep the actual search text in the editor, out of the collapsed summary.
fn filter_summary(params: &LogQuery, visible: usize) -> (&'static str, String) {
    let search = !params.query.trim().is_empty();
    let level = params.level.trim();
    if !search && level.is_empty() && params.lines.trim().is_empty() {
        return ("", String::new());
    }
    if lines_problem(&params.lines).is_some() || !valid_level(level) {
        return (" open", String::new());
    }
    let level = if level.eq_ignore_ascii_case("warn") {
        "Warnings &amp; errors"
    } else if level.eq_ignore_ascii_case("error") {
        "Errors only"
    } else {
        "All levels"
    };
    let query = if search { " · Search on" } else { "" };
    let unit = if visible == 1 { "line" } else { "lines" };
    (
        " data-log-filtered",
        format!(" <span>· {level}{query} · Up to {visible} {unit}</span>"),
    )
}

fn stream_validator(request: Request) -> Option<String> {
    let headers = request.headers();
    if headers.contains_key(header::RANGE) {
        return None;
    }
    let tags = headers.get_all(header::IF_NONE_MATCH);
    let mut tags = tags.iter();
    let tag = tags.next()?.to_str().ok()?;
    (tag.len() == 66 && tags.next().is_none()).then(|| tag.to_owned())
}

/// The fully rendered, masked panel includes its node ID. Never use the
/// unmasked file, its length or its timestamp as a cache key.
fn stream_response(panel: String, previous: Option<&str>) -> Response {
    if panel.len() < MIN_VALIDATOR_BYTES {
        return Html(panel).into_response();
    }
    let tag = format!("\"{:x}\"", Sha256::digest(panel.as_bytes()));
    let response = if previous == Some(tag.as_str()) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        Html(panel).into_response()
    };
    ([(header::ETAG, tag)], response).into_response()
}

fn stream_panel(state: &WebState, node: &NodeConfig, params: &LogQuery) -> anyhow::Result<String> {
    let path = log_path_for(state.workspace_child_dir("logs"), node);
    // Polling must not rescan up to 8 MiB of preceding lines every five
    // seconds. The full page and downloads still resolve file positions.
    let snapshot = if params.stream == "1" {
        LogReader::redacted_snapshot(&path, READ_BUDGET_BYTES)?
    } else {
        LogReader::redacted_snapshot_with_file_positions(&path, READ_BUDGET_BYTES)?
    };
    Ok(render_log(
        node,
        &snapshot,
        params,
        visible_lines(&params.lines),
    ))
}

/// Plain links: switching nodes is a GET, so it works with JavaScript off and
/// the result stays bookmarkable. The id travels, the name is what is read.
fn node_picker(nodes: &[NodeConfig], selected: &NodeConfig) -> String {
    let links: String = nodes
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
        .collect();
    let choices = format!(r#"<div class="actions">{links}</div>"#);
    if nodes.len() <= 4 {
        return choices;
    }
    format!(
        r#"<details class="log-picker"><summary>Switch node · {}</summary>{choices}</details>"#,
        html::escape(&selected.name)
    )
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

/// Why a requested line limit could not be used as asked, if it could not.
///
/// A non-numeric value used to fall back to the default and an out-of-range
/// value was silently clamped, so the page showed a different number of lines
/// than the URL asked for with nothing saying so.
fn lines_problem(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.parse::<usize>() {
        Ok(value) if (1..=MAX_VISIBLE_LINES).contains(&value) => None,
        Ok(value) => {
            let shown = value.clamp(1, MAX_VISIBLE_LINES);
            let unit = if shown == 1 { "line" } else { "lines" };
            Some(format!("The max lines value is outside 1 to {MAX_VISIBLE_LINES}. Showing {shown} {unit} instead."))
        }
        Err(_) => Some(format!(
            "The max lines value is not a whole number. Showing the last {DEFAULT_VISIBLE_LINES} lines instead."
        )),
    }
}

fn valid_level(level: &str) -> bool {
    let level = level.trim();
    level.is_empty() || level.eq_ignore_ascii_case("warn") || level.eq_ignore_ascii_case("error")
}

fn level_problem(level: &str) -> Option<String> {
    let trimmed = level.trim();
    if valid_level(trimmed) {
        return None;
    }
    Some(format!(
        "The log level filter '{trimmed}' is not one this build knows (warn or error), so no line is shown."
    ))
}

fn matches_level(lower: &str, warnings: bool) -> bool {
    (warnings && lower.contains("warn"))
        || lower.contains("error")
        || lower.contains("fatal")
        || lower.contains("panic")
}

fn render_log(
    node: &NodeConfig,
    snapshot: &LogSnapshot,
    params: &LogQuery,
    visible: usize,
) -> String {
    let diagnosis = LogReader::diagnose(snapshot);
    let (matching, shown) = matching_tail(snapshot, params, visible);

    let level_warning = level_problem(&params.level)
        .map(|message| html::notice("warn", &message))
        .unwrap_or_default();
    let lines_warning = lines_problem(&params.lines)
        .map(|message| html::notice("warn", &message))
        .unwrap_or_default();
    let diagnosis_panel = diagnosis_panel(&diagnosis);
    let (alert, notes) = if diagnosis.findings.is_empty() {
        ("", diagnosis_panel.as_str())
    } else {
        (diagnosis_panel.as_str(), "")
    };
    let id = html::urlencoding_lite(&node.id);
    let mut panel = String::with_capacity(shown.bytes + diagnosis_panel.len() + 512);
    write!(panel,
        r#"<section data-log-node="{id}"><div class="log-facts"><strong>{}</strong><span>{}</span><span>{matching} of {} lines match</span><span class="badge">{}</span></div>
{level_warning}
{lines_warning}
{alert}
"#,
        html::escape(&node.name),
        format_bytes(snapshot.bytes),
        snapshot.lines.len(),
        html::escape(diagnosis.status.label()),
    ).expect("write to String");
    log_body(
        &mut panel,
        node,
        &shown,
        snapshot.truncated,
        snapshot.numbers_are_file_positions(),
        params,
    );
    write!(panel, "\n{notes}</section>").expect("write to String");
    panel
}

/// Borrow the masked window. Keep only the selected positions and enough
/// capacity for the numbered text before HTML escaping.
struct NumberedLines<'a> {
    snapshot: &'a LogSnapshot,
    indices: Vec<usize>,
    bytes: usize,
}

impl fmt::Display for NumberedLines<'_> {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        for &index in &self.indices {
            writeln!(
                output,
                "{:>6} | {}",
                self.snapshot.line_number(index),
                self.snapshot.lines[index]
            )?;
        }
        Ok(())
    }
}

// Search the same masked representation used by display and download.
// Retain only the requested tail, even for a window with many short lines.
fn matching_tail<'a>(
    snapshot: &'a LogSnapshot,
    params: &LogQuery,
    visible: usize,
) -> (usize, NumberedLines<'a>) {
    let mut shown = NumberedLines {
        snapshot,
        indices: Vec::new(),
        bytes: 0,
    };
    let level = params.level.trim();
    let warnings = level.eq_ignore_ascii_case("warn");
    if !level.is_empty() && !warnings && !level.eq_ignore_ascii_case("error") {
        return (0, shown);
    }
    let query = params.query.trim().to_ascii_lowercase();
    let filtered = !level.is_empty() || !query.is_empty();
    let mut lower = String::new();
    let mut matching = 0;
    if !filtered {
        shown.indices.reserve(visible.min(snapshot.lines.len()));
    }
    for (index, line) in snapshot.lines.iter().enumerate().rev() {
        if filtered {
            lower.clear();
            lower.push_str(line);
            lower.make_ascii_lowercase();
            if (!query.is_empty() && !lower.contains(&query))
                || (!level.is_empty() && !matches_level(&lower, warnings))
            {
                continue;
            }
        } else if shown.indices.len() == visible {
            matching += index + 1;
            break;
        }
        matching += 1;
        if shown.indices.len() < visible {
            shown.indices.push(index);
            shown.bytes += 10 + line.len();
        }
    }
    shown.indices.reverse();
    (matching, shown)
}

fn log_body(
    panel: &mut String,
    node: &NodeConfig,
    lines: &NumberedLines<'_>,
    truncated: bool,
    file_positions: bool,
    params: &LogQuery,
) {
    if lines.indices.is_empty() {
        // Two different empties: the instance has written nothing, or the
        // search matched nothing. The second has a way out the first does not.
        let (title, body, actions) =
            if params.query.trim().is_empty() && params.level.trim().is_empty() {
                if truncated {
                    // The file has bytes in it; the window simply ends inside a
                    // line, so there is no whole line to show. Saying the node
                    // wrote nothing would be a claim about the file that the
                    // window cannot support.
                    (
                        "No complete line in this window",
                        format!(
                            "{}'s log is larger than the window read here, and that window ends \
                             inside a line with no newline yet, so no whole line can be shown.",
                            node.name
                        ),
                        String::new(),
                    )
                } else {
                    (
                        "No log output yet",
                        format!("{} has not written anything to its log yet.", node.name),
                        String::new(),
                    )
                }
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
        panel.push_str(&html::empty_state(title, &body, &actions));
    } else {
        panel.push_str(r#"<pre tabindex="0" role="region" aria-label="Node log output">"#);
        html::escape_into(panel, lines);
        panel.push_str("</pre>");
    }
    panel.push('\n');
    panel.push_str(&truncation_note(truncated, file_positions));
}

fn truncation_note(truncated: bool, file_positions: bool) -> String {
    if !truncated {
        return String::new();
    }
    if file_positions {
        html::note("Only complete lines from the last 256 KiB are shown with their positions in the log file. Read the log file on the node host for older entries.")
    } else {
        html::note("Only complete lines from the last 256 KiB are shown. Numbers count from the first complete line in this window. Use the log file on the node host for exact positions.")
    }
}

fn diagnosis_panel(diagnosis: &LogDiagnosis) -> String {
    const SCOPE: &str = "All retained lines, before filtering";
    let Some(primary) = diagnosis.findings.first() else {
        return format!(
            r#"<h2>Diagnosis</h2><p class="muted">{SCOPE} · {}</p>"#,
            html::escape(&diagnosis.summary),
        );
    };
    // Keep a single copy of each excerpt. The same table reads vertically on
    // narrow screens, with the recommendation above its supporting evidence.
    let rows = diagnosis.findings.iter().map(|finding| {
        let severity = finding.status.label();
        format!(
            r#"<tr>
<td><span class="badge event-{severity}">{severity}</span></td>
<td class="log-pattern">{}</td>
<td class="log-line"><span class="log-mobile">Line </span>{}</td>
<td class="log-quote"><span class="log-mobile">Excerpt</span><div class="log-excerpt" tabindex="0" role="region" aria-label="Log excerpt">{}</div></td>
<td class="log-advice"><span class="log-mobile">Recommendation</span>{}</td>
</tr>"#,
            html::escape(&finding.label), finding.line_number,
            html::escape(&finding.excerpt), html::escape(&finding.recommendation),
        )
    }).collect::<Vec<_>>();
    format!(
        r#"<details class="log-diagnosis" open>
<summary><strong>Diagnosis and recommendations</strong>
<span class="log-primary"><span class="badge event-{severity}">{severity}</span> {pattern} · Line {line}</span>
<span class="muted">{SCOPE}</span></summary>
{summary}
{table}
</details>"#,
        severity = primary.status.label(),
        pattern = html::escape(&primary.label),
        line = primary.line_number,
        summary = html::note(&diagnosis.summary),
        table = html::table(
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
