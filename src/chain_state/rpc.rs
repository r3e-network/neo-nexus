//! A minimal JSON-RPC client for chain-state reads.
//!
//! Separate from `rpc_health`'s prober: that one asks whether a node answers,
//! this one asks the node questions with parameters and cares about the shape
//! of the answer.

use std::{io::Read, time::Duration};

use serde_json::{json, Value};

use super::model::ChainQueryError;
mod pacing;

const CHAIN_REQUEST_ID: &str = "neonexus-chain-state";
const BINARY_REQUEST_ID: &str = "n3-cache";

fn transport(method: &str, error: ureq::Error) -> ChainQueryError {
    if let ureq::Error::Status(429, response) = error {
        let retry_after = response.header("Retry-After").map(|s| {
            s.trim()
                .parse::<u64>()
                .map(Duration::from_secs)
                .unwrap_or(Duration::MAX)
        });
        return ChainQueryError::RateLimited { retry_after };
    }
    if let ureq::Error::Status(status, _) = error {
        return ChainQueryError::Unreachable(format!("{method} returned HTTP {status}"));
    }
    ChainQueryError::Unreachable(format!("{method}: {error}"))
}

pub(super) const MAX_RPC_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
// The local error summary budget is independent of the reply transport limit.
const MAX_ERROR_REPLY_BYTES: usize = 1024;

/// Strictly read-only JSON-RPC methods permitted by the Neo N3 RPC console.
pub const NEO_N3_READ_ONLY_RPC_METHODS: &[&str] = &[
    "getversion",
    "getblockcount",
    "getblockhash",
    "getstateroot",
    "getbestblockhash",
    "getblock",
    "getblockheader",
    "getconnectioncount",
    "getpeers",
    "getrawmempool",
    "getcommittee",
    "getcandidates",
    "getnextblockvalidators",
    "getrawtransaction",
    "getapplicationlog",
    "gettransactionheight",
    "calculatenetworkfee",
    "getnep17balances",
    "getunclaimedgas",
    "validateaddress",
    "invokefunction",
    "invokescript",
];

/// Strictly read-only JSON-RPC methods permitted by the Neo X RPC console.
pub const NEOX_READ_ONLY_RPC_METHODS: &[&str] = &[
    "web3_clientVersion",
    "eth_chainId",
    "eth_blockNumber",
    "eth_syncing",
    "net_peerCount",
    "eth_gasPrice",
    "eth_maxPriorityFeePerGas",
    "eth_getTransactionCount",
    "eth_estimateGas",
    "eth_getCode",
    "txpool_status",
    "eth_getBalance",
    "eth_getBlockByNumber",
    "eth_getTransactionByHash",
    "eth_getTransactionReceipt",
    "eth_call",
];

// Free-form input must not become an unbounded error or journal payload.
// This only controls how a refusal is shown. Admission uses the exact lists.
pub(crate) fn console_method_label(method: &str) -> &str {
    if method.len() <= 64
        && method
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
        && method
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        method
    } else {
        "[invalid method]"
    }
}

pub(crate) fn console_refusal(method: &str) -> String {
    format!(
        "method '{}' is not permitted in the read-only RPC console",
        console_method_label(method)
    )
}

