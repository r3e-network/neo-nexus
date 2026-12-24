//! The journal: what happened, when, and to which node.
//!
//! Two things here were invented. A `User Identity` column derived an actor by
//! **grepping the message text** — `if message.contains("Hermes") ||
//! message.contains("probe")` → `arn:neo:agent::hermes-ai`, else
//! `arn:neo:iam::nexus:operator` — over a `RuntimeEvent` that has no actor
//! field at all, so a human action whose message happened to contain the word
//! "probe" was attributed to the AI agent, and every agent action whose message
//! did not was attributed to the operator. And the page called itself a
//! "CloudTrail-grade immutable audit journal" over a plain table with no hash
//! chain, no signature and no trigger — one that backup import can insert into
//! arbitrarily.
//!
//! What the journal genuinely is: an append-only-by-convention record this
//! workspace writes. It is useful and it is worth reading; it is not evidence.
//!
//! The filters have grown to match. There are 93 event kinds and the page
//! offered no way to pick one, and no node scope at all — so the node page's
//! "view the full journal" link dumped every event in the workspace.

use std::str::FromStr;

use axum::{
    extract::{Query, State},
    response::{Html, IntoResponse, Response},
};

use crate::events::{EventKind, EventSeverity, RuntimeEvent, RuntimeEventFilter};
use crate::types::NodeConfig;

use super::super::{html, time, WebState};

const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: usize = 500;

#[derive(Default, serde::Deserialize, Clone)]
pub struct EventsQuery {
    #[serde(default)]
    severity: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    limit: String,
    #[serde(default)]
    kind: String,
    /// The node this view is scoped to. Named `node` to match every other
    /// per-node link in the console (`/logs?node=`, `/plugins?node=`).
    #[serde(default)]
    node: String,
    /// Accepted because the node activity card linked `?q=` against a field
    /// named `query` — so "View the full journal" silently widened to the whole
    /// workspace. The link is fixed; this keeps an old bookmark working.
    #[serde(default)]
    q: String,
}

impl EventsQuery {
    fn search(&self) -> &str {
        if self.query.trim().is_empty() {
            self.q.trim()
        } else {
            self.query.trim()
        }
    }

    fn to_filter(&self) -> anyhow::Result<RuntimeEventFilter> {
        let mut filter = RuntimeEventFilter::new(
            parse_severity(&self.severity)?,
            self.search(),
            parse_limit(&self.limit),
        );
        filter.kind = parse_kind(&self.kind)?;
        if !self.node.trim().is_empty() {
            filter.node_id = Some(self.node.trim().to_string());
        }
        Ok(filter)
    }
}

pub async fn events(State(state): State<WebState>, Query(params): Query<EventsQuery>) -> Response {
    crate::web::control::blocking_read(move || {
        let body = match render(&state, &params) {
            Ok(body) => body,
            Err(_) => format!(
                "{}{}",
                page_header(),
                html::notice(
                    "danger",
                    "failed to load event journal. Reload to try again."
                )
            ),
        };
        Html(html::layout("Events", "events", "", &body)).into_response()
    })
    .await
}

fn render(state: &WebState, params: &EventsQuery) -> anyhow::Result<String> {
    let nodes = state.workspace.list_nodes()?;
    let problems = filter_problems(params, &nodes);
    let limit = parse_limit(&params.limit);
    let (total, scope, events) = if problems.is_empty() {
        let filter = params.to_filter()?;
        let total = state.workspace.count_events(&filter)?;
        let scope = scope_label(&nodes, &filter);
        let events = state.workspace.list_events(filter)?;
        (total, scope, events)
    } else {
        // A filter this build cannot evaluate must not read as a broken journal
        // or as a quiet one: report each unrecognised value and list nothing.
        (0, "unrecognised filter".to_string(), Vec::new())
    };
    let mut warnings = problems;
    if let Some(warning) = limit_problem(&params.limit) {
        warnings.push(warning);
    }
    let problem_notice = if warnings.is_empty() {
        String::new()
    } else {
        html::notice("warn", &warnings.join(" "))
    };

    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Journal", "")]);

    Ok(format!(
        r#"{breadcrumb}
{head}
{problem_notice}
{summary}
{filters}
{journal}"#,
        breadcrumb = breadcrumb,
        head = page_header(),
        problem_notice = problem_notice,
        summary = html::cards(&[
            ("Matching entries", total.to_string()),
            ("Shown", events.len().to_string()),
            ("Scope", scope),
        ]),
        filters = filter_form(state, &nodes, params, limit)?,
        journal = journal(&events),
    ))
}

