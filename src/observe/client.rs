//! One timed JSON-RPC call, and an honest account of how it went.
//!
//! Two things this does that the liveness probe in `src/rpc_health/` does
//! not, each of which the observation layer depends on:
//!
//! 1. **It times the request.** `RpcHealthRecord` has no latency field and the
//!    probe never took one, which is why the node page could only ever print a
//!    constant where a round-trip figure belonged.
//! 2. **It tells "not implemented" apart from "not answering".** A JSON-RPC
//!    `-32601` means this client has no such method; a transport error means
//!    the node is down. Conflating them is what made a healthy Neo X node —
//!    which has no `getversion` — report as unreachable.
//!
//! Both paths bound the response. `getrawmempool(true)` on a congested chain
//! is unbounded, and a node manager must not be the thing that runs its own
//! host out of memory.

use std::{
    borrow::Cow,
    io::Read,
    time::{Duration, Instant},
};

use serde_json::{json, Value};

use super::evidence::{Evidence, NotSampled, Observation};

mod pool;

/// The most a single response may occupy.
///
/// Generous for the calls this layer makes — a mempool listing on a busy chain
/// is the only one that approaches it — and far below the point where reading
/// a reply threatens the host.
pub(crate) const MAX_RESPONSE_BYTES: u64 = 2 * 1024 * 1024;

/// The JSON-RPC code for "this server has no such method".
///
/// A capability fact, not a fault. Every caller has to treat it differently
/// from a failure, so it is named here rather than repeated as a literal.
const METHOD_NOT_FOUND: i64 = -32601;
const REQUEST_ID: &str = "neonexus-observe";

/// What one call produced.
pub(crate) struct TimedCall {
    /// The `result` field, or why there is none.
    pub(crate) value: Observation<Value>,
    /// Round-trip time. `None` when the call did not complete, because a
    /// failed request has no meaningful duration to report.
    pub(crate) latency_ms: Option<u32>,
    /// Some stops this node's pass. Zero leaves its next due time unchanged.
    pub(super) stop_round: Option<Duration>,
}

/// Build the agent this layer calls with.
///
/// One agent per sampling round rather than per call: `ureq` pools connections
/// on the agent, and a node manager polling twenty nodes every fifteen seconds
/// should not open a fresh TCP connection for each.
pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout(timeout)
        .timeout_connect(timeout)
        .redirects(0)
        .build()
}

/// Call one method and record what came back.
///
/// `now_unix` is passed in rather than read here so that a caller replaying a
/// round — a test, or a rerun against stored input — produces identical
/// evidence.
pub(crate) fn call(
    agent: &ureq::Agent,
    endpoint: &str,
    method: &'static str,
    params: Value,
    now_unix: u64,
) -> TimedCall {
    let reply = post(agent, endpoint, method, params);
    full_reply(reply, method, endpoint, now_unix)
}

pub(super) enum PoolReply {
    Counts(usize, usize),
    Full(TimedCall),
}

/// Only the automatic pool reader can discard the hashes. If this is not
/// the common successful shape, parse the same bytes with the usual rules.
pub(super) fn call_pool(
    agent: &ureq::Agent,
    endpoint: &str,
    method: &'static str,
    now_unix: u64,
) -> PoolReply {
    let reply = post(agent, endpoint, method, json!([true]));
    if let Ok(wire) = &reply {
        if let Some((verified, unverified)) = pool::strict_counts(&wire.text, wire.status) {
            return PoolReply::Counts(verified, unverified);
        }
    }
    PoolReply::Full(full_reply(reply, method, endpoint, now_unix))
}

type PostResult = Result<WireReply, (NotSampled, Option<Duration>)>;

struct WireReply {
    text: String,
    status: u16,
    latency_ms: u32,
    paused: Option<Duration>,
}

