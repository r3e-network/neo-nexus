use crate::{
    signer_client::{AuditRow, Caller, KeyPublic},
    web::{html, time},
};

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct AuditFilter {
    pub outcome: String,
    pub key: String,
    pub q: String,
}

impl AuditFilter {
    pub fn from_query(query: Option<&str>) -> Self {
        Self {
            outcome: html::query_value(query, "outcome").unwrap_or_default(),
            key: html::query_value(query, "key").unwrap_or_default(),
            q: html::query_value(query, "q").unwrap_or_default(),
        }
    }
}

pub fn audit_panel(
    rows: &[AuditRow],
    keys: &[KeyPublic],
    callers: &[Caller],
    filter: &AuditFilter,
) -> String {
    let key_options_owned = std::iter::once((String::new(), "All keys".to_string()))
        .chain(
            keys.iter()
                .map(|k| (k.key_id.clone(), format!("{} ({})", k.label, k.key_id))),
        )
        .collect::<Vec<_>>();
    let key_options = key_options_owned
        .iter()
        .map(|(v, l)| (v.as_str(), l.as_str()))
        .collect::<Vec<_>>();
    let filters = html::typed_filter_form(
        "/signer",
        &[("tab", "audit")],
        &[
            html::FilterControl::Select {
                label: "Outcome",
                name: "outcome",
                selected: &filter.outcome,
                options: &[
                    ("", "All outcomes"),
                    ("allowed", "allowed"),
                    ("refused", "refused"),
                    ("failed", "failed"),
                ],
            },
            html::FilterControl::Select {
                label: "Key",
                name: "key",
                selected: &filter.key,
                options: &key_options,
            },
            html::FilterControl::Search {
                label: "Search",
                name: "q",
                value: &filter.q,
                placeholder: "Tx ID, action, reason, detail",
            },
        ],
    );
    let q_lower = filter.q.trim().to_ascii_lowercase();
    let outcome_filter = filter.outcome.trim();
    let key_filter = filter.key.trim();
    // A filter value the panel cannot evaluate must say so rather than read as
    // an empty audit trail. A key id that no current key carries is still a
    // valid filter when audit rows mention it — a deleted key's history has to
    // stay reachable.
    let mut problems = Vec::new();
    if !outcome_filter.is_empty() && !matches!(outcome_filter, "allowed" | "refused" | "failed") {
        problems.push(format!(
            "The outcome filter '{outcome_filter}' is not one this build knows (allowed, refused, failed), so no entry is listed."
        ));
    }
    if !key_filter.is_empty()
        && !keys.iter().any(|key| key.key_id == key_filter)
        && !rows
            .iter()
            .any(|row| row.key_id.as_deref() == Some(key_filter))
    {
        problems.push(format!(
            "The key filter '{key_filter}' matches no key this signer service reports, so no entry is listed."
        ));
    }
    let problem_notice = if problems.is_empty() {
        String::new()
    } else {
        html::notice("warn", &problems.join(" "))
    };
    let filtered = if problems.is_empty() {
        rows.iter()
            .filter(|row| {
                if !outcome_filter.is_empty() && row.outcome != outcome_filter {
                    return false;
                }
                if !key_filter.is_empty() && row.key_id.as_deref() != Some(key_filter) {
                    return false;
                }
                if !q_lower.is_empty() {
                    let haystack = [
                        Some(row.action.as_str()),
                        row.tx_id.as_deref(),
                        row.reason.as_deref(),
                        row.detail.as_deref(),
                        row.origin.as_deref(),
                        row.key_id.as_deref(),
                        row.caller_id.as_deref(),
                    ];
                    let hit = haystack
                        .into_iter()
                        .flatten()
                        .any(|part| part.to_ascii_lowercase().contains(&q_lower));
                    if !hit {
                        return false;
                    }
                }
                true
            })
            .cloned()
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    format!(
        "{filters}{problem_notice}{}",
        audit_table(&filtered, keys, callers)
    )
}

pub fn audit_table(rows: &[AuditRow], keys: &[KeyPublic], callers: &[Caller]) -> String {
    if rows.is_empty() {
        return html::empty_state(
            "No audit entries yet",
            "Nothing matches this filter or nothing has been asked of the signer service yet.",
            "",
        );
    }
    let body = rows
        .iter()
        .map(|row| {
            html::row(&[
                html::raw_cell(&time::time_cell(Some(row.recorded_at_unix))),
                html::cell(&row.action),
                html::raw_cell(&outcome_badge(&row.outcome)),
                html::cell(&name(keys, callers, row.key_id.as_deref(), true)),
                html::cell(&name(keys, callers, row.caller_id.as_deref(), false)),
                html::cell(row.tx_id.as_deref().unwrap_or("—")),
                html::cell(row.origin.as_deref().unwrap_or("—")),
                html::cell(row.reason.as_deref().unwrap_or("")),
                html::cell(row.detail.as_deref().unwrap_or("")),
            ])
        })
        .collect::<Vec<_>>();
    html::table(
        &[
            "Time", "Event", "Result", "Key", "Caller", "Tx ID", "Origin", "Code", "Detail",
        ],
        &body,
    )
}

fn name(keys: &[KeyPublic], callers: &[Caller], id: Option<&str>, is_key: bool) -> String {
    let Some(id) = id else {
        return "—".to_string();
    };
    let label = if is_key {
        keys.iter()
            .find(|key| key.key_id == id)
            .map(|key| key.label.clone())
    } else {
        callers
            .iter()
            .find(|caller| caller.id == id)
            .map(|caller| caller.label.clone())
    };
    label.map_or_else(|| id.to_string(), |label| format!("{label} ({id})"))
}

fn outcome_badge(outcome: &str) -> String {
    let class = match outcome {
        "allowed" => "running",
        "failed" => "error",
        _ => "stopped",
    };
    format!(
        r#"<span class="badge {class}">{}</span>"#,
        html::escape(outcome)
    )
}
