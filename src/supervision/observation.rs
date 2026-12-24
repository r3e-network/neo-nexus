//! The loop that asks the fleet what it can see, and writes down the answers.
//!
//! This replaces the automatic half of `probe_rpc_health`, which sampled **one
//! node per tick**: a twenty-node fleet learned each node's state every twenty
//! seconds at best, and a hundred-node fleet every hundred seconds. Anything
//! built on top of it — a stall detector, an attention queue — would have been
//! reporting history. The manual probe behind the Node page's "check now"
//! button is untouched; it is the scheduled one that moves here.
//!
//! It runs on its own thread rather than inside the supervision tick. A pass is
//! blocking I/O bounded by `max_nodes_per_tick × probe_timeout`, and the
//! supervision tick is what notices a crashed node and restarts it. Sharing a
//! thread would put a dozen seconds of unreachable-node timeouts in front of
//! every restart, which is the one thing the loop exists to do promptly.
//!
//! While the console still reads `rpc_health_checks`, every round is written to
//! both tables. The legacy row is derived from the same sample rather than from
//! a second probe, so the two can never disagree, and the status-change journal
//! entry an operator is used to seeing keeps arriving.

mod consistency;
pub(super) use consistency::advisor::Advisor as UpgradeAdvisor;
mod evaluate;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    health_events::{
        automatic_rpc_health_event_is_due, rpc_health_event_severity, rpc_health_notice,
    },
    observe::{
        head_method, run_pass_for, NodeSample, ObservationPolicy, Scheduler, SAMPLES_KEPT_PER_NODE,
    },
    repository::{ObservationWrite, ObservationWriter, StoredObservation},
    rpc_health::{RpcHealthReport, RpcHealthStatus, RpcMethodHealth},
    types::NodeConfig,
};

use self::evaluate::{evaluate_fleet, HealthTracker};
use super::state::EngineState;

/// How often the thread wakes to see whether anything is due.
///
/// Waking is nearly free — the scheduler answers from memory — so this is short
/// enough that a node coming due is sampled promptly, and the actual rate is
/// set by the policy rather than by this.
const WAKE: Duration = Duration::from_secs(1);

/// What the loop carries between passes.
#[derive(Default)]
pub(super) struct ObservationState {
    neofs: crate::neofs::Monitor,
    block_cache: crate::core::block_cache::Monitor,
    backfill: crate::core::block_cache::backfill::Monitor,
    consistency: consistency::Tracker,
    scheduler: Scheduler,
    health: HealthTracker,
    /// Node ids seen, so ones that disappear can be forgotten.
    known: Vec<String>,
    /// The RPC status this loop last put in the journal for a node, so a round
    /// that says the same thing writes nothing and a blip writes nothing at all.
    /// Seeded from the stored row the first time a node is seen, so a restart
    /// does not re-announce a node already known to be down.
    announced_rpc_health: BTreeMap<String, Option<RpcHealthStatus>>,
    /// When the fleet's health was last judged. `None` until the first pass, so
    /// a freshly started workspace evaluates immediately rather than showing
    /// nothing for a monitoring interval.
    last_evaluation: Option<Instant>,
    /// Whether the last pass could not read the RPC health monitor policy.
    ///
    /// That read happens on every wake, so the entry saying the loop has
    /// stopped is written once per failure rather than once a second.
    policy_read_failing: bool,
    /// Whether the last evaluation could not read the stored node health.
    ///
    /// Evaluation runs on the monitoring interval rather than on every wake,
    /// so the entry saying the fleet was not judged is written once per
    /// failure rather than once a second.
    health_read_failing: bool,
}

impl ObservationState {
    /// Only membership is stable across wakes. The scheduler still compares
    /// the current running processes and RPC sources on every pass.
    fn sync_membership(&mut self, nodes: &[NodeConfig]) {
        if self.known.iter().eq(nodes.iter().map(|node| &node.id)) {
            return;
        }
        if !self.known.is_empty() {
            let current: BTreeSet<_> = nodes.iter().map(|node| node.id.as_str()).collect();
            for id in &self.known {
                if !current.contains(id.as_str()) {
                    self.scheduler.forget(id);
                    self.health.forget(id);
                    self.announced_rpc_health.remove(id);
                }
            }
        }
        self.known.clear();
        self.known.extend(nodes.iter().map(|node| node.id.clone()));
    }
}