fn full_reply(reply: PostResult, method: &'static str, endpoint: &str, now_unix: u64) -> TimedCall {
    match reply {
        Ok(reply) => {
            let mut stop_round = false;
            let value = read_reply(
                &reply.text,
                method,
                endpoint,
                now_unix,
                reply.status,
                REQUEST_ID,
                &mut stop_round,
            );
            TimedCall {
                value,
                latency_ms: Some(reply.latency_ms),
                stop_round: reply.paused.or(stop_round.then_some(Duration::ZERO)),
            }
        }
        Err((reason, stop_round)) => TimedCall {
            value: Observation::Unknown(reason),
            latency_ms: None,
            stop_round,
        },
    }
}

// Only these statuses can carry a result, the authentication gate or the
// legacy method-not-found error. Other bodies never supply observations.
fn rpc_body_status(status: u16) -> bool {
    matches!(status, 200 | 401 | 500)
}

fn http_failure(method: &'static str, status: u16) -> NotSampled {
    NotSampled::CallFailed {
        method,
        detail: format!("RPC returned HTTP {status}"),
    }
}

// Finish a short, unambiguous response for connection reuse and a real RTT.
// Don't wait for a large or open-ended error page, or decode compressed data.
const ERROR_DRAIN_LIMIT: u64 = 1024;

fn drain_small_error(response: ureq::Response) -> bool {
    if response.header("Transfer-Encoding").is_some()
        || response.header("Content-Encoding").is_some()
    {
        return false;
    }
    let lengths = response.all("Content-Length");
    let [length] = lengths.as_slice() else {
        return false;
    };
    let Ok(size) = length.parse::<u64>() else {
        return false;
    };
    if size > ERROR_DRAIN_LIMIT || !length.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    std::io::copy(
        &mut response.into_reader().take(size + 1),
        &mut std::io::sink(),
    )
    .is_ok_and(|read| read == size)
}

fn post(agent: &ureq::Agent, endpoint: &str, method: &'static str, params: Value) -> PostResult {
    let body = json!({
        "jsonrpc": "2.0",
        "id": REQUEST_ID,
        "method": method,
        "params": params,
    });

    let started = Instant::now();
    let response = agent
        .post(endpoint)
        .set("Content-Type", "application/json")
        .send_string(&body.to_string());

    let response = match response {
        Ok(response) => response,
        // `ureq` reports a JSON-RPC server's 4xx/5xx as `Status`. The body may
        // still carry a structured error worth reading — a node behind a proxy
        // returning 500 with `-32601` is a capability fact, not an outage.
        Err(ureq::Error::Status(_, response)) => response,
        Err(error) => {
            return Err((
                NotSampled::CallFailed {
                    method,
                    detail: transport_detail(&error),
                },
                None,
            ));
        }
    };

    let status = response.status();
    let paused = crate::utils::rpc_probe_pause(&response);
    if !crate::utils::data_headers_allow_parsing(&response) {
        return Err((
            NotSampled::CallFailed {
                method,
                detail: "ranged or HTML response".into(),
            },
            paused,
        ));
    }
    let mut text = String::new();
    if !rpc_body_status(status) {
        if !drain_small_error(response) {
            return Err((http_failure(method, status), paused));
        }
    } else if let Err(error) = response
        .into_reader()
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_string(&mut text)
    {
        return Err((
            NotSampled::CallFailed {
                method,
                detail: format!("response could not be read: {error}"),
            },
            None,
        ));
    }

    if text.len() as u64 > MAX_RESPONSE_BYTES {
        return Err((
            NotSampled::CallFailed {
                method,
                detail: "reply exceeded the observation size limit".to_string(),
            },
            None,
        ));
    }
    let latency_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    Ok(WireReply {
        text,
        status,
        latency_ms,
        paused,
    })
}

