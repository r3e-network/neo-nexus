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
pub(crate) use crate::chain_state::{console_refusal, TelemetryProbe};

use crate::{
    core::node::NodeConfig,
    events::{EventKind, EventSeverity, NewRuntimeEvent},
};

// Transport and server errors can contain a URL, credentials or untrusted
// response text. Keep only the distinction the operator can act on here.
pub(crate) fn rpc_failure(error: ChainQueryError) -> String {
    match error {
        ChainQueryError::RateLimited { .. } => error.message(),
        ChainQueryError::Unreachable(_) => "Cannot reach this node. Check its RPC status.",
        ChainQueryError::Unexpected(_) => {
            "No usable RPC reply. Check method support and parameters."
        }
    }
    .to_string()
}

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

/// Bound both the journal hint and the work spent extracting it.
const MAX_CONSOLE_FIELD_CHARS: usize = 120;
const MAX_CONSOLE_SCAN_BYTES: usize = 1024;

/// Clip pre-rendered answers using the same wording and limits as live reads.
pub fn bounded_console_output(rendered: &str) -> String {
    ConsoleReply::page().clip(rendered)
}

pub fn bounded_tool_output(rendered: &str) -> String {
    ConsoleReply::tool().clip(rendered)
}

/// Count the complete redacted answer for the audit entry while retaining
/// only the bytes that can reach this surface.
pub(crate) struct ConsoleReply {
    prefix: Vec<u8>,
    bytes: usize,
    limit: usize,
    tail: fn(usize, usize) -> String,
}

impl ConsoleReply {
    fn page() -> Self {
        Self::new(MAX_CONSOLE_OUTPUT_BYTES, |cut, whole| {
            format!("{whole} bytes in the rendered answer; this page shows the first {cut}. Use `neo-nexus --node-rpc-json` for the whole answer.")
        })
    }

    fn tool() -> Self {
        Self::new(MAX_TOOL_OUTPUT_BYTES, |cut, whole| {
            format!("{whole} bytes in the rendered answer; this tool returns the first {cut}. Narrow the parameters, or use the node page console for the whole answer.")
        })
    }

    fn new(limit: usize, tail: fn(usize, usize) -> String) -> Self {
        Self {
            prefix: Vec::new(),
            bytes: 0,
            limit,
            tail,
        }
    }

    pub(crate) fn render_page(
        method: &str,
        value: serde_json::Value,
    ) -> Result<Self, ChainQueryError> {
        Self::page().render(method, value)
    }

    pub(crate) fn render_tool(
        method: &str,
        value: serde_json::Value,
    ) -> Result<Self, ChainQueryError> {
        Self::tool().render(method, value)
    }

    pub(crate) fn render_chat(
        method: &str,
        value: serde_json::Value,
        chars: usize,
    ) -> Result<String, ChainQueryError> {
        // Keep at least one full character beyond the chat limit. Only the
        // conversation owns the Unicode cutoff and its localized notice.
        let mut reply = Self::page();
        reply.limit = chars.saturating_add(1).saturating_mul(4);
        reply
            .render(method, value)
            .map(|reply| Self::prefix_text(reply.prefix))
    }

    fn render(
        mut self,
        method: &str,
        mut value: serde_json::Value,
    ) -> Result<Self, ChainQueryError> {
        crate::redaction::redact_web_rpc(method, &mut value);
        serde_json::to_writer_pretty(&mut self, &value)
            .map_err(|_| ChainQueryError::Unexpected("Cannot render this RPC reply.".into()))?;
        Ok(self)
    }

    fn append(&mut self, buf: &[u8]) {
        let take = buf.len().min(self.limit - self.prefix.len());
        self.prefix.extend_from_slice(&buf[..take]);
        self.bytes += buf.len();
    }

    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    fn clip(mut self, rendered: &str) -> String {
        self.append(rendered.as_bytes());
        self.finish("")
    }