/// Sample the fleet until told to stop.
pub(super) fn run_observation_loop(state: EngineState, stop: Arc<AtomicBool>) {
    let mut observation = ObservationState::default();
    while !stop.load(Ordering::Relaxed) {
        observe_once(&state, &mut observation);
        thread::sleep(WAKE);
    }
}

fn observe_once(state: &EngineState, observation: &mut ObservationState) {
    // The monitor policy and the observation budget are one decision about how
    // the loop runs, so a failure to read either skips the pass rather than
    // running it with a batch size or timeout nobody chose.
    let mut due = Vec::new();
    let snapshot = state
        .repository
        .observation_snapshot_for(|nodes, monitor, budget| {
            let policy = ObservationPolicy {
                enabled: monitor.enabled,
                max_nodes_per_tick: budget.max_nodes_per_tick,
                probe_timeout: budget.probe_timeout_duration(),
                min_period: monitor.interval_duration(),
            };
            let running = nodes.iter().filter(|node| node.status.is_running());
            due = observation.scheduler.plan_pass(running, &policy);
            !due.is_empty()
        });
    let snapshot = match snapshot {
        Ok(snapshot) => {
            if observation.policy_read_failing {
                observation.policy_read_failing = false;
                log::info!(
                    "neo-nexus: the RPC health monitor policy could be read again; observation resumes"
                );
                if let Err(write_error) = state.repository.record_read_recovered(
                    EventKind::RpcHealthMonitorPolicyUnreadable,
                    "The RPC health monitor policy could be read again, so observation resumes: \
                     RPC health, fleet health, the block cache, NeoFS, backfill and the \
                     consistency checks run again.",
                ) {
                    log::error!(
                        "neo-nexus: could not journal that the RPC health monitor policy is readable again: {write_error}"
                    );
                }
            }
            snapshot
        }
        Err(error) => {
            // Everything below hangs off this one read: sampling, the fleet
            // health verdict, the block cache, the NeoFS and backfill monitors
            // and the consistency checks. Returning in silence left the console
            // showing the last values as if they were current, and nothing
            // anywhere said the loop had stopped — the same silence an
            // unreadable restart policy had.
            if !observation.policy_read_failing {
                observation.policy_read_failing = true;
                log::warn!(
                    "neo-nexus: could not read the RPC health monitor policy, skipping this observation pass: {error}"
                );
                let message = crate::redaction::redact_multiline(&format!(
                    "The RPC health monitor policy could not be read, so this pass sampled nothing: no RPC health, fleet health, block cache, NeoFS, backfill or consistency check ran. {error}"
                ));
                if let Err(write_error) = state.repository.record_event(NewRuntimeEvent {
                    node_id: None,
                    node_name: None,
                    kind: EventKind::RpcHealthMonitorPolicyUnreadable,
                    severity: EventSeverity::Warning,
                    message,
                }) {
                    log::error!(
                        "neo-nexus: could not journal that the RPC health monitor policy is unreadable: {write_error}"
                    );
                }
            }
            return;
        }
    };
    let monitor = snapshot.monitor;
    if !monitor.enabled {
        // Instances may be removed or replaced while monitoring is off. A new
        // pass must rediscover them rather than inherit pending verdicts or
        // backoff. Other monitors own their own work and remain paused.
        observation.scheduler = Scheduler::default();
        observation.known.clear();
        observation.health = HealthTracker::default();
        observation.announced_rpc_health.clear();
        observation.last_evaluation = None;
        return;
    }

    // A failed read is not an empty fleet: `sync_membership` would drop
    // everything the loop remembers about every node, and the next pass would
    // rebuild it from scratch.
    let nodes = match snapshot.nodes {
        Ok(nodes) => nodes,
        Err(error) => {
            log::warn!(
                "neo-nexus: could not read the observation sources, skipping this pass: {error}"
            );
            return;
        }
    };
    observation.sync_membership(&nodes);
    let running = nodes.iter().filter(|node| node.status.is_running());
    let Some(now_unix) = current_unix_time() else {
        return;
    };

    let round = run_pass_for(
        &mut observation.scheduler,
        running,
        due,
        snapshot.budget.probe_timeout_duration(),
        now_unix,
    );
    let writes = record_round(state, snapshot.writer, &nodes, &round.samples, observation);
    if writes.wrote_sample {
        if let Err(error) = state
            .repository
            .prune_node_samples_keep_recent_per_node(SAMPLES_KEPT_PER_NODE)
        {
            log::warn!("neo-nexus: failed to prune node samples: {error}");
        }
    }
    if writes.source_changed {
        // The rest of this pass needs a complete current inventory. Omitting
        // one member could create a false quorum alarm. Leave evaluation due
        // for the next ordinary wake, without polling unchanged nodes again.
        return;
    }

    // Judged on the monitoring interval rather than on every wake, which is
    // what makes "a state must be seen twice" mean two intervals instead of two
    // seconds. Every node is judged, not only the ones sampled: nothing polls a
    // node the workspace believes is down, so a crashed node would otherwise
    // keep the verdict it held when it died.
    let due = observation
        .last_evaluation
        .is_none_or(|last| last.elapsed() >= monitor.interval_duration());
    observation
        .block_cache
        .tick(&state.repository, &nodes, due, |node, evidence| {
            observation.consistency.assess_cache(state, node, evidence)
        });
    observation
        .backfill
        .tick(&state.repository, &nodes, due, |node, evidence| {
            observation.consistency.assess_cache(state, node, evidence)
        });
    for incident in observation.neofs.tick(&state.repository, due) {
        observation.consistency.assess_neofs(state, incident);
    }
    if due {
        observation.last_evaluation = Some(Instant::now());
        match evaluate_fleet(
            state,
            &observation.scheduler,
            &nodes,
            &mut observation.health,
            now_unix,
            monitor.interval_seconds,
        ) {
            Ok(histories) => {
                if observation.health_read_failing {
                    observation.health_read_failing = false;
                    log::info!(
                        "neo-nexus: the reads the fleet verdict depends on could be read again; fleet evaluation resumes"
                    );
                    if let Err(write_error) = state.repository.record_read_recovered(
                        EventKind::NodeHealthUnreadable,
                        "The reads the fleet verdict depends on could be read again, so fleet evaluation \
                         resumes: verdicts, lab quorum and validator consensus are judged again.",
                    ) {
                        log::error!(
                            "neo-nexus: could not journal that the stored node health is readable again: {write_error}"
                        );
                    }
                }
                observation
                    .consistency
                    .tick(state, &nodes, now_unix, Some(&histories));
            }
            Err(error) => {
                // Every surface reads the stored verdicts back as current, so
                // a round that judged nothing leaves the console showing
                // whatever it last believed — and nothing anywhere said the
                // verdicts had stopped moving.
                if !observation.health_read_failing {
                    observation.health_read_failing = true;
                    log::warn!(
                        "neo-nexus: could not read a read the fleet verdict depends on, skipping this evaluation: {error}"
                    );
                    let message = crate::redaction::redact_multiline(&format!(
                        "A read the fleet verdict depends on could not be read, so this round judged nothing: no fleet health verdict was computed or stored, and no lab quorum or validator consensus verdict was evaluated. The console keeps showing the last verdicts, which are no longer current. {error}"
                    ));
                    if let Err(write_error) = state.repository.record_event(NewRuntimeEvent {
                        node_id: None,
                        node_name: None,
                        kind: EventKind::NodeHealthUnreadable,
                        severity: EventSeverity::Warning,
                        message,
                    }) {
                        log::error!(
                            "neo-nexus: could not journal that the stored node health is unreadable: {write_error}"
                        );
                    }
                }
                // The checks that read no verdict still run — the block cache,
                // identity and chain comparisons do not depend on one. Only the
                // two that would have to invent a verdict are skipped.
                observation.consistency.tick(state, &nodes, now_unix, None);
            }
        }
    }
    observation
        .consistency
        .poll(state, &nodes, &observation.scheduler);
}

