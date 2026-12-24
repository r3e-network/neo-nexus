//! Operator-only local preview, shared by the Health tab and the built-in assistant.
//! No RPC, model, agent dispatch, identifiers or configuration in the plan.

use crate::{
    core::node_health::{
        duration_label, identity_period, process_verdict_boundary, NodeChainDetail, SampleNetwork,
    },
    observe::{stale_sample_seconds, HealthState, NodeHealth, NodeSample, NotSampled, Observation},
    rpc_health::{node_rpc_endpoint, RpcHealthMonitorPolicy},
    types::{ChainFamily, Network, NodeConfig, NodeType},
};
use serde_json::{json, Value};

pub(super) const INTENT: &str = "node.diagnose";

pub(super) use crate::observe::neo_n3;

pub(super) fn block_index(node: &NodeConfig, sample: &NodeSample) -> Option<u64> {
    block_index_from_count(node, sample.block_height.value())
}

pub(super) fn block_index_from_count(node: &NodeConfig, count: Option<&u64>) -> Option<u64> {
    match node.node_type.family() {
        ChainFamily::NeoN3 => neo_n3::exact_index(node.node_type, count).map(u64::from),
        ChainFamily::NeoX => count?.checked_sub(1),
    }
}

pub(super) fn count_notice(node: &NodeConfig, sample: &NodeSample) -> Option<&'static str> {
    if neo_n3::saturated_count(node.node_type, sample.block_height.value()) {
        Some(neo_n3::SATURATED_BLOCK)
    } else if neo_n3::saturated_count(node.node_type, sample.header_height.value()) {
        Some(neo_n3::SATURATED_HEADER)
    } else if node.node_type.family() == ChainFamily::NeoN3 && sample.headers_trail_blocks() {
        Some(neo_n3::INVERTED_HEADERS)
    } else {
        None
    }
}

pub(super) use crate::core::node_health::expected_magic;

pub(super) fn network_compatible(
    node: &NodeConfig,
    sample: &NodeSample,
    lab_magic: Option<u32>,
) -> bool {
    magic_compatible(node, sample.observed_magic.value().copied(), lab_magic)
}

pub(super) fn magic_compatible(
    node: &NodeConfig,
    observed: Option<u64>,
    lab_magic: Option<u32>,
) -> bool {
    expected_magic(node, lab_magic)
        .zip(observed)
        .is_none_or(|(expected, actual)| u64::from(expected) == actual)
}

pub(super) struct Reading<'a> {
    pub sample: &'a NodeSample,
    pub age: u64,
    pub ttl: u64,
    pub earlier_match_age: Option<u64>,
}

