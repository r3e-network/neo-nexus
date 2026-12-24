//! Turning samples into a verdict.
//!
//! An **ordered guard chain, first match wins**, so precedence is part of the
//! definition rather than an accident of how the conditions were written:
//!
//! - `Isolated` outranks `Stalled` because zero peers *causes* the stall, and
//!   an operator handed the symptom will go looking for the cause anyway.
//! - `Stalled` outranks `Syncing` because a node that is behind and not moving
//!   is not syncing, however much it would like to be. This is the ordering
//!   that makes the product's headline failure visible instead of comfortable.
//! - `Unknown` sits above everything that could be mistaken for a pass, because
//!   not having looked must never read as having looked and found nothing.
//!
//! Pure: no I/O, no clock, no database. Everything it needs arrives in
//! [`HealthInputs`], which is what lets the tests be state vectors.

use super::{
    derive::Derived,
    health::{Cause, HealthState, NextStep, StallScope, Verdict},
    sample::NodeSample,
};

/// Consecutive liveness failures before a node is called unreachable.
///
/// A single round that got no answer is a blip — a busy host, a slow pause in
/// the client — and must not page anyone. Every surface that turns a failed
/// round into something an operator is told about reads this one number, so the
/// journal and the state machine cannot drift apart.
pub const UNREACHABLE_AFTER_FAILURES: u32 = 3;

/// The floor on how old a sample may be before it stops being evidence.
const DEFAULT_STALE_SAMPLE_SECONDS: u64 = 45;

/// How old a sample may be before it stops being evidence of anything
/// current.
///
/// One function, because three surfaces have to agree on the number: the
/// guard chain that refuses to judge a node from a stale reading, the
/// reference-head election that refuses to measure other nodes against one,
/// and the public status that reports whether the fleet's verdicts are still
/// fresh. Three monitoring intervals, never less than the floor, so a
/// workspace polling every few minutes does not flap healthy nodes to
/// `Unknown` between rounds.
pub fn stale_sample_seconds(monitor_interval_seconds: u64) -> u64 {
    DEFAULT_STALE_SAMPLE_SECONDS.max(monitor_interval_seconds.saturating_mul(3))
}

/// The thresholds the guard chain compares against.
///
/// Derived from what the node reported wherever possible — `stall_seconds`
/// falls out of the node's own block interval — so a chain with four-second
/// blocks and one with fifteen-second blocks are not judged by the same number.
#[derive(Clone, Copy, Debug)]
pub struct HealthPolicy {
    /// How many consecutive evaluations a condition must hold before it counts.
    /// One late block must not page anyone.
    pub confirm_n: u32,
    /// Consecutive liveness failures before a node is called unreachable.
    pub unreachable_after: u32,
    /// How long a node may go without a new block before it is stalled.
    pub stall_seconds: u64,
    /// Blocks behind before a node counts as syncing rather than merely late.
    pub sync_enter_lag: u64,
    /// A sample older than this is not evidence of anything current.
    pub stale_sample_seconds: u64,
    /// Round-trip time above which a node is degraded.
    pub latency_degraded_ms: u32,
}

impl HealthPolicy {
    /// Thresholds scaled to a chain's own block interval.
    ///
    /// `stall_seconds` is twenty blocks, clamped: long enough that an ordinary
    /// slow block is not an incident, short enough that a genuinely stuck node
    /// is caught within minutes. On Neo N3's fifteen-second blocks that is five
    /// minutes; on Neo X's, a little over a minute.
    pub fn for_block_interval(seconds: Option<u64>) -> Self {
        let interval = seconds.unwrap_or(15).max(1);
        Self {
            confirm_n: 2,
            unreachable_after: UNREACHABLE_AFTER_FAILURES,
            stall_seconds: interval.saturating_mul(20).clamp(60, 900),
            sync_enter_lag: (120 / interval).max(10),
            stale_sample_seconds: DEFAULT_STALE_SAMPLE_SECONDS,
            latency_degraded_ms: 1000,
        }
    }

    /// Ensure `stale_sample_seconds` never falls below 3x the configured monitor
    /// interval so slow polling cadences do not flap healthy nodes to `Unknown`.
    pub fn with_monitor_interval(mut self, interval_seconds: u64) -> Self {
        self.stale_sample_seconds = stale_sample_seconds(interval_seconds);
        self
    }
}