#[derive(Default)]
struct RoundWrites {
    wrote_sample: bool,
    source_changed: bool,
}

fn record_round(
    state: &EngineState,
    writer: ObservationWriter,
    nodes: &[NodeConfig],
    samples: &[NodeSample],
    observation: &mut ObservationState,
) -> RoundWrites {
    let rows: Vec<_> = samples
        .iter()
        .filter_map(|sample| {
            let node = nodes.iter().find(|node| node.id == sample.node_id)?;
            if crate::types::validate_node_id(&node.id).is_err() {
                log::warn!("neo-nexus: ignoring observation with invalid node ID");
                return None;
            }
            Some(ObservationWrite {
                node,
                sample,
                // No endpoint is not evidence of a failed RPC call.
                rpc: (node.rpc_port != 0).then(|| legacy_report(node, sample)),
                read_previous: !observation.announced_rpc_health.contains_key(&node.id),
            })
        })
        .collect();
    let Ok(saved) = writer.record_observations(&rows) else {
        log::warn!("neo-nexus: could not commit the automatic observation round");
        return RoundWrites::default();
    };

    let mut writes = RoundWrites::default();
    let mut wrote_rpc = false;
    for (row, outcome) in rows.into_iter().zip(saved) {
        let node = row.node;
        if let StoredObservation::Superseded { sample_saved } = outcome {
            writes.wrote_sample |= sample_saved;
            writes.source_changed = true;
            observation.scheduler.forget(&node.id);
            observation.health.forget(&node.id);
            observation.announced_rpc_health.remove(&node.id);
            continue;
        }
        if matches!(outcome, StoredObservation::Rejected) {
            log::warn!("neo-nexus: failed to record sample for {}", node.id);
            continue;
        }
        writes.wrote_sample = true;
        let (Some(report), StoredObservation::WithRpc(previous)) = (row.rpc, outcome) else {
            continue;
        };
        wrote_rpc = true;
        let Ok(previous) = previous else {
            log::warn!(
                "neo-nexus: could not read the previous RPC health for {}; skipping the automatic transition check",
                node.id
            );
            continue;
        };
        let announced = observation
            .announced_rpc_health
            .entry(node.id.clone())
            .or_insert(previous);
        if automatic_rpc_health_event_is_due(
            *announced,
            report.status,
            observation.scheduler.consecutive_failures(&node.id),
        ) {
            state.journal(
                node,
                EventKind::RpcHealthChecked,
                rpc_health_event_severity(report.status),
                format!("Automatic RPC health: {}", rpc_health_notice(&report)),
            );
            *announced = Some(report.status);
        }
    }
    // This cleanup covers the entire workspace, not just this round's nodes.
    if wrote_rpc {
        if let Err(error) = state
            .repository
            .prune_rpc_health_keep_recent_per_node(super::probes::RPC_HEALTH_RETAIN_PER_NODE)
        {
            log::warn!("neo-nexus: failed to prune RPC health history: {error}");
        }
    }
    writes
}

