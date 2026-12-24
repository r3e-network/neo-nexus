//! Committee, validators and the candidate vote.
//!
//! All three are plain RPC reads. Vote signing is separate and requires an
//! explicitly approved intent in the node transaction CLI.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use serde_json::{json, Value};

use super::{
    model::{CandidateStanding, ChainQueryError, GovernanceSnapshot},
    rpc::{ReadOnlyRpc, TelemetryProbe},
};

/// Reads the committee, the next round's validators, and the candidate vote.
pub fn governance_snapshot(
    endpoint: &str,
    timeout: Duration,
) -> Result<GovernanceSnapshot, ChainQueryError> {
    governance_with(endpoint, timeout, None).map(|(_, _, report)| report)
}

impl TelemetryProbe<'_> {
    pub(crate) fn governance(
        &self,
        timeout: Duration,
    ) -> Result<GovernanceSnapshot, ChainQueryError> {
        self.governance_at(timeout).map(|(_, _, report)| report)
    }

    pub(crate) fn governance_at(
        &self,
        timeout: Duration,
    ) -> Result<(u64, String, GovernanceSnapshot), ChainQueryError> {
        governance_with(self.endpoint, timeout, Some(self))
    }
}

fn governance_with(
    endpoint: &str,
    timeout: Duration,
    probe: Option<&TelemetryProbe<'_>>,
) -> Result<(u64, String, GovernanceSnapshot), ChainQueryError> {
    let started = Instant::now();
    let pool = ReadOnlyRpc::new(timeout);
    read_governance(probe.and_then(|p| p.client), |method, params| {
        let remaining = timeout
            .checked_sub(started.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| {
                ChainQueryError::Unreachable("Governance query deadline reached".into())
            })?;
        pool.read_scoped(
            endpoint,
            crate::types::ChainFamily::NeoN3,
            method,
            params,
            remaining,
            probe,
        )
    })
}

fn read_governance(
    client: Option<crate::types::NodeType>,
    read: impl Fn(&str, Value) -> Result<Value, ChainQueryError>,
) -> Result<(u64, String, GovernanceSnapshot), ChainQueryError> {
    let head = || {
        let height = super::rpc::n3_tip(client, &read("getblockcount", json!([]))?)
            .ok_or_else(|| ChainQueryError::Unexpected("Invalid governance block count".into()))?;
        let value = read("getblockhash", json!([height]))?;
        let hash = value.as_str().unwrap_or_default();
        let hex = hash.strip_prefix("0x").unwrap_or(hash);
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ChainQueryError::Unexpected(
                "Invalid governance block hash".into(),
            ));
        }
        Ok((height, format!("0x{}", hex.to_ascii_lowercase())))
    };
    for _ in 0..2 {
        let before = head()?;
        let committee = public_key_list(&read("getcommittee", json!([]))?, "getcommittee")?;
        let next_validators = public_key_list(
            &read("getnextblockvalidators", json!([]))?,
            "getnextblockvalidators",
        )?;
        if let Err(error) = check_memberships(&committee, &next_validators) {
            // A head change between the two reads may explain the mismatch.
            // Never request candidate votes for an inconsistent sample.
            if head()? == before {
                return Err(error);
            }
            continue;
        }
        let candidates = parse_candidates(&read("getcandidates", json!([]))?)?;
        if head()? == before {
            return Ok((
                before.0,
                before.1,
                GovernanceSnapshot {
                    committee,
                    next_validators,
                    candidates,
                },
            ));
        }
    }
    Err(ChainQueryError::Unexpected(
        "Chain head changed during both governance samples".into(),
    ))
}

pub(crate) fn check_memberships(
    committee: &[String],
    validators: &[String],
) -> Result<(), ChainQueryError> {
    let members = committee.iter().collect::<HashSet<_>>();
    if validators.iter().any(|key| !members.contains(key)) {
        return Err(ChainQueryError::Unexpected(
            "Validator set is inconsistent with the committee".into(),
        ));
    }
    Ok(())
}

/// `getcommittee` returns bare hex strings; `getnextblockvalidators` returns
/// objects carrying a `publickey`. Both shapes are accepted so one helper
/// serves both, rather than failing on a difference that does not matter here.
pub(crate) fn public_key_list(
    result: &Value,
    method: &'static str,
) -> Result<Vec<String>, ChainQueryError> {
    let Some(entries) = result.as_array() else {
        return Err(ChainQueryError::Unexpected(format!(
            "{method} did not return an array"
        )));
    };
    if entries.is_empty() || entries.len() > 1024 {
        return Err(ChainQueryError::Unexpected(format!(
            "{method} returned an invalid membership count"
        )));
    }
    let mut seen = HashSet::new();
    entries
        .iter()
        .map(|entry| {
            entry
                .as_str()
                .or_else(|| entry.get("publickey").and_then(Value::as_str))
                .filter(|key| crate::wallet::crypto::valid_compressed_public_key(key))
                .map(str::to_ascii_lowercase)
                .filter(|key| seen.insert(key.clone()))
                .ok_or_else(|| {
                    ChainQueryError::Unexpected(format!("{method} returned a malformed entry"))
                })
        })
        .collect()
}

/// `getcandidates` returns `{publickey, votes}` with the vote count as a
/// decimal *string*, because NEO totals exceed what JSON numbers carry safely.
pub(crate) fn parse_candidates(result: &Value) -> Result<Vec<CandidateStanding>, ChainQueryError> {
    let Some(entries) = result.as_array() else {
        return Err(ChainQueryError::Unexpected(
            "getcandidates did not return an array".to_string(),
        ));
    };
    let mut seen = HashSet::new();
    let mut candidates: Vec<CandidateStanding> = entries
        .iter()
        .map(|entry| {
            let public_key = entry
                .get("publickey")
                .and_then(Value::as_str)
                .filter(|key| crate::wallet::crypto::valid_compressed_public_key(key))
                .map(str::to_ascii_lowercase)
                .filter(|key| seen.insert(key.clone()))
                .ok_or_else(|| {
                    ChainQueryError::Unexpected("Invalid or duplicate candidate public key".into())
                })?;
            let votes = match entry.get("votes") {
                None => 0,
                Some(value) => value
                    .as_i64()
                    .or_else(|| {
                        value
                            .as_str()
                            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                            .and_then(|s| s.parse().ok())
                    })
                    .filter(|v| *v >= 0)
                    .ok_or_else(|| {
                        ChainQueryError::Unexpected("Invalid candidate vote total".into())
                    })?,
            };
            Ok(CandidateStanding { public_key, votes })
        })
        .collect::<Result<_, ChainQueryError>>()?;
    // Highest vote first, so the top of the tail is what an operator reads.
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.votes));
    Ok(candidates)
}

#[cfg(test)]
#[path = "../../tests/unit/chain_state/governance/tests.rs"]
mod tests;
