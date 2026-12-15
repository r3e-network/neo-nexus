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
    collections::BTreeMap,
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
        forget_missing, head_method, run_pass, NodeSample, ObservationPolicy, Scheduler,
        SAMPLES_KEPT_PER_NODE,
    },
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
    let policy_read = state
        .repository
        .load_rpc_health_monitor_policy()
        .and_then(|monitor| {
            state
                .repository
                .load_observation_budget()
                .map_err(|error| {
                    anyhow::anyhow!("failed to read the observation batch and timeout: {error}")
                })
                .map(|budget| (monitor, budget))
        });
    let (monitor, budget) = match policy_read {
        Ok((monitor, budget)) => {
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
            (monitor.normalized(), budget)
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
    let policy = ObservationPolicy {
        enabled: monitor.enabled,
        max_nodes_per_tick: budget.max_nodes_per_tick,
        probe_timeout: budget.probe_timeout_duration(),
        min_period: monitor.interval_duration(),
    };

    // A failed read is not an empty fleet: `forget_missing` would drop
    // everything the loop remembers about every node, and the next pass would
    // rebuild it from scratch.
    let nodes = match state.nodes() {
        Ok(nodes) => nodes,
        Err(error) => {
            log::warn!(
                "neo-nexus: could not read the node list, skipping this observation pass: {error}"
            );
            return;
        }
    };
    // Done before the pass and regardless of whether sampling is enabled, so a
    // workspace that churns nodes does not grow the loop's maps for the life of
    // the process just because monitoring is switched off.
    forget_missing(&mut observation.scheduler, &nodes, &mut observation.known);
    observation.health.retain(&nodes);
    observation
        .announced_rpc_health
        .retain(|id, _| nodes.iter().any(|node| &node.id == id));

    let running: Vec<NodeConfig> = nodes
        .iter()
        .filter(|node| node.status.is_running())
        .cloned()
        .collect();
    let Some(now_unix) = current_unix_time() else {
        return;
    };

    let round = run_pass(&mut observation.scheduler, &running, &policy, now_unix);
    for sample in &round.samples {
        let Some(node) = running.iter().find(|node| node.id == sample.node_id) else {
            continue;
        };
        record(state, node, sample, observation);
    }
    if !round.samples.is_empty() {
        if let Err(error) = state
            .repository
            .prune_node_samples_keep_recent_per_node(SAMPLES_KEPT_PER_NODE)
        {
            log::warn!("neo-nexus: failed to prune node samples: {error}");
        }
    }

    // Judged on the monitoring interval rather than on every wake, which is
    // what makes "a state must be seen twice" mean two intervals instead of two
    // seconds. Every node is judged, not only the ones sampled: nothing polls a
    // node the workspace believes is down, so a crashed node would otherwise
    // keep the verdict it held when it died.
    if !policy.enabled {
        return;
    }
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
    observation.consistency.poll(state, &nodes);
}

fn record(
    state: &EngineState,
    node: &NodeConfig,
    sample: &NodeSample,
    observation: &mut ObservationState,
) {
    if let Err(error) = state.repository.record_node_sample(sample) {
        log::warn!(
            "neo-nexus: failed to record sample for {}: {error}",
            node.id
        );
        return;
    }
    // A node with no RPC port has nothing to say in the legacy table, and the
    // probe this replaces skipped those nodes entirely. Writing an
    // endpoint-less `unreachable` row for one would turn "we cannot ask" into
    // "it did not answer" on every surface that still reads it.
    if node.rpc_port == 0 {
        return;
    }

    let report = legacy_report(node, sample);
    let previous = state
        .repository
        .latest_rpc_health(&node.id)
        .map(|record| record.map(|record| record.status));
    if let Err(error) = state.repository.record_rpc_health(node, &report) {
        log::warn!(
            "neo-nexus: failed to record rpc health for {}: {error}",
            node.id
        );
        return;
    }
    if let Err(error) = state
        .repository
        .prune_rpc_health_keep_recent_per_node(super::probes::RPC_HEALTH_RETAIN_PER_NODE)
    {
        log::warn!(
            "neo-nexus: failed to prune rpc health for {}: {error}",
            node.id
        );
    }
    let previous = match previous {
        Ok(previous) => previous,
        Err(error) => {
            log::warn!(
                "neo-nexus: could not read the previous RPC health for {}; skipping the automatic transition check: {error}",
                node.id
            );
            return;
        }
    };
    let announced = *observation
        .announced_rpc_health
        .entry(node.id.clone())
        .or_insert(previous);
    if automatic_rpc_health_event_is_due(
        announced,
        report.status,
        observation.scheduler.consecutive_failures(&node.id),
    ) {
        state.journal(
            node,
            EventKind::RpcHealthChecked,
            rpc_health_event_severity(report.status),
            format!("Automatic RPC health: {}", rpc_health_notice(&report)),
        );
        observation
            .announced_rpc_health
            .insert(node.id.clone(), Some(report.status));
    }
}

/// The same round, in the shape the console still reads.
///
/// Deliberately only two statuses. The old probe called a node `Degraded` when
/// one of its two calls failed, which meant a Neo X node — with no `getversion`
/// at all — permanently read as degraded while serving every request put to it.
/// Here the node either answered its liveness call or it did not; the classes
/// that were not due this round are absent, not evidence of ill health.
fn legacy_report(node: &NodeConfig, sample: &NodeSample) -> RpcHealthReport {
    let method = head_method(node.node_type.family());
    RpcHealthReport {
        endpoint: sample.endpoint.clone(),
        status: if sample.head_ok {
            RpcHealthStatus::Healthy
        } else {
            RpcHealthStatus::Unreachable
        },
        version: sample.client_version.value().cloned(),
        block_count: sample.block_height.value().copied(),
        methods: vec![RpcMethodHealth {
            method,
            ok: sample.head_ok,
            // On failure this is the sampler's own reason — "connection
            // refused", "HTTP 502" — carried through rather than re-derived, so
            // the row says what actually happened.
            detail: sample
                .block_height
                .render(|height| format!("block height {height}")),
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