/// The same round, in the shape the console still reads.
///
/// Liveness controls scheduling. A reply without a usable count cannot
/// announce a recovery. Classes that were not due have no bearing on it.
fn legacy_report(node: &NodeConfig, sample: &NodeSample) -> RpcHealthReport {
    use crate::observe::{NotSampled, Observation};
    let method = head_method(node.node_type.family());
    let block_count = sample
        .block_height
        .value()
        .copied()
        .filter(|_| sample.head_ok);
    let status = if !sample.head_ok {
        RpcHealthStatus::Unreachable
    } else if block_count.is_some() {
        RpcHealthStatus::Healthy
    } else {
        RpcHealthStatus::Degraded
    };
    // This compatibility report also feeds operator events. Never echo an
    // RPC error, connection string or arbitrary user-agent into its text.
    let detail = match &sample.block_height {
        Observation::Known(count, _) => format!("block count {count}"),
        Observation::Unknown(NotSampled::MethodUnsupported { .. }) => "method unsupported".into(),
        Observation::Unknown(NotSampled::CallFailed { detail, .. })
            if !sample.head_ok && detail.contains("connection refused") =>
        {
            "connection refused".into()
        }
        _ if !sample.head_ok => "RPC request failed".into(),
        _ => "block count unavailable".into(),
    };
    RpcHealthReport {
        endpoint: sample.endpoint.clone(),
        status,
        version: None,
        block_count,
        methods: vec![RpcMethodHealth {
            method,
            ok: status == RpcHealthStatus::Healthy,
            detail,
        }],
    }
}

fn current_unix_time() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|elapsed| elapsed.as_secs())
}

#[cfg(test)]
#[path = "../../tests/unit/supervision/observation/tests.rs"]
mod tests;
