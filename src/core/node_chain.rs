//! Chain-state reads, exposed to the GUI and CLI through the core facade.
//!
//! Read-only by construction: designating a role or registering a candidate are
//! signed transactions the application deliberately does not perform.

pub use crate::roles::ChainRole;

pub use crate::chain_state::{
    call_read_only_rpc, designation_status, governance_snapshot, mempool_telemetry, peer_telemetry,
    CandidateStanding, ChainQueryError, DesignationStatus, GovernanceSnapshot, MempoolCongestion,
    MempoolTelemetry, PeerConnectivity, PeerEndpoint, PeerTelemetry, RoleDesignation,
    NEOX_READ_ONLY_RPC_METHODS, NEO_N3_READ_ONLY_RPC_METHODS,
};

use crate::{
    core::node::NodeConfig,
    events::{EventKind, EventSeverity, NewRuntimeEvent},
};

/// How much of one console answer a page will render.
///
/// The console reads through a 2 MiB response ceiling, and a single `getblock`
/// answers with megabytes of base64. Rendering all of it puts the whole payload
/// in the DOM for an operator who asked a one-line question, so the page shows a
/// bounded prefix and says how much it left out.
pub const MAX_CONSOLE_OUTPUT_BYTES: usize = 64 * 1024;

/// How much of one console answer a tool with no page to render it on returns.
///
/// A page can carry the larger bound because a browser renders it; a model
/// reads its answer into a context window that one `getblock` reply would
/// fill. The tool says how much it left out rather than handing back an
/// answer that looks whole and is not.
pub const MAX_TOOL_OUTPUT_BYTES: usize = 16 * 1024;

/// The method and the params are journalled as a hint of what was asked, never
/// as a payload, and both are bounded: the console form takes free text, and an
/// unbounded method would let one request write megabytes into the event table.
const MAX_CONSOLE_FIELD_CHARS: usize = 120;

/// Clip one rendered console answer to what a page should carry, on a character
/// boundary, and say how much was left out.
pub fn bounded_console_output(rendered: &str) -> String {
    bounded(rendered, MAX_CONSOLE_OUTPUT_BYTES, |cut, whole| {
        format!("{whole} bytes in the rendered answer; this page shows the first {cut}. Use `neo-nexus --node-rpc-json` for the whole answer.")
    })
}

/// Clip one rendered console answer to what a tool should carry, on a
/// character boundary, and say how much was left out.
pub fn bounded_tool_output(rendered: &str) -> String {
    bounded(rendered, MAX_TOOL_OUTPUT_BYTES, |cut, whole| {
        format!("{whole} bytes in the rendered answer; this tool returns the first {cut}. Narrow the parameters, or use the node page console for the whole answer.")
    })
}

/// One clipping rule, so the two surfaces cannot drift on the character
/// boundary: a byte-slice cut inside a multi-byte character panics, and a
/// lossy one emits a replacement character instead of the text.
fn bounded(rendered: &str, limit: usize, tail: impl FnOnce(usize, usize) -> String) -> String {
    if rendered.len() <= limit {
        return rendered.to_owned();
    }
    let mut cut = limit;
    while cut > 0 && !rendered.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n… {}", &rendered[..cut], tail(cut, rendered.len()))
}

/// The journal entry for one console command, answered or refused.
///
/// Both the Web console and `--node-rpc-json` record this, so "what was asked of
/// this node, and did it answer" survives the session that asked.
///
/// Every entry is informational. A console command is a question someone chose
/// to ask — an operator from the page, or an agent through its tool — and a
/// mistyped method, a node that is not running and a contract that does not
/// exist are all answers to it. The default alert policy routes every warning
/// to a webhook, and a node that is actually in trouble is reported by the
/// observation layer, which measures it rather than inferring it from a query
/// someone ran.
///
/// Who asked travels with the entry. The node page lists this node's console
/// history, and an operator reading it has to be able to tell their own query
/// from one an autonomous agent ran on its own.
pub fn console_event(
    node: &NodeConfig,
    actor: &str,
    method: &str,
    params_json: &str,
    outcome: &Result<String, String>,
) -> NewRuntimeEvent {
    let bounded = |value: &str| -> String {
        crate::redaction::redact_sensitive_text(value)
            .chars()
            .take(MAX_CONSOLE_FIELD_CHARS)
            .collect()
    };
    let method = bounded(method);
    let params = bounded(params_json);
    let (severity, message) = match outcome {
        Ok(body) => (
            EventSeverity::Info,
            format!(
                "{actor} · {method} {params} answered ({} bytes rendered)",
                body.len()
            ),
        ),
        Err(error) => (
            EventSeverity::Info,
            format!(
                "{actor} · {method} {params} refused: {}",
                crate::redaction::redact_sensitive_text(error)
            ),
        ),
    };
    NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::RpcConsoleCommand,
        severity,
        message,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/core/node_chain_console.rs"]
mod tests;