/// Everything the guard chain is allowed to look at.
pub struct HealthInputs<'a> {
    pub now_unix: u64,
    /// Whether the supervisor believes a process is running.
    pub process_running: bool,
    /// Whether the operator has asked for this node to be running. A node the
    /// operator stopped is not a problem to be reported.
    pub wants_running: bool,
    /// How long the node has been up, when known. A node inside its startup
    /// grace has not failed to answer; it has not been asked yet.
    pub uptime_seconds: Option<u64>,
    /// How long this client is allowed to take before answering counts.
    pub starting_grace_seconds: u64,
    pub latest: Option<&'a NodeSample>,
    pub derived: &'a Derived,
    pub consecutive_failures: u32,
    /// How many peers this network expects. `None` where that is not knowable,
    /// in which case a low peer count is not held against the node.
    pub expected_peers: Option<u32>,
    pub policy: HealthPolicy,
}

/// Decide what state a node is in, and what to do about it.
pub fn classify(inputs: &HealthInputs<'_>) -> Verdict {
    let node_id = inputs
        .latest
        .map(|sample| sample.node_id.clone())
        .unwrap_or_default();
    let node_link = |id: &str| {
        if id.is_empty() {
            "/nodes".to_string()
        } else {
            format!("/nodes/{id}")
        }
    };
    let logs_link = |id: &str| {
        if id.is_empty() {
            "/logs".to_string()
        } else {
            format!("/logs?node={id}")
        }
    };
    let evidence = |sample: Option<&NodeSample>| {
        sample
            .into_iter()
            .flat_map(|sample| {
                [
                    sample.block_height.evidence(),
                    sample.peers_connected.evidence(),
                    sample.head_block_time_unix.evidence(),
                ]
            })
            .flatten()
            .cloned()
            .collect::<Vec<_>>()
    };

    // 1. The operator stopped it. Not news.
    if !inputs.wants_running && !inputs.process_running {
        return Verdict::new(
            HealthState::Stopped,
            "this node is stopped",
            Vec::new(),
            NextStep::here("Start it", node_link(&node_id)),
        );
    }

    // 2. Inside its startup grace. A client that takes three minutes to open
    //    its store has not failed to answer; it has not been asked yet.
    if let Some(uptime) = inputs.uptime_seconds {
        let answered = inputs.latest.is_some_and(|sample| sample.head_ok);
        if !answered && uptime < inputs.starting_grace_seconds {
            return Verdict::new(
                HealthState::Starting,
                format!(
                    "started {uptime}s ago and has not answered yet; this client is allowed {}s",
                    inputs.starting_grace_seconds
                ),
                Vec::new(),
                NextStep::here("Watch the log", logs_link(&node_id)),
            );
        }
    }

    // 3. Expected to be running, with no process to ask.
    //
    // Reached only after the startup grace above, so a node still coming up is
    // not condemned. Without this a crashed node would fall through to
    // `Unknown` — "not checked yet" — because nothing polls a node the
    // workspace already believes is down, so its failure count never rises.
    if !inputs.process_running {
        return Verdict::new(
            HealthState::Unreachable,
            "this node should be running, and no process is",
            Vec::new(),
            NextStep::here("Start it", node_link(&node_id)),
        );
    }

    // 4. Expected to be running and not answering.
    if inputs.consecutive_failures >= inputs.policy.unreachable_after {
        let detail = inputs
            .latest
            .and_then(|sample| match &sample.block_height {
                super::evidence::Observation::Unknown(reason) => Some(reason.to_string()),
                _ => None,
            })
            .unwrap_or_else(|| "no reply".to_string());
        return Verdict::new(
            HealthState::Unreachable,
            format!(
                "no answer in {} consecutive checks — {detail}",
                inputs.consecutive_failures
            ),
            Vec::new(),
            NextStep::here("Read the log", logs_link(&node_id)),
        );
    }

    // 5. Not enough is known. This is the state that must never look like a
    //    pass: a node that has never been probed used to render identically to
    //    a healthy one.
    let Some(latest) = inputs.latest else {
        return Verdict::new(
            HealthState::Unknown,
            "this node has not been checked yet",
            Vec::new(),
            NextStep::here("Open the node", node_link(&node_id)),
        );
    };
    if !latest.head_ok || !latest.block_height.is_known() {
        let reason = match &latest.block_height {
            super::evidence::Observation::Unknown(reason) => reason.to_string(),
            super::evidence::Observation::Unanswerable(reason) => (*reason).to_string(),
            _ => "no height was read".to_string(),
        };
        let next = if latest.endpoint.is_empty() {
            NextStep::here("Set an RPC port", format!("/nodes/{node_id}/edit"))
        } else {
            NextStep::here("Read the log", format!("/logs?node={node_id}"))
        };
        return Verdict::new(HealthState::Unknown, reason, Vec::new(), next);
    }
    let Some(age) = inputs.now_unix.checked_sub(latest.sampled_at_unix) else {
        return Verdict::new(
            HealthState::Unknown,
            "the newest reading is dated in the future. Check the clocks before comparing heights",
            evidence(Some(latest)),
            NextStep::here("Open the node", node_link(&node_id)),
        );
    };
    if age > inputs.policy.stale_sample_seconds {
        return Verdict::new(
            HealthState::Unknown,
            format!("the newest reading is {age}s old, which is too stale to judge"),
            evidence(Some(latest)),
            NextStep::here("Open the node", node_link(&node_id)),
        );
    }

    // 6. Answering, with nobody to talk to. Ranked above the stall it causes.
    if inputs.expected_peers != Some(0)
        && latest
            .peers_connected
            .value()
            .copied()
            .or(inputs.derived.peers_connected)
            == Some(0)
    {
        return Verdict::new(
            HealthState::Isolated,
            "the node is answering but has no connected peers, so it cannot receive new blocks",
            evidence(Some(latest)),
            NextStep::here(
                "Check its network settings",
                format!("/nodes/{node_id}/edit"),
            ),
        )
        .with_cause(Some(Cause::NoPeers));
    }

    // 7. Answering promptly, and going nowhere. The failure this layer exists
    //    for, and the one a process watchdog cannot see.
    if let Some(scope) = stall_scope(inputs) {
        let local = inputs.derived.height_unchanged_seconds.unwrap_or(0);
        let height = latest.block_height.value().copied().unwrap_or(0);
        let mut reason = if local >= inputs.policy.stall_seconds {
            format!("block count {height} has not advanced in {local}s, and the node is still answering")
        } else {
            let lag = inputs.derived.chain_lag_seconds.unwrap_or_default();
            format!("the latest block is {lag}s old, and the node is still answering at block count {height}")
        };
        if scope == StallScope::Chain {
            reason.push_str(". No node on this chain in this workspace is ahead of it — the chain is what stopped");
        }
        return Verdict::new(
            HealthState::Stalled,
            reason,
            evidence(Some(latest)),
            NextStep::here("Read the log", format!("/logs?node={node_id}")),
        )
        .with_scope(scope)
        .with_cause(stall_cause(inputs));
    }

    // 8. Behind, and catching up.
    if let Some(verdict) = syncing(inputs, &node_id, &evidence(Some(latest))) {
        return verdict;
    }

    // 9. Working, with something worth knowing.
    if let Some(verdict) = degraded(inputs, latest, &node_id, &evidence(Some(latest))) {
        return verdict;
    }

    // Preserve independent failures above. A contradictory pair of counts
    // cannot establish that a node is keeping up.
    if latest.headers_trail_blocks() {
        return Verdict::new(
            HealthState::Unknown,
            super::neo_n3::INVERTED_HEADERS,
            [
                latest.block_height.evidence(),
                latest.header_height.evidence(),
            ]
            .into_iter()
            .flatten()
            .cloned()
            .collect(),
            NextStep::here("Check the next sample", node_link(&node_id)),
        );
    }

    Verdict::new(
        HealthState::Healthy,
        format!(
            "at block count {}, answering, and keeping up",
            latest.block_height.value().copied().unwrap_or(0)
        ),
        evidence(Some(latest)),
        NextStep::here("Open the node", node_link(&node_id)),
    )
}