/// Execute an allowlisted read-only JSON-RPC method against a managed node.
pub fn call_read_only_rpc(
    endpoint: &str,
    family: crate::types::ChainFamily,
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, ChainQueryError> {
    ReadOnlyRpc::new(timeout).read(endpoint, family, method, params, timeout)
}

/// A connection pool scoped to one comparison or simulation. Each read
/// retains its own deadline and goes through the same family allowlist.
pub(crate) struct ReadOnlyRpc {
    agent: ureq::Agent,
    pacing: pacing::Pacing,
}

impl ReadOnlyRpc {
    /// A single read's deadline can expire before the full operation's.
    pub(crate) fn blocked_for(&self, endpoint: &str, remaining: Duration) -> bool {
        self.pacing.blocked_for(endpoint, remaining)
    }

    /// A 2 MiB N3 testnet block exceeds the ordinary console limit after
    /// base64 encoding. This larger bound applies only to binary block reads.
    pub(crate) fn binary_block(
        &self,
        endpoint: &str,
        height: u32,
        timeout: Duration,
    ) -> Result<String, ChainQueryError> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": BINARY_REQUEST_ID,
            "method": "getblock",
            "params": [height,false]
        })
        .to_string();
        self.pacing.run(endpoint, timeout, |remaining| {
            let response = post(
                self.agent.post(endpoint).timeout(remaining),
                "getblock",
                &body,
            )?;
            let text = read_with_limit("getblock", response.into_reader(), 3 * 1024 * 1024)?;
            match parse_result("getblock", &text, BINARY_REQUEST_ID)? {
                Value::String(s) => Ok(s),
                _ => Err(ChainQueryError::Unexpected("Missing binary block".into())),
            }
        })
    }
    pub(crate) fn new(timeout: Duration) -> Self {
        Self {
            agent: agent(timeout),
            pacing: pacing::Pacing::default(),
        }
    }
    pub(crate) fn read(
        &self,
        endpoint: &str,
        family: crate::types::ChainFamily,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ChainQueryError> {
        self.read_scoped(endpoint, family, method, params, timeout, None)
    }

    pub(crate) fn read_scoped(
        &self,
        endpoint: &str,
        family: crate::types::ChainFamily,
        method: &str,
        params: Value,
        timeout: Duration,
        probe: Option<&TelemetryProbe<'_>>,
    ) -> Result<Value, ChainQueryError> {
        let trimmed = method.trim();
        let allowed = match family {
            crate::types::ChainFamily::NeoN3 => NEO_N3_READ_ONLY_RPC_METHODS,
            crate::types::ChainFamily::NeoX => NEOX_READ_ONLY_RPC_METHODS,
        };
        if !allowed.contains(&trimmed) {
            return Err(ChainQueryError::Unexpected(console_refusal(trimmed)));
        }
        if !params.is_array() {
            return Err(ChainQueryError::Unexpected(
                "JSON-RPC params must be a JSON array (e.g. [])".to_string(),
            ));
        }
        self.pacing.run_while(
            endpoint,
            timeout,
            || probe.is_none_or(|p| !p.http_limited() && (p.active)()),
            |remaining| {
                execute(
                    self.agent.post(endpoint).timeout(remaining),
                    trimmed,
                    &params,
                    probe,
                )
            },
        )
    }
}

pub(super) fn agent(timeout: Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(timeout)
        .timeout_connect(timeout)
        .timeout_read(timeout)
        .timeout_write(timeout)
        .build()
}

/// CLI endpoint-only queries do not know which N3 client serves the count.
pub(super) fn n3_tip(client: Option<crate::types::NodeType>, value: &Value) -> Option<u64> {
    let count = value.as_u64();
    match client {
        Some(kind) => crate::observe::neo_n3::exact_index(kind, count.as_ref()),
        None => crate::observe::neo_n3::n3_index(count.as_ref()),
    }
    .map(u64::from)
}

/// One node's explicitly requested peer/pool reads. HTTP 429 closes the
/// endpoint for this probe. A JSON-RPC method limit can leave another
/// method usable. Neither condition persists across operator requests.
pub(crate) struct TelemetryProbe<'a> {
    pub(super) endpoint: &'a str,
    pub(super) family: crate::types::ChainFamily,
    pub(super) client: Option<crate::types::NodeType>,
    active: &'a dyn Fn() -> bool,
    http_limited: std::cell::Cell<bool>,
}

impl<'a> TelemetryProbe<'a> {
    pub(crate) fn new(
        endpoint: &'a str,
        family: crate::types::ChainFamily,
        active: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            endpoint,
            family,
            client: None,
            active,
            http_limited: std::cell::Cell::new(false),
        }
    }

    pub(crate) fn for_node(
        endpoint: &'a str,
        client: crate::types::NodeType,
        active: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            client: Some(client),
            ..Self::new(endpoint, client.family(), active)
        }
    }

    pub(crate) fn http_limited(&self) -> bool {
        self.http_limited.get()
    }

    pub(crate) fn console(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, ChainQueryError> {
        ReadOnlyRpc::new(timeout).read_scoped(
            self.endpoint,
            self.family,
            method,
            params,
            timeout,
            Some(self),
        )
    }

    pub(super) fn call(
        &self,
        agent: &ureq::Agent,
        method: &str,
        params: Value,
    ) -> Result<Value, ChainQueryError> {
        execute(agent.post(self.endpoint), method, &params, Some(self))
    }

    pub(super) fn preferred(
        &self,
        agent: &ureq::Agent,
        method: &str,
        params: Value,
        fallback: &str,
    ) -> Result<Option<Value>, ChainQueryError> {
        match self.call(agent, method, params) {
            Err(err @ ChainQueryError::RateLimited { .. })
                if self.http_limited() || method == fallback =>
            {
                Err(err)
            }
            reply => Ok(reply.ok()),
        }
    }
}

fn execute(
    request: ureq::Request,
    method: &str,
    params: &Value,
    probe: Option<&TelemetryProbe<'_>>,
) -> Result<Value, ChainQueryError> {
    if let Some(scope) = probe {
        if scope.http_limited() {
            return Err(ChainQueryError::RateLimited { retry_after: None });
        }
        if !(scope.active)() {
            return Err(ChainQueryError::Unexpected("Probe stopped".into()));
        }
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": CHAIN_REQUEST_ID,
        "method": method,
        "params": params,
    });
    let response = post(request, method, &body.to_string()).inspect_err(|err| {
        if let (Some(scope), ChainQueryError::RateLimited { .. }) = (probe, err) {
            scope.http_limited.set(true);
        }
    })?;
    let text = read_bounded_response(method, response.into_reader())?;
    parse_result(method, &text, CHAIN_REQUEST_ID)
}

