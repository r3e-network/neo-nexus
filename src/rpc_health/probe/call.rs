use std::{io::Read, time::Duration};

use crate::observe::MAX_RESPONSE_BYTES;
use anyhow::{Context, Result};
use serde_json::{json, Value};

pub(super) fn call_method(
    agent: &ureq::Agent,
    endpoint: &str,
    method: &'static str,
    remaining: Duration,
    limited: &mut bool,
) -> Result<Value> {
    const REQUEST_ID: &str = "neonexus-health";
    let body = json!({
        "jsonrpc": "2.0",
        "id": REQUEST_ID,
        "method": method,
        "params": []
    });
    let response = agent
        .post(endpoint)
        .timeout(remaining)
        .set("Content-Type", "application/json")
        .send_string(&body.to_string())
        .map_err(|error| match error {
            ureq::Error::Status(status, response) => {
                *limited = crate::utils::pause_rpc_probe(&response);
                anyhow::anyhow!("{method} returned HTTP {status}")
            }
            _ => anyhow::anyhow!("failed to call {method}"),
        })?;
    anyhow::ensure!(
        response.status() == 200 && crate::utils::data_headers_allow_parsing(&response),
        "{method} did not return a complete JSON response"
    );
    anyhow::ensure!(
        !response
            .all("Content-Length")
            .iter()
            .any(|length| { length.parse::<u64>().is_ok_and(|n| n > MAX_RESPONSE_BYTES) }),
        "{method} response exceeds the probe size limit"
    );
    let mut text = String::new();
    response
        .into_reader()
        .take(MAX_RESPONSE_BYTES + 1)
        .read_to_string(&mut text)
        .with_context(|| format!("failed to read {method} response"))?;
    anyhow::ensure!(
        text.len() as u64 <= MAX_RESPONSE_BYTES,
        "{method} response exceeds the probe size limit"
    );
    let mut json: Value =
        serde_json::from_str(&text).with_context(|| format!("{method} returned invalid JSON"))?;
    anyhow::ensure!(
        json.get("id").is_none_or(|id| id == REQUEST_ID)
            && json.get("jsonrpc").is_none_or(|version| version == "2.0"),
        "{method} reply did not match the JSON-RPC request"
    );
    if let Some(error) = json.get("error") {
        if let Some(code) = error.get("code").and_then(Value::as_i64) {
            anyhow::bail!("RPC error {code}");
        }
        anyhow::bail!("RPC error");
    }
    json.get_mut("result")
        .map(Value::take)
        .with_context(|| format!("{method} response is missing result"))
}
