//! Whether the committee has designated a node's key for a role.
//!
//! `RoleManagement.getDesignatedByRole(role, index)` is a read-only contract
//! call, so this needs nothing but an RPC endpoint. Designating a key is not
//! read-only — it is a committee-witnessed transaction — and NeoNexus does not
//! do it. Reporting the truth is the whole job here.

use std::time::Duration;

use serde_json::{json, Value};

use crate::roles::ChainRole;

use super::{
    model::{ChainQueryError, DesignationStatus, RoleDesignation},
    rpc::{agent, invocation_stack, TelemetryProbe},
};

/// The `RoleManagement` native contract. Its hash is fixed by the protocol and
/// is the same on every Neo N3 network.
pub const ROLE_MANAGEMENT_HASH: &str = "0x49cf4e5378ffcd4dec034fd98a174c5491e395e2";

/// Asks a node which keys hold `role`, and whether `node_public_key` is one.
///
/// Pass `None` for the key when the node's signing key is unknown: the answer
/// then reports who holds the role without claiming anything about this node.
pub fn designation_status(
    endpoint: &str,
    role: ChainRole,
    node_public_key: Option<&str>,
    timeout: Duration,
) -> DesignationStatus {
    TelemetryProbe::new(endpoint, crate::types::ChainFamily::NeoN3, &|| true).designation(
        role,
        node_public_key,
        timeout,
    )
}

impl TelemetryProbe<'_> {
    pub(crate) fn designation(
        &self,
        role: ChainRole,
        node_public_key: Option<&str>,
        timeout: Duration,
    ) -> DesignationStatus {
        let agent = agent(timeout);
        // RoleManagement takes the next index, which must also fit in a u32.
        let height =
            super::rpc::n3_tip(self.client, &self.call(&agent, "getblockcount", json!([]))?)
                .filter(|tip| *tip < u64::from(u32::MAX))
                .ok_or_else(|| {
                    ChainQueryError::Unexpected(
                        "No unambiguous N3 index for the next designation.".to_string(),
                    )
                })?
                + 1;
        let result = self.call(&agent, "invokefunction", designation_params(role, height))?;
        let designated = designation_keys(&result)?;
        Ok(RoleDesignation {
            role,
            includes_node_key: node_public_key.map(|key| key_in_designated(key, &designated)),
            designated,
        })
    }
}

pub(crate) fn designation_params(role: ChainRole, height: u64) -> Value {
    json!([
        ROLE_MANAGEMENT_HASH,
        "getDesignatedByRole",
        [
            { "type": "Integer", "value": role.on_chain_value().to_string() },
            { "type": "Integer", "value": height.to_string() },
        ]
    ])
}

pub(crate) fn designation_keys(result: &Value) -> Result<Vec<String>, ChainQueryError> {
    if result["stack"].as_array().is_none_or(|s| s.len() != 1) {
        return Err(ChainQueryError::Unexpected(
            "Expected one designation result".into(),
        ));
    }
    let keys = parse_designated(&invocation_stack("getDesignatedByRole", result)?)?;
    if keys.iter().collect::<std::collections::HashSet<_>>().len() != keys.len() {
        return Err(ChainQueryError::Unexpected(
            "Duplicate designated key".into(),
        ));
    }
    Ok(keys)
}

pub(super) fn key_in_designated(node_public_key: &str, designated: &[String]) -> bool {
    let trimmed = node_public_key.trim();
    let normalized = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    designated
        .iter()
        .any(|candidate| candidate.eq_ignore_ascii_case(normalized))
}

/// The contract returns an array of ByteString items, each a base64-encoded
/// compressed public key.
pub(super) fn parse_designated(item: &Value) -> Result<Vec<String>, ChainQueryError> {
    if item["type"] != "Array" {
        return Err(ChainQueryError::Unexpected(
            "expected a designation array".into(),
        ));
    }
    let Some(entries) = item.get("value").and_then(Value::as_array) else {
        return Err(ChainQueryError::Unexpected(
            "getDesignatedByRole did not return an array".to_string(),
        ));
    };
    if entries.len() > 1024 {
        return Err(ChainQueryError::Unexpected(
            "Oversized designation list".into(),
        ));
    }
    entries
        .iter()
        .map(|entry| {
            if entry["type"] != "ByteString" {
                return Err(ChainQueryError::Unexpected(
                    "expected a designated ByteString".into(),
                ));
            }
            entry
                .get("value")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    ChainQueryError::Unexpected("a designated key is not a ByteString".to_string())
                })
                .and_then(decode_public_key)
        })
        .collect()
}

/// Decodes one base64 ByteString into the hex public key operators recognise.
fn decode_public_key(encoded: &str) -> Result<String, ChainQueryError> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let bytes = STANDARD.decode(encoded).map_err(|error| {
        ChainQueryError::Unexpected(format!("a designated key is not base64: {error}"))
    })?;
    if bytes.len() != 33 {
        return Err(ChainQueryError::Unexpected(format!(
            "a designated key is {} bytes, expected a 33-byte compressed point",
            bytes.len()
        )));
    }
    let key: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    if !crate::wallet::crypto::valid_compressed_public_key(&key) {
        return Err(ChainQueryError::Unexpected(
            "invalid designated public key".into(),
        ));
    }
    Ok(key)
}

#[cfg(test)]
#[path = "../../tests/unit/chain_state/designation/tests.rs"]
mod tests;
