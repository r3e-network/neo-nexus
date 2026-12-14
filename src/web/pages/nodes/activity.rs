//! Cloud instance activity history and audit trail panel.

use crate::{
    core::node::NodeConfig,
    events::{EventSeverity, RuntimeEventFilter},
    web::{html, time, WebState},
};

pub fn instance_activity_card(state: &WebState, node: &NodeConfig) -> String {
    let filter = RuntimeEventFilter::new(None, "", 25).for_node(&node.id);
    let content = match state.workspace.list_events(filter) {
        Ok(events) => {
            let rows = events
                .iter()
                .take(8)
                .map(|event| {
                    let severity_badge = match event.severity {
                        EventSeverity::Info => r#"<span class="badge event-info">INFO</span>"#,
                        EventSeverity::Warning => {
                            r#"<span class="badge event-warning">WARN</span>"#
                        }
                        EventSeverity::Critical => {
                            r#"<span class="badge event-critical">CRIT</span>"#
                        }
                    };
                    html::row(&[
                        html::raw_cell(&time::time_cell(Some(event.occurred_at_unix))),
                        html::raw_cell(severity_badge),
                        html::cell(event.kind.label()),
                        html::cell(&event.message),
                    ])
                })
                .collect::<Vec<_>>();

            if rows.is_empty() {
                // The panel's own title is an `h3`, so the empty state's heading
                // has to be an `h3` too: a heading that jumps up a level is not
                // one a screen reader can follow.
                html::empty_state_at(
                    3,
                    "No activity recorded",
                    "This workspace has not recorded any lifecycle change for this instance yet.",
                    "",
                )
            } else {
                html::table(&["Time", "Severity", "Action", "Audit Details"], &rows)
            }
        }
        // A journal that could not be read is not an empty journal. This is the
        // card an operator opens right after a node dies, and "nothing has
        // happened to this instance" is the one sentence it must not invent.
        Err(error) => html::notice(
            "warn",
            &format!(
                "The journal could not be read ({error}), so this card cannot say what has happened to this instance. It does not mean nothing has."
            ),
        ),
    };

    // Was `/events?q={name}` against a field named `query`, so the link
    // silently widened to the whole workspace journal. The journal takes a real
    // node scope now.
    let encoded_id = html::urlencoding_lite(&node.id);
    format!(
        r#"<div class="panel" style="margin-top: 16px;">
            <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 10px;">
                <div style="display: flex; align-items: center; gap: 8px;">
                    <span style="font-size: 18px;">📜</span>
                    <h3 style="margin: 0;">Recent activity</h3>
                </div>
                <a href="/events?node={encoded_id}" class="btn small">Everything recorded for this node →</a>
            </div>
            <p class="muted" style="font-size: 13px; margin-bottom: 12px;">
                What this workspace recorded itself doing to this node. Nothing here is
                cryptographically tracked; it is a log this process writes.
            </p>
            {content}
        </div>"#,
        encoded_id = encoded_id,
        content = content,
    )
}