impl Reading<'_> {
    pub(super) fn identity(&self, node: &NodeConfig) -> &'static str {
        if node.node_type.family() != ChainFamily::NeoN3 || node.network == Network::Private {
            "unverified"
        } else if self.sample.observed_magic.value().is_some() {
            "matched"
        } else if self.earlier_match_age.is_some() {
            "prior_match"
        } else {
            "unverified"
        }
    }

    /// Compare with the nearest higher reading from this process. Validate
    /// both observations, including the lifetime of each network match.
    pub(super) fn rollback_check(
        &self,
        node: &NodeConfig,
        earlier: &[NodeSample],
        monitor: Option<RpcHealthMonitorPolicy>,
        health: Option<&NodeHealth>,
        boundary: Option<u64>,
        now: u64,
    ) -> Option<(String, u64)> {
        if node.node_type != NodeType::NeoRs
            || self.identity(node) == "unverified"
            || count_notice(node, self.sample).is_some()
            || self.sample.peers_connected.value() == Some(&0)
        {
            return None;
        }
        let current = block_index(node, self.sample)?;
        let mut newer = self.sample.sampled_at_unix;
        for (i, sample) in earlier.iter().enumerate() {
            if !sample.head_ok
                || sample.node_id != node.id
                || sample.endpoint != self.sample.endpoint
                || sample.sampled_at_unix >= newer
                || !network_compatible(node, sample, None)
                || count_notice(node, sample).is_some()
                || !matches!(
                    sample.observed_magic,
                    Observation::Known(_, _)
                        | Observation::Unknown(NotSampled::NotRecorded | NotSampled::NeverSampled)
                )
            {
                return None;
            }
            newer = sample.sampled_at_unix;
            let previous = block_index(node, sample)?;
            if previous > current {
                let prior = reading(
                    node,
                    Some(sample),
                    monitor,
                    health,
                    boundary,
                    SampleNetwork {
                        lab_magic: None,
                        prior: crate::core::node_health::prior_identity(&earlier[i..]),
                    },
                    now,
                )
                .ok()?;
                return (prior.identity(node) != "unverified").then(|| (
                    format!("Block index {current} is below an earlier reading of {previous}. Verify the network and compare the tip by hash."),
                    self.ttl.min(prior.ttl),
                ));
            }
        }
        None
    }

    pub(super) fn covers_verdict(&self, node: &NodeConfig, health: &NodeHealth, now: u64) -> bool {
        health.node_id == node.id
            && health.since_unix <= health.evaluated_at_unix
            && block_index(node, self.sample).is_some()
            && (matches!(
                health.state,
                HealthState::Isolated | HealthState::Degraded | HealthState::Stalled
            ) || count_notice(node, self.sample).is_none())
            && (self.sample.sampled_at_unix..=now).contains(&health.evaluated_at_unix)
    }
}

/// Saved alerts and reassuring verdicts obey the same source, clock and
/// process boundaries. A process failure need not have a valid block count.
pub(super) fn current_verdict<'a>(
    node: &NodeConfig,
    detail: &'a NodeChainDetail,
    now: u64,
    last_process_change: Option<u64>,
) -> Option<(&'a NodeHealth, u64)> {
    let health = detail.view.health.as_ref()?;
    let evaluated = health.evaluated_at_unix;
    let policy = detail.monitor?.normalized();
    if detail.view.node_id != node.id
        || health.node_id != node.id
        || health.since_unix > evaluated
        || !policy.enabled
        || last_process_change
            .max(detail.last_process_change)
            .is_some_and(|at| evaluated <= at)
    {
        return None;
    }
    let age = now.checked_sub(evaluated)?;
    let ttl = stale_sample_seconds(policy.interval_seconds).checked_sub(age)? + 1;
    match health.state {
        HealthState::Stopped if !node.status.is_stopped() => None,
        HealthState::Starting if !node.status.is_active() => None,
        HealthState::Stopped
        | HealthState::Starting
        | HealthState::Unreachable
        | HealthState::Unknown => {
            if detail.view.latest.as_ref().is_some_and(|sample| {
                sample.sampled_at_unix > evaluated
                    || sample.node_id != node.id
                    || sample.endpoint != node_rpc_endpoint(node)
                    || !network_compatible(node, sample, detail.network.lab_magic)
            }) {
                return None;
            }
            Some((health, ttl))
        }
        _ => {
            let row = detail_reading(node, Some(detail), now, last_process_change).ok()?;
            row.covers_verdict(node, health, now)
                .then_some((health, row.ttl.min(ttl)))
        }
    }
}

pub(super) fn detail_reading<'a>(
    node: &NodeConfig,
    detail: Option<&'a NodeChainDetail>,
    now: u64,
    last_process_change: Option<u64>,
) -> Result<Reading<'a>, String> {
    let detail = detail.filter(|d| d.view.node_id == node.id);
    reading(
        node,
        detail.and_then(|d| d.view.latest.as_ref()),
        detail.and_then(|d| d.monitor),
        detail.and_then(|d| d.view.health.as_ref()),
        last_process_change.max(detail.and_then(|d| d.last_process_change)),
        detail.map(|d| d.network).unwrap_or_default(),
        now,
    )
}