/// Turn a response body into a value or a reason there is none.
fn read_reply(
    text: &str,
    method: &'static str,
    endpoint: &str,
    now_unix: u64,
    status: u16,
    request_id: &str,
    stop_round: &mut bool,
) -> Observation<Value> {
    *stop_round = status == 429;
    if !rpc_body_status(status) {
        return Observation::Unknown(http_failure(method, status));
    }
    let mut parsed: Value = match serde_json::from_str(text) {
        Ok(parsed) => parsed,
        Err(error) => {
            return Observation::Unknown(NotSampled::CallFailed {
                method,
                detail: format!("reply was not JSON: {error}"),
            })
        }
    };

    // neo-rs rejects authentication before dispatch, so it cannot echo
    // the caller's ID. A normal method error must not suppress siblings.
    if status == 401 {
        *stop_round = parsed.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
            && parsed.get("id") == Some(&Value::Null)
            && parsed.get("result").is_none()
            && parsed.pointer("/error/code").and_then(Value::as_i64) == Some(-600);
        return Observation::Unknown(http_failure(method, status));
    }

    // Older adapters may omit the envelope fields. Explicit mismatches
    // cannot belong to this request, even if they carry a plausible result.
    if parsed.get("id").is_some_and(|id| id != request_id)
        || parsed
            .get("jsonrpc")
            .is_some_and(|version| version != "2.0")
    {
        return Observation::Unknown(NotSampled::CallFailed {
            method,
            detail: "reply did not match the JSON-RPC request".to_string(),
        });
    }

    if let Some(error) = parsed.get("error") {
        let code = error.get("code").and_then(Value::as_i64);
        if code == Some(METHOD_NOT_FOUND) {
            return Observation::Unknown(NotSampled::MethodUnsupported { method });
        }
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("no message");
        // Version errors can be copied into several unknown fields.
        let message = if super::bounded_text(message) {
            Cow::Borrowed(message)
        } else {
            Cow::Owned(format!("RPC message omitted ({} bytes)", message.len()))
        };
        return Observation::Unknown(NotSampled::CallFailed {
            method,
            detail: match code {
                Some(code) => format!("{message} (code {code})"),
                None => message.into_owned(),
            },
        });
    }

    // Preserve a structured RPC error (e.g. -32601 over HTTP 500) above,
    // but a proxy error must not turn a cached response into live evidence.
    if status != 200 {
        return Observation::Unknown(http_failure(method, status));
    }
    match parsed.get_mut("result").map(Value::take) {
        Some(result) => {
            let summary = summarise(method, &result, text.len());
            Observation::Known(
                result,
                Evidence::recorded(method, "result", summary, endpoint, now_unix),
            )
        }
        None => Observation::Unknown(NotSampled::CallFailed {
            method,
            detail: "reply carried neither a result nor an error".to_string(),
        }),
    }
}

/// The N3 pool reader records separate evidence for both counts. Never
/// serialize the hash lists a second time or retain their contents in the
/// intermediate evidence, even if the response has an unexpected shape.
fn summarise(method: &str, value: &Value, reply_bytes: usize) -> String {
    if method == "getrawmempool" {
        let shape = match value {
            Value::Array(_) => "array",
            Value::Object(_) => "object",
            Value::Null => "null",
            _ => "scalar",
        };
        return format!("pool {shape} ({reply_bytes} bytes)");
    }

    if matches!(method, "getblockcount" | "eth_blockNumber")
        && (value.is_object() || value.is_array())
    {
        return format!("invalid block count ({reply_bytes} bytes)");
    }

    // The version parser records its own field evidence. Serializing
    // a large object here would recreate the entire user agent.
    if matches!(method, "getversion" | "web3_clientVersion")
        && (value.is_object() || value.is_array())
    {
        return format!("version reply ({reply_bytes} bytes)");
    }
    const MAX: usize = 200;
    let text = match value {
        Value::String(text) => Cow::Borrowed(text.as_str()),
        other => Cow::Owned(other.to_string()),
    };
    match text.char_indices().nth(MAX) {
        Some((end, _)) => format!("{}… ({} bytes)", &text[..end], text.len()),
        None => text.into_owned(),
    }
}

/// A transport failure in the words an operator can act on.
///
/// `ureq`'s `Display` for a transport error is already a sentence; this drops
/// the URL from it, because the endpoint is recorded separately and repeating
/// it in every message makes a table of failures unreadable.
fn transport_detail(error: &ureq::Error) -> String {
    let text = error.to_string();
    text.split_once(": ")
        .map_or(text.clone(), |(_, detail)| detail.to_string())
}

#[cfg(test)]
#[path = "../../tests/unit/observe/client_tests.rs"]
mod tests;