/// Whether the node is stalled, and whose problem it is.
///
/// Two independent witnesses, either sufficient. `height_unchanged_seconds`
/// works with no reference and no trust in the clock, but cannot tell a stuck
/// node from a halted chain and is blind for the first stall window after a
/// fresh start. `chain_lag_seconds` is immediate — a node that starts and syncs
/// to a three-day-old head is stale on its first sample — but depends on the
/// local clock, so it is dropped entirely when the clock looks wrong.
fn stall_scope(inputs: &HealthInputs<'_>) -> Option<StallScope> {
    let latest = inputs.latest?;
    // Answering is what separates this from Unreachable.
    if !latest.head_ok {
        return None;
    }
    // A node still inside its grace has not been up long enough for "no
    // progress" to mean anything.
    if inputs
        .uptime_seconds
        .is_some_and(|uptime| uptime < inputs.starting_grace_seconds)
    {
        return None;
    }

    let local_stale = inputs
        .derived
        .height_unchanged_seconds
        .is_some_and(|seconds| seconds >= inputs.policy.stall_seconds);
    // The chain-lag witness only applies to a node that is not producing.
    // A node doing its initial sync is hours behind the head while climbing
    // every round, and without this gate its distance from the head would read
    // as a stall — which outranks `Syncing`, so the most common state a new
    // node passes through would page an operator.
    let chain_stale = !inputs.derived.height_advanced_in_window
        && !inputs.derived.clock_suspect
        && inputs
            .derived
            .chain_lag_seconds
            .is_some_and(|lag| lag >= inputs.policy.stall_seconds as i64);
    if !(local_stale || chain_stale) {
        return None;
    }

    // Scope: when this node holds the highest head this workspace can see and
    // that head has not moved, the chain is what stopped and restarting this
    // node will not help. Behind the reference, the stall is this node's own.
    Some(if inputs.derived.head_lag == Some(0) {
        StallScope::Chain
    } else {
        StallScope::Node
    })
}