/// Only the newest observation can be current. Never search backwards for
/// a working endpoint or use a derived magic with no time of observation.
pub(super) fn reading<'a>(
    node: &NodeConfig,
    sample: Option<&'a NodeSample>,
    monitor: Option<RpcHealthMonitorPolicy>,
    health: Option<&NodeHealth>,
    last_process_change: Option<u64>,
    network: SampleNetwork,
    now: u64,
) -> Result<Reading<'a>, String> {
    if !node.status.is_running() {
        return Err("The process is not running. Wait for a new sample after startup.".into());
    }
    if node.rpc_port == 0 {
        return Err("RPC is disabled. No chain readings are available.".into());
    }
    if sample.is_none() && last_process_change.is_some() {
        return Err("Waiting for the first sample after startup.".into());
    }
    let sample = sample
        .filter(|s| s.node_id == node.id && s.endpoint == node_rpc_endpoint(node))
        .ok_or("No sample for this endpoint. Check RPC monitoring and wait for a new reading.")?;
    let age = now
        .checked_sub(sample.sampled_at_unix)
        .ok_or("The sample is dated in the future. Check the clocks before comparing heights.")?;
    let policy = monitor
        .ok_or("Monitoring settings unavailable. Sample freshness cannot be verified.")?
        .normalized();
    if !policy.enabled {
        return Err("Monitoring is off. Saved readings are historical.".into());
    }
    let lifetime = stale_sample_seconds(policy.interval_seconds);
    if age > lifetime {
        return Err(format!(
            "The last reading is {} old. Wait for a fresh sample before comparing heights.",
            duration_label(age)
        ));
    }
    let boundary = last_process_change.max(
        health
            .filter(|h| h.node_id == node.id)
            .and_then(process_verdict_boundary),
    );
    if boundary.is_some_and(|at| at > now) {
        return Err(
            "The process record is dated in the future. Check the clocks before comparing heights."
                .into(),
        );
    }
    if boundary.is_some_and(|at| sample.sampled_at_unix <= at) {
        return Err("Waiting for the first sample after startup.".into());
    }
    if !sample.head_ok {
        return Err(
            "No usable block count in the latest sample. Check the RPC endpoint and connection."
                .into(),
        );
    }
    let mut ttl = lifetime - age + 1;
    let mut earlier_match_age = None;
    if let Some(expected) = expected_magic(node, network.lab_magic) {
        const NETWORK_CONFLICT: &str =
            "The last network reading differs from the selected network. Check the RPC endpoint.";
        if sample
            .observed_magic
            .value()
            .is_some_and(|&actual| actual != u64::from(expected))
        {
            return Err(NETWORK_CONFLICT.into());
        }
        if let (None, Some((magic, at))) = (sample.observed_magic.value(), network.prior) {
            let period = identity_period(policy);
            // SQLite orders same-second samples by insertion id. A prior
            // conflict still blocks a reading, but same-second matches do not certify it.
            if at <= sample.sampled_at_unix
                && now - at <= period
                && boundary.is_none_or(|change| at > change)
            {
                if magic != u64::from(expected) {
                    return Err(NETWORK_CONFLICT.into());
                }
                // A lab registration can exclude a wrong chain. It is not a
                // public preset and must never be labeled as a public match.
                if node.network != Network::Private && at < sample.sampled_at_unix {
                    earlier_match_age = Some(now - at);
                    ttl = ttl.min(period - (now - at) + 1);
                }
            }
        }
    }
    Ok(Reading {
        sample,
        age,
        ttl,
        earlier_match_age,
    })
}

/// The local node-diagnose.v1.json fixture pins this read-only contract.
pub(super) fn plan(node: &NodeConfig) -> Option<Value> {
    if node.node_type != NodeType::NeoRs
        || !matches!(node.network, Network::Mainnet | Network::Testnet)
    {
        return None;
    }
    Some(json!({
        "schema": "neoos.intent.plan/v1",
        "intent": INTENT,
        "network": node.network.to_string(),
        "chain": "n3",
        "mode": "read_only",
        "steps": ["node.health", "node.sync", "node.review"],
        "canSign": false,
        "canBroadcast": false,
        "canExecute": false,
        "audience": "operator"
    }))
}
