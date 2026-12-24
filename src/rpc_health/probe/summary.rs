use anyhow::{ensure, Context, Result};
use serde_json::Value;

use crate::{rpc_health::RpcMethodHealth, types::ChainFamily};

pub(super) fn method_health<T>(
    method: &'static str,
    result: &Result<T>,
    describe: impl FnOnce(&T) -> String,
) -> RpcMethodHealth {
    RpcMethodHealth {
        method,
        ok: result.is_ok(),
        detail: match result {
            Ok(value) => describe(value),
            Err(error) => error.to_string(),
        },
    }
}

/// Some N3 adapters identify their protocol without naming the client.
/// Keep the method result independent of whether we can show a software label.
pub(super) fn summarize_version(family: ChainFamily, value: &Value) -> Result<Option<String>> {
    let label = if family == ChainFamily::NeoN3 {
        let field = ["useragent", "user_agent", "version"]
            .into_iter()
            .find_map(|key| value.get(key));
        if field.is_none()
            && value
                .pointer("/protocol/network")
                .and_then(Value::as_u64)
                .is_some_and(|magic| u32::try_from(magic).is_ok())
        {
            return Ok(None);
        }
        field.unwrap_or(value).as_str()
    } else {
        value.as_str()
    }
    .context("invalid version response")?;

    // Only display a compact software label. Never stringify the reply,
    // its extra fields, or arbitrary credentials or connection data.
    ensure!(
        label.len() <= 220
            && crate::observe::valid_client_version(label)
            && label.bytes().all(|b| b.is_ascii_alphanumeric()
                || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'+' | b' '))
            && crate::redaction::hide_model_locations(label) == label
            && crate::redaction::redact_sensitive_text(label) == label,
        "invalid version label"
    );
    Ok(Some(label.to_owned()))
}