    fn prefix_text(prefix: Vec<u8>) -> String {
        // The byte ceiling may split the final character, even across writes.
        String::from_utf8(prefix).unwrap_or_else(|error| {
            let cut = error.utf8_error().valid_up_to();
            let mut prefix = error.into_bytes();
            prefix.truncate(cut);
            String::from_utf8(prefix).expect("the validated UTF-8 prefix")
        })
    }

    pub(crate) fn finish(self, warning: &str) -> String {
        let mut text = Self::prefix_text(self.prefix);
        if self.bytes > self.limit {
            let note = (self.tail)(text.len(), self.bytes);
            text.reserve_exact("\n… ".len() + note.len() + warning.len());
            text.push_str("\n… ");
            text.push_str(&note);
        }
        // Journal failures are separate from the answer's byte budget.
        text.push_str(warning);
        text
    }
}

impl std::io::Write for ConsoleReply {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.append(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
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
    console_audit(
        node,
        actor,
        method,
        ConsoleParams::Raw(params_json),
        outcome.as_ref().map(String::len).map_err(String::as_str),
    )
}

/// The journal needs useful height and flag hints, never an arbitrary string,
/// nested object or encoded payload. MCP already has decoded parameters.
pub(crate) enum ConsoleParams<'a> {
    Raw(&'a str),
    Parsed(&'a serde_json::Value),
}

impl ConsoleParams<'_> {
    fn hint(self) -> String {
        let parsed;
        let value = match self {
            Self::Parsed(value) => value,
            Self::Raw(raw) => {
                if raw.len() > MAX_CONSOLE_SCAN_BYTES {
                    return format!("[{} bytes of parameters omitted]", raw.len());
                }
                let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
                    return "[invalid parameters]".into();
                };
                parsed = value;
                &parsed
            }
        };
        let Some(args) = value.as_array() else {
            return "[invalid parameters]".into();
        };
        if args.len() <= MAX_CONSOLE_FIELD_CHARS / 2
            && args
                .iter()
                .all(|v| v.is_boolean() || v.is_null() || v.is_number())
        {
            let hint = value.to_string();
            if hint.len() <= MAX_CONSOLE_FIELD_CHARS {
                return hint;
            }
        }
        format!("[{} parameter(s) omitted]", args.len())
    }
}

fn refusal_hint(reason: &str) -> String {
    // Do not cut through a host or credential before masking. Large messages
    // contribute only complete words, and embedded JSON is never evidence.
    let prefix = if reason.len() > MAX_CONSOLE_SCAN_BYTES {
        let end = reason.as_bytes()[..MAX_CONSOLE_SCAN_BYTES]
            .iter()
            .rposition(u8::is_ascii_whitespace)
            .unwrap_or(0);
        &reason[..end]
    } else {
        reason
    };
    let prefix = prefix
        .split(['{', '"', '\\'])
        .next()
        .unwrap_or_default()
        .trim();
    if prefix.is_empty() {
        return format!("RPC error ({} bytes of detail omitted)", reason.len());
    }
    let safe = crate::redaction::redact_sensitive_text(prefix);
    crate::redaction::hide_model_locations(&safe)
        .chars()
        .take(MAX_CONSOLE_FIELD_CHARS)
        .collect()
}

pub(crate) fn console_audit(
    node: &NodeConfig,
    actor: &str,
    method: &str,
    params: ConsoleParams<'_>,
    outcome: Result<usize, &str>,
) -> NewRuntimeEvent {
    let bounded = |value: &str| -> String {
        crate::redaction::redact_sensitive_text(value)
            .chars()
            .take(MAX_CONSOLE_FIELD_CHARS)
            .collect()
    };
    let method = bounded(if outcome.is_err() {
        crate::chain_state::console_method_label(method)
    } else {
        method
    });
    let params = params.hint();
    let message = match outcome {
        Ok(bytes) => format!("{actor} · {method} {params} answered ({bytes} bytes rendered)"),
        Err(error) => format!(
            "{actor} · {method} {params} refused: {}",
            refusal_hint(error)
        ),
    };
    NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::RpcConsoleCommand,
        severity: EventSeverity::Info,
        message,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/core/node_chain_console.rs"]
mod tests;