fn post(
    request: ureq::Request,
    method: &str,
    body: &str,
) -> Result<ureq::Response, ChainQueryError> {
    let response = request
        .set("Content-Type", "application/json")
        .send_string(body)
        .map_err(|error| transport(method, error))?;
    // With redirects disabled ureq can return a 3xx response as Ok.
    if response.status() != 200 {
        return Err(ChainQueryError::Unexpected(format!(
            "{method} returned HTTP {}",
            response.status()
        )));
    }
    if !crate::utils::data_headers_allow_parsing(&response) {
        return Err(ChainQueryError::Unexpected(format!(
            "{method} returned a ranged or HTML response"
        )));
    }
    Ok(response)
}

pub(super) fn read_bounded_response(
    method: &str,
    reader: impl Read,
) -> Result<String, ChainQueryError> {
    read_with_limit(method, reader, MAX_RPC_RESPONSE_BYTES)
}
fn read_with_limit(
    method: &str,
    reader: impl Read,
    limit: usize,
) -> Result<String, ChainQueryError> {
    let mut buf = Vec::new();
    reader
        .take((limit + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|error| ChainQueryError::Unreachable(format!("{method}: {error}")))?;
    if buf.len() > limit {
        return Err(ChainQueryError::Unexpected(format!(
            "{method} response exceeded the {limit}-byte limit"
        )));
    }
    String::from_utf8(buf).map_err(|error| {
        ChainQueryError::Unexpected(format!("{method} returned non-UTF-8 response: {error}"))
    })
}

/// Splits a JSON-RPC envelope into `result` or a typed failure.
fn parse_result(method: &str, text: &str, expected_id: &str) -> Result<Value, ChainQueryError> {
    let mut json: Value = serde_json::from_str(text).map_err(|error| {
        ChainQueryError::Unexpected(format!("{method} returned non-JSON: {error}"))
    })?;
    // Legacy replies may omit envelope fields. Explicit fields must match
    // before we trust either a result or a rate-limit signal.
    if json.get("id").is_some_and(|id| id != expected_id)
        || json.get("jsonrpc").is_some_and(|version| version != "2.0")
    {
        return Err(ChainQueryError::Unexpected(format!(
            "{method} response did not match the JSON-RPC request"
        )));
    }
    if let Some(error) = json.get("error") {
        if matches!(error["code"].as_i64(), Some(-32001 | -32005 | 429))
            && error["message"].as_str().is_some_and(|s| {
                s.eq_ignore_ascii_case("too many requests")
                    || s.eq_ignore_ascii_case("rate limit exceeded")
            })
        {
            return Err(ChainQueryError::RateLimited { retry_after: None });
        }
        // Avoid serializing an entire error.data tree just to throw it away.
        // Check the trusted throttle above before discarding oversized detail.
        if text.len() > MAX_ERROR_REPLY_BYTES {
            let code = error
                .get("code")
                .and_then(Value::as_i64)
                .map(|code| format!(" {code}"))
                .unwrap_or_default();
            return Err(ChainQueryError::Unexpected(format!(
                "{method} returned error{code} ({}-byte reply, detail omitted)",
                text.len()
            )));
        }
        // A node that answers with an error is reachable; the request was
        // wrong or unsupported, which is a different problem for the operator.
        return Err(ChainQueryError::Unexpected(format!(
            "{method} returned error: {error}"
        )));
    }
    json.get_mut("result")
        .map(Value::take)
        .ok_or_else(|| ChainQueryError::Unexpected(format!("{method} response has no result")))
}

/// Reads the `stack` of an `invokefunction` result, rejecting a FAULTed VM run.
pub(super) fn invocation_stack(method: &str, result: &Value) -> Result<Value, ChainQueryError> {
    let state = result.get("state").and_then(Value::as_str).unwrap_or("");
    if state != "HALT" {
        let exception = result
            .get("exception")
            .and_then(Value::as_str)
            .unwrap_or("no exception reported");
        return Err(ChainQueryError::Unexpected(format!(
            "{method} did not complete: {state} ({exception})"
        )));
    }
    result
        .get("stack")
        .and_then(|stack| stack.get(0))
        .cloned()
        .ok_or_else(|| ChainQueryError::Unexpected(format!("{method} returned an empty stack")))
}

#[cfg(test)]
#[path = "../../tests/unit/chain_state/rpc/tests.rs"]
mod tests;
