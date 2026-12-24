//! Mempool and transaction pool backlog inspection.
//!
//! Evaluates whether a node's transaction pool is healthy, processing normally,
//! or facing unverified transaction backlogs / spam congestion.
//!
//! **A reply that cannot be read is not an empty pool.** Counting an unparseable
//! answer as zero transactions reports a node nobody could read as idle, so the
//! probe fails with the shape it could not read instead of inventing a count.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::types::ChainFamily;

use super::{
    model::{reply_quantity, ChainQueryError},
    rpc::{agent, TelemetryProbe},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MempoolCongestion {
    Normal,
    Elevated,
    Congested,
}

impl MempoolCongestion {
    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Elevated => "elevated",
            Self::Congested => "congested",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MempoolTelemetry {
    pub endpoint: String,
    pub family: ChainFamily,
    pub total_count: u64,
    pub verified_count: Option<u64>,
    pub unverified_count: Option<u64>,
    pub congestion: MempoolCongestion,
}

impl MempoolTelemetry {
    pub fn to_cli_text(&self) -> String {
        let mut lines = vec![
            format!("mempool-telemetry: {}", self.congestion.label()),
            format!("endpoint: {}", self.endpoint),
            format!("family: {}", self.family),
            format!("total-transactions: {}", self.total_count),
        ];
        if let Some(verified) = self.verified_count {
            lines.push(format!("verified-transactions: {verified}"));
        }
        if let Some(unverified) = self.unverified_count {
            lines.push(format!("unverified-transactions: {unverified}"));
        }
        lines.join("\n")
    }
}

/// The counts a detailed `getrawmempool [true]` reply states: total, verified
/// and unverified.
///
/// `None` when the reply is not an object carrying at least one of the two
/// lists, because a reply with neither says nothing about the pool.
fn detailed_pool(value: &Value) -> Option<(u64, Option<u64>, Option<u64>)> {
    let object = value.as_object()?;
    let verified = object.get("verified").and_then(Value::as_array);
    let unverified = object.get("unverified").and_then(Value::as_array);
    if verified.is_none() && unverified.is_none() {
        return None;
    }
    let verified_count = verified.map(|arr| arr.len() as u64);
    let unverified_count = unverified.map(|arr| arr.len() as u64);
    Some((
        verified_count.unwrap_or(0) + unverified_count.unwrap_or(0),
        verified_count,
        unverified_count,
    ))
}

/// The size of a plain transaction list, or `None` when the reply is not one.
fn listed_pool(value: &Value) -> Option<u64> {
    value.as_array().map(|arr| arr.len() as u64)
}

/// Probes a node's transaction pool depth and congestion level.
pub fn mempool_telemetry(
    endpoint: &str,
    family: ChainFamily,
    timeout: Duration,
) -> Result<MempoolTelemetry, ChainQueryError> {
    TelemetryProbe::new(endpoint, family, &|| true).mempool(timeout)
}

impl TelemetryProbe<'_> {
    pub(crate) fn mempool(&self, timeout: Duration) -> Result<MempoolTelemetry, ChainQueryError> {
        let agent = agent(timeout);
        match self.family {
            ChainFamily::NeoN3 => probe_neo_n3_mempool(&agent, self),
            ChainFamily::NeoX => probe_neox_mempool(&agent, self),
        }
    }
}

fn probe_neo_n3_mempool(
    agent: &ureq::Agent,
    probe: &TelemetryProbe<'_>,
) -> Result<MempoolTelemetry, ChainQueryError> {
    // Try detailed query first: getrawmempool [true]
    if let Some(res) = probe.preferred(agent, "getrawmempool", json!([true]), "getrawmempool")? {
        if let Some((total_count, verified_count, unverified_count)) = detailed_pool(&res) {
            return Ok(MempoolTelemetry {
                endpoint: probe.endpoint.to_string(),
                family: ChainFamily::NeoN3,
                total_count,
                verified_count,
                unverified_count,
                congestion: classify_congestion(total_count),
            });
        }
        if let Some(total_count) = listed_pool(&res) {
            return Ok(MempoolTelemetry {
                endpoint: probe.endpoint.to_string(),
                family: ChainFamily::NeoN3,
                total_count,
                verified_count: None,
                unverified_count: None,
                congestion: classify_congestion(total_count),
            });
        }
    }

    // Fallback: getrawmempool []
    let res = probe.call(agent, "getrawmempool", json!([]))?;
    let total_count = listed_pool(&res).ok_or_else(|| {
        ChainQueryError::Unexpected("getrawmempool answered without a transaction list".to_string())
    })?;
    let congestion = classify_congestion(total_count);
    Ok(MempoolTelemetry {
        endpoint: probe.endpoint.to_string(),
        family: ChainFamily::NeoN3,
        total_count,
        verified_count: None,
        unverified_count: None,
        congestion,
    })
}

fn probe_neox_mempool(
    agent: &ureq::Agent,
    probe: &TelemetryProbe<'_>,
) -> Result<MempoolTelemetry, ChainQueryError> {
    // Try eth_getBlockTransactionCountByNumber(["pending"]). A reply that
    // cannot be read as a count is no more usable than a failed call, so it
    // falls through to txpool_status instead of failing the whole probe while
    // a supported method is still available.
    let pending = probe
        .preferred(
            agent,
            "eth_getBlockTransactionCountByNumber",
            json!(["pending"]),
            "txpool_status",
        )?
        .and_then(|res| reply_quantity(&res));
    let total_count = match pending {
        Some(total_count) => total_count,
        None => {
            // Fallback: txpool_status
            let res = probe.call(agent, "txpool_status", json!([]))?;
            let field = |name: &str| {
                res.get(name).and_then(reply_quantity).ok_or_else(|| {
                    ChainQueryError::Unexpected(format!("txpool_status answered without {name}"))
                })
            };
            field("pending")?
                .checked_add(field("queued")?)
                .ok_or_else(|| {
                    ChainQueryError::Unexpected(
                        "txpool_status transaction count overflow".to_string(),
                    )
                })?
        }
    };

    let congestion = classify_congestion(total_count);
    Ok(MempoolTelemetry {
        endpoint: probe.endpoint.to_string(),
        family: ChainFamily::NeoX,
        total_count,
        verified_count: None,
        unverified_count: None,
        congestion,
    })
}

fn classify_congestion(total_count: u64) -> MempoolCongestion {
    if total_count > 2000 {
        MempoolCongestion::Congested
    } else if total_count >= 500 {
        MempoolCongestion::Elevated
    } else {
        MempoolCongestion::Normal
    }
}

#[cfg(test)]
#[path = "../../tests/unit/chain_state/mempool/tests.rs"]
mod tests;