fn page_header() -> String {
    html::page_head(
        "Journal",
        "What this workspace recorded itself doing. Append-only by convention, not by \
         construction: there is no hash chain and no signature, so treat it as a log, not as \
         evidence.",
        r#"<a class="btn" href="/operations">Operations</a> <a class="btn" href="/alerts">Alert routing</a>"#,
    )
}

/// What the current filter narrows to, said in one phrase.
fn scope_label(nodes: &[NodeConfig], filter: &RuntimeEventFilter) -> String {
    let mut parts = Vec::new();
    if let Some(kind) = filter.kind {
        parts.push(kind.label().to_string());
    }
    if let Some(node_id) = &filter.node_id {
        let name = nodes
            .iter()
            .find(|node| &node.id == node_id)
            .map_or_else(|| node_id.clone(), |node| node.name.clone());
        parts.push(journal_text(&name));
    }
    if let Some(severity) = filter.severity {
        parts.push(severity.label().to_string());
    }
    if parts.is_empty() {
        "everything".to_string()
    } else {
        parts.join(" · ")
    }
}

fn parse_kind(raw: &str) -> anyhow::Result<Option<EventKind>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    EventKind::from_str(raw).map(Some)
}

fn filter_form(
    state: &WebState,
    nodes: &[NodeConfig],
    params: &EventsQuery,
    limit: usize,
) -> anyhow::Result<String> {
    let severities = [
        ("", "All severities"),
        ("info", "Info"),
        ("warning", "Warning"),
        ("critical", "Critical"),
    ]
    .iter()
    .map(|(value, label)| {
        let selected = if *value == params.severity.trim() {
            " selected"
        } else {
            ""
        };
        format!(r#"<option value="{value}"{selected}>{label}</option>"#)
    })
    .collect::<String>();
    let limits = [25_usize, 50, 100, 250, 500]
        .iter()
        .map(|value| {
            let selected = if *value == limit { " selected" } else { "" };
            format!(r#"<option value="{value}"{selected}>{value}</option>"#)
        })
        .collect::<String>();
    // Only the kinds that have actually occurred in this workspace. Offering
    // all 93 would list 51 that no code path constructs, and an operator who
    // picks one and gets nothing cannot tell "it never happened" from "that
    // filter is broken".
    // A read that failed is not "no kind has occurred": an operator who cannot
    // see the kinds that happened cannot tell a quiet workspace from a broken
    // filter. The read is answered or the page says it failed.
    let mut present = state.workspace.event_kinds_present()?;
    present.sort_by_key(|kind| kind.label());
    let kinds = std::iter::once(String::from(r#"<option value="">All kinds</option>"#))
        .chain(present.into_iter().map(|kind| {
            let selected = if kind.label() == params.kind.trim() {
                " selected"
            } else {
                ""
            };
            format!(
                r#"<option value="{value}"{selected}>{value}</option>"#,
                value = html::escape(kind.label())
            )
        }))
        .collect::<String>();

    let nodes = std::iter::once(String::from(r#"<option value="">All nodes</option>"#))
        .chain(nodes.iter().map(|node| {
            let selected = if node.id == params.node.trim() {
                " selected"
            } else {
                ""
            };
            format!(
                r#"<option value="{id}"{selected}>{name}</option>"#,
                id = html::escape(&node.id),
                name = html::escape(&journal_text(&node.name)),
            )
        }))
        .collect::<String>();

    let export = format!(
        r#"<form method="post" action="/events/export" class="actions">
<input type="hidden" name="severity" value="{severity}">
<input type="hidden" name="query" value="{query}">
<input type="hidden" name="limit" value="{limit}">
<input type="hidden" name="kind" value="{kind}">
<input type="hidden" name="node" value="{node}">
<button type="submit" class="btn small" title="Download exactly the entries this filter selects">Export this view</button>
</form>"#,
        severity = html::escape(params.severity.trim()),
        query = html::escape(params.search()),
        kind = html::escape(params.kind.trim()),
        node = html::escape(params.node.trim()),
    );

    Ok(format!(
        r#"<form class="filters" method="get" action="/events">
<label class="field"><span>Severity</span><select name="severity">{severities}</select></label>
<label class="field"><span>Kind</span><select name="kind">{kinds}</select></label>
<label class="field"><span>Node</span><select name="node">{nodes}</select></label>
<label class="field"><span>Search</span><input name="query" value="{query}" placeholder="node, event kind, or message"></label>
<label class="field"><span>Rows</span><select name="limit">{limits}</select></label>
<button type="submit">Apply</button>
</form>
{export}"#,
        query = html::escape(params.search()),
    ))
}

/// Older journal rows may contain untrusted diagnostics or endpoint names.
/// Preserve the recorded event and redact only its displayed text.
pub(super) fn journal_text(value: &str) -> String {
    crate::redaction::hide_model_locations(&crate::redaction::redact_multiline(value))
}

fn journal(events: &[RuntimeEvent]) -> String {
    if events.is_empty() {
        return html::empty_state(
            "No matching entries",
            "Nothing in the journal matches this filter. Widen the kind, the node or the search text.",
            r#"<a class="btn" href="/events">Clear filters</a>"#,
        );
    }
    let rows = events
        .iter()
        .map(|event| {
            // `node_name` is `None` for workspace-wide events — a settings
            // change, a backup — which is a real distinction and not a gap.
            let scope = event.node_name.as_deref().unwrap_or("workspace");
            html::row(&[
                html::raw_cell(&time::time_cell(Some(event.occurred_at_unix))),
                html::raw_cell(&severity_badge(event.severity)),
                html::cell(event.kind.label()),
                html::cell(&journal_text(scope)),
                html::cell(&journal_text(&event.message)),
            ])
        })
        .collect::<Vec<_>>();
    html::table(&["When", "Severity", "What", "Scope", "Detail"], &rows)
}

fn severity_badge(severity: EventSeverity) -> String {
    let (class, prefix) = match severity {
        EventSeverity::Critical => ("badge event-critical", "▲ "),
        EventSeverity::Warning => ("badge event-warning", "▲ "),
        EventSeverity::Info => ("badge event-info", "● "),
    };
    format!(
        r#"<span class="{class}">{prefix}{}</span>"#,
        severity.label(),
    )
}

fn parse_severity(raw: &str) -> anyhow::Result<Option<EventSeverity>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    EventSeverity::from_str(raw).map(Some)
}

fn parse_limit(raw: &str) -> usize {
    raw.trim()
        .parse::<usize>()
        .unwrap_or(DEFAULT_LIMIT)
        .clamp(1, MAX_LIMIT)
}

/// Why a requested result limit could not be used as asked, if it could not.
///
/// A non-numeric value fell back to 100 rows and an out-of-range value was
/// clamped to 500, with nothing saying the URL had asked for something else.
fn limit_problem(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.parse::<usize>() {
        Ok(value) if (1..=MAX_LIMIT).contains(&value) => None,
        Ok(_) => Some(format!(
            "The rows limit '{trimmed}' is outside 1 to {MAX_LIMIT}; {} entries are shown instead.",
            parse_limit(trimmed)
        )),
        Err(_) => Some(format!(
            "The rows limit '{trimmed}' is not a whole number; the default {DEFAULT_LIMIT} entries are shown instead."
        )),
    }
}

/// Why the severity filter names nothing this build can select, if it does.
fn severity_problem(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || parse_severity(raw).is_ok() {
        return None;
    }
    Some(format!(
        "The severity filter '{raw}' is not one this build knows (info, warning, critical), so no entry is listed."
    ))
}

/// Why the kind filter names no event kind this build knows, if it does.
fn kind_problem(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || parse_kind(raw).is_ok() {
        return None;
    }
    Some(format!(
        "The kind filter '{raw}' is not one this build knows, so no entry is listed."
    ))
}

/// Why the node filter names no registered instance, if it does.
fn node_problem(raw: &str, nodes: &[NodeConfig]) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || nodes.iter().any(|node| node.id == raw) {
        return None;
    }
    Some(format!(
        "No instance named {raw} is registered in this workspace. It may have been deleted, or the link may be out of date, so no entry is listed."
    ))
}

/// Every filter value on the journal page or export that this build cannot
/// evaluate. A value that is not recognised used to fail the whole page as a
/// journal read error (severity, kind) or quietly match nothing (node).
fn filter_problems(params: &EventsQuery, nodes: &[NodeConfig]) -> Vec<String> {
    let mut problems = Vec::new();
    if let Some(problem) = severity_problem(&params.severity) {
        problems.push(problem);
    }
    if let Some(problem) = kind_problem(&params.kind) {
        problems.push(problem);
    }
    if let Some(problem) = node_problem(&params.node, nodes) {
        problems.push(problem);
    }
    problems
}

#[cfg(test)]
#[path = "../../../tests/unit/web/events/tests.rs"]
mod tests;

/// Download exactly the entries the current filter selects.
///
/// `EventJournalReporter` has always been able to produce this — it accepts the
/// very `RuntimeEventFilter` the page just applied — and was reachable only
/// from `--export-event-journal`. The operator filing a ticket is the one least
/// likely to have a shell on the host.
///
/// Messages are redacted on the way out by the reporter, the same way `/logs`
/// redacts what it shows.
pub async fn export_events(
    State(state): State<WebState>,
    axum::Form(params): axum::Form<EventsQuery>,
) -> Response {
    use axum::http::{header, HeaderValue, StatusCode};

    // A filter this build cannot evaluate is refused rather than exported as an
    // empty journal: a 500 read failure and a 400 unknown filter are different
    // answers, and the operator should be told which one they got.
    let checked = (|| -> anyhow::Result<Vec<String>> {
        let nodes = state.workspace.list_nodes()?;
        let mut problems = filter_problems(&params, &nodes);
        if let Some(problem) = limit_problem(&params.limit) {
            problems.push(problem);
        }
        Ok(problems)
    })();
    let (report, invalid_filter) = match checked {
        Ok(problems) if !problems.is_empty() => {
            (Err(anyhow::anyhow!("{}", problems.join(" "))), true)
        }
        Ok(_) => {
            let report = (|| -> anyhow::Result<String> {
                let filter = crate::event_journal_report::export_scope(&params.to_filter()?);
                let matched = state.workspace.count_events(&filter)?;
                let events = state.workspace.list_events(filter.clone())?;
                crate::event_journal_report::EventJournalReport::from_events(
                    state.workspace_child_dir(""),
                    events,
                    matched,
                    &filter,
                    env!("CARGO_PKG_VERSION"),
                    time::now_unix(),
                )
                .to_json_text()
            })();
            (report, false)
        }
        Err(error) => (Err(error), false),
    };

    // `--export-event-journal` never journalled either, so the one operation
    // that takes a copy of the audit trail left no mark in it.
    let journal_warning = match state.commands.record_event(crate::events::NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind: EventKind::EventJournalExported,
        severity: EventSeverity::Info,
        message: match &report {
            Ok(json) => format!("journal exported ({} bytes)", json.len()),
            Err(error) => format!("journal export failed: {error:#}"),
        },
    }) {
        Ok(_) => None,
        Err(error) => {
            log::warn!("event journal export was not journalled: {error}");
            Some(format!("the journal entry could not be recorded: {error}"))
        }
    };

    match report {
        Ok(json) => {
            let mut response = json.into_response();
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            headers.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("attachment; filename=\"neonexus-journal.json\""),
            );
            if let Some(warning) = &journal_warning {
                let sanitized = warning.replace(['\r', '\n'], " ");
                if let Ok(value) = HeaderValue::from_str(&sanitized) {
                    headers.insert("X-NeoNexus-Journal-Warning", value);
                }
            }
            response
        }
        Err(error) => {
            let message = match journal_warning {
                Some(warning) => {
                    format!("failed to export the journal: {error:#} — {warning}")
                }
                None => format!("failed to export the journal: {error:#}"),
            };
            let status = if invalid_filter {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            };
            (status, message).into_response()
        }
    }
}