/// What the same round's evidence suggests is behind the stall.
fn stall_cause(inputs: &HealthInputs<'_>) -> Option<Cause> {
    let latest = inputs.latest?;
    match (
        latest
            .peers_connected
            .value()
            .copied()
            .or(inputs.derived.peers_connected),
        inputs.expected_peers,
    ) {
        (Some(0), expected) if expected != Some(0) => Some(Cause::NoPeers),
        (Some(connected), Some(expected)) if connected < expected => {
            Some(Cause::PeersBelowExpected {
                connected,
                expected,
            })
        }
        _ if inputs.derived.clock_suspect => Some(Cause::ClockSuspect),
        _ => None,
    }
}

fn syncing(
    inputs: &HealthInputs<'_>,
    node_id: &str,
    evidence: &[super::evidence::Evidence],
) -> Option<Verdict> {
    let latest = inputs.latest?;
    // Neo X answers the question directly; nothing needs to be inferred.
    let behind = |gap: &u64| *gap > inputs.policy.sync_enter_lag;
    let detail = if latest.syncing.value() == Some(&true) {
        "the node reports it is still catching up".to_owned()
    } else if let Some(lag) = inputs.derived.head_lag.filter(behind) {
        format!("{lag} blocks behind the chain head")
    } else {
        let gap = inputs.derived.header_gap.filter(behind)?;
        format!("{gap} blocks behind the headers it already holds")
    };
    Some(Verdict::new(
        HealthState::Syncing,
        detail,
        evidence.to_vec(),
        NextStep::here("Watch progress", format!("/nodes/{node_id}")),
    ))
}

fn degraded(
    inputs: &HealthInputs<'_>,
    latest: &NodeSample,
    node_id: &str,
    evidence: &[super::evidence::Evidence],
) -> Option<Verdict> {
    if let Some(latency) = latest.head_latency_ms {
        if latency > inputs.policy.latency_degraded_ms {
            return Some(Verdict::new(
                HealthState::Degraded,
                format!("RPC answered in {latency}ms, which is slow enough to affect callers"),
                evidence.to_vec(),
                NextStep::here("Open the node", format!("/nodes/{node_id}")),
            ));
        }
    }
    if let (Some(connected), Some(expected)) = (
        latest
            .peers_connected
            .value()
            .copied()
            .or(inputs.derived.peers_connected),
        inputs.expected_peers,
    ) {
        if connected > 0 && connected < expected {
            return Some(
                Verdict::new(
                    HealthState::Degraded,
                    format!(
                        "{connected} connected peers, below the {expected} this network expects"
                    ),
                    evidence.to_vec(),
                    NextStep::here(
                        "Check its network settings",
                        format!("/nodes/{node_id}/edit"),
                    ),
                )
                .with_cause(Some(Cause::PeersBelowExpected {
                    connected,
                    expected,
                })),
            );
        }
    }
    if let Some((from, to)) = inputs.derived.height_regressed {
        return Some(Verdict::new(
            HealthState::Degraded,
            format!("block count went backwards from {from} to {to}, which means a reorg or a changed data directory"),
            evidence.to_vec(),
            NextStep::here("Read the log", format!("/logs?node={node_id}")),
        ));
    }
    None
}

#[cfg(test)]
#[path = "../../tests/unit/observe/classify_tests.rs"]
mod tests;
