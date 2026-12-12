//! A minimal JSON-RPC client for chain-state reads.
//!
//! Separate from `rpc_health`'s prober: that one asks whether a node answers,
//! this one asks the node questions with parameters and cares about the shape
//! of the answer.

use std::{io::Read, time::Duration};

use serde_json::{json, Value};

use super::model::ChainQueryError;
mod pacing;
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
    ChainQueryError::Unreachable(format!("{method}: {error}"))
}

pub(super) const MAX_RPC_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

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
            "id": "n3-cache",
            "method": "getblock",
            "params": [height,false]
        })
        .to_string();
        self.pacing.run(endpoint, timeout, |remaining| {
            let response = self
                .agent
                .post(endpoint)
                .timeout(remaining)
                .set("Content-Type", "application/json")
                .send_string(&body)
                .map_err(|e| transport("getblock", e))?;
            let text = read_with_limit("getblock", response.into_reader(), 3 * 1024 * 1024)?;
            match parse_result("getblock", &text)? {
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
        let trimmed = method.trim();
        let allowed = match family {
            crate::types::ChainFamily::NeoN3 => NEO_N3_READ_ONLY_RPC_METHODS,
            crate::types::ChainFamily::NeoX => NEOX_READ_ONLY_RPC_METHODS,
        };
        if !allowed.contains(&trimmed) {
            return Err(ChainQueryError::Unexpected(format!(
                "method '{trimmed}' is not permitted in the read-only RPC console"
            )));
        }
        if !params.is_array() {
            return Err(ChainQueryError::Unexpected(
                "JSON-RPC params must be a JSON array (e.g. [])".to_string(),
            ));
        }
        self.pacing.run(endpoint, timeout, |remaining| {
            execute(
                self.agent.post(endpoint).timeout(remaining),
                trimmed,
                &params,
            )
        })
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

/// Calls a JSON-RPC method and returns its `result`.
pub(super) fn call(
    agent: &ureq::Agent,
    endpoint: &str,
    method: &str,
    params: Value,
) -> Result<Value, ChainQueryError> {
    execute(agent.post(endpoint), method, &params)
}

fn execute(request: ureq::Request, method: &str, params: &Value) -> Result<Value, ChainQueryError> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": "neonexus-chain-state",
        "method": method,
        "params": params,
    });
    let response = request
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
        .map_err(|error| transport(method, error))?;
    let text = read_bounded_response(method, response.into_reader())?;
    parse_result(method, &text)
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
pub(super) fn parse_result(method: &str, text: &str) -> Result<Value, ChainQueryError> {
    let json: Value = serde_json::from_str(text).map_err(|error| {
        ChainQueryError::Unexpected(format!("{method} returned non-JSON: {error}"))
    })?;
    if let Some(error) = json.get("error") {
        if matches!(error["code"].as_i64(), Some(-32001 | -32005 | 429))
            && error["message"].as_str().is_some_and(|s| {
                s.eq_ignore_ascii_case("too many requests")
                    || s.eq_ignore_ascii_case("rate limit exceeded")
            })
        {
            return Err(ChainQueryError::RateLimited { retry_after: None });
        }
        // A node that answers with an error is reachable; the request was
        // wrong or unsupported, which is a different problem for the operator.
        return Err(ChainQueryError::Unexpected(format!(
            "{method} returned error: {error}"
        )));
    }
    json.get("result")
        .cloned()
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
