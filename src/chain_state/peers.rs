//! P2P peer topology and connectivity inspection.
//!
//! Evaluates whether a node is actively connected to the peer-to-peer network
//! or dangerously isolated (0 peers / network partition).
//!
//! **A reply that cannot be read is not a zero.** Counting an unparseable
//! answer as no peers classifies a node nobody could read as isolated, which
//! is the one verdict an operator acts on immediately. The probe therefore
//! fails with the shape it could not read instead of inventing a count.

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
pub enum PeerConnectivity {
    Healthy,
    Sparse,
    Isolated,
}

impl PeerConnectivity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Sparse => "sparse",
            Self::Isolated => "isolated",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerEndpoint {
    pub address: String,
    pub port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerTelemetry {
    pub endpoint: String,
    pub family: ChainFamily,
    pub connected_count: u64,
    pub unconnected_count: Option<u64>,
    pub bad_count: Option<u64>,
    pub connectivity: PeerConnectivity,
    pub sample_peers: Vec<PeerEndpoint>,
}

impl PeerTelemetry {
    pub fn to_cli_text(&self) -> String {
        let mut lines = vec![
            format!("peer-telemetry: {}", self.connectivity.label()),
            format!("endpoint: {}", self.endpoint),
            format!("family: {}", self.family),
            format!("connected-peers: {}", self.connected_count),
        ];
        if let Some(unconnected) = self.unconnected_count {
            lines.push(format!("unconnected-peers: {unconnected}"));
        }
        if let Some(bad) = self.bad_count {
            lines.push(format!("bad-peers: {bad}"));
        }
        for peer in &self.sample_peers {
            if let Some(port) = peer.port {
                lines.push(format!("peer: {}:{}", peer.address, port));
            } else {
                lines.push(format!("peer: {}", peer.address));
            }
        }
        lines.join("\n")
    }
}

/// What a `getpeers` reply states about connectivity.
///
/// `None` from [`peer_list`] means the reply carries no connected list at all,
/// which says nothing about the peer count — an empty list is a real zero and
/// is returned as one.
struct PeerList {
    connected: u64,
    unconnected: Option<u64>,
    bad: Option<u64>,
    sample: Vec<PeerEndpoint>,
}

fn peer_list(value: &Value) -> Option<PeerList> {
    let connected = value.get("connected").and_then(Value::as_array)?;
    let unconnected = value.get("unconnected").and_then(Value::as_array);
    let bad = value.get("bad").and_then(Value::as_array);
    let sample = connected
        .iter()
        .take(8)
        .filter_map(|item| {
            let address = item.get("address").and_then(Value::as_str)?;
            Some(PeerEndpoint {
                address: address.to_string(),
                port: item
                    .get("port")
                    .and_then(Value::as_u64)
                    .and_then(|p| u16::try_from(p).ok()),
            })
        })
        .collect();
    Some(PeerList {
        connected: connected.len() as u64,
        unconnected: unconnected.map(|arr| arr.len() as u64),
        bad: bad.map(|arr| arr.len() as u64),
        sample,
    })
}

/// Probes a node's P2P connectivity status and peer counts.
pub fn peer_telemetry(
    endpoint: &str,
    family: ChainFamily,
    timeout: Duration,
) -> Result<PeerTelemetry, ChainQueryError> {
    TelemetryProbe::new(endpoint, family, &|| true).peers(timeout)
}

impl TelemetryProbe<'_> {
    pub(crate) fn peers(&self, timeout: Duration) -> Result<PeerTelemetry, ChainQueryError> {
        let agent = agent(timeout);
        match self.family {
            ChainFamily::NeoN3 => probe_neo_n3_peers(&agent, self),
            ChainFamily::NeoX => probe_neox_peers(&agent, self),
        }
    }
}

fn probe_neo_n3_peers(
    agent: &ureq::Agent,
    probe: &TelemetryProbe<'_>,
) -> Result<PeerTelemetry, ChainQueryError> {
    if let Some(peers_val) = probe.preferred(agent, "getpeers", json!([]), "getconnectioncount")? {
        if let Some(list) = peer_list(&peers_val) {
            return Ok(PeerTelemetry {
                endpoint: probe.endpoint.to_string(),
                family: ChainFamily::NeoN3,
                connected_count: list.connected,
                unconnected_count: list.unconnected,
                bad_count: list.bad,
                connectivity: classify_connectivity(list.connected),
                sample_peers: list.sample,
            });
        }
    }

    // A reply without a connected list says nothing about the peer count, so
    // ask for the count rather than reporting isolation.
    let count_val = probe.call(agent, "getconnectioncount", json!([]))?;
    let connected_count = reply_quantity(&count_val).ok_or_else(|| {
        ChainQueryError::Unexpected("getconnectioncount answered without a peer count".to_string())
    })?;

    let connectivity = classify_connectivity(connected_count);
    Ok(PeerTelemetry {
        endpoint: probe.endpoint.to_string(),
        family: ChainFamily::NeoN3,
        connected_count,
        unconnected_count: None,
        bad_count: None,
        connectivity,
        sample_peers: Vec::new(),
    })
}

fn probe_neox_peers(
    agent: &ureq::Agent,
    probe: &TelemetryProbe<'_>,
) -> Result<PeerTelemetry, ChainQueryError> {
    let count_val = probe.call(agent, "net_peerCount", json!([]))?;
    let connected_count = reply_quantity(&count_val).ok_or_else(|| {
        ChainQueryError::Unexpected("net_peerCount answered without a peer count".to_string())
    })?;

    let connectivity = classify_connectivity(connected_count);
    Ok(PeerTelemetry {
        endpoint: probe.endpoint.to_string(),
        family: ChainFamily::NeoX,
        connected_count,
        unconnected_count: None,
        bad_count: None,
        connectivity,
        sample_peers: Vec::new(),
    })
}

fn classify_connectivity(connected_count: u64) -> PeerConnectivity {
    match connected_count {
        0 => PeerConnectivity::Isolated,
        1..=2 => PeerConnectivity::Sparse,
        _ => PeerConnectivity::Healthy,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/chain_state/peers/tests.rs"]
mod tests;
