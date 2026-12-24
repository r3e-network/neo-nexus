//! Turning rounds into a verdict, once, for everyone.
//!
//! Health is computed here and read everywhere else. The alternative — each
//! page deriving it from samples when it renders — produces surfaces that
//! eventually disagree, and an operator comparing a list row against a detail
//! page has no way to tell which of them is wrong.
//!
//! Every node is evaluated, not only the ones sampled this pass. Nothing polls
//! a node the workspace believes is down, so a crashed node would otherwise
//! keep whatever verdict it held when it died — or, on a fresh workspace, never
//! get one at all.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Context;

use crate::{
    events::{EventKind, EventSeverity},
    observe::{
        classify, derive_with_rollback_window, reference_heads, stale_sample_seconds, HealthInputs,
        HealthPolicy, HealthState, HealthTransition, NodeHealth, NodeSample, ReferenceHead,
        Scheduler, Verdict, SAMPLES_KEPT_PER_NODE, TRANSITIONS_KEPT_PER_NODE,
    },
    types::NodeConfig,
};

use super::super::state::EngineState;

/// How long a node may take to answer after launch before silence counts
/// against it.
///
/// A client opening a large LevelDB store takes minutes, and condemning it
/// during that window would make every restart of a mainnet node look like a
/// failure. Not yet per client: the clients differ, and the right number comes
/// from the runtime catalogue rather than from here.
const STARTUP_GRACE_SECONDS: u64 = 180;

/// How many rounds the derivations look back over.
///
/// Wide enough to cover the longest stall threshold — fifteen minutes, at the
/// default fifteen-second head period, is sixty rounds — so a node stuck for
/// longer than the window still accumulates a duration rather than resetting.
const DERIVE_WINDOW: usize = 64;

struct PendingVerdict {
    state: HealthState,
    seen: u32,
    at: u64,
    instance: crate::observe::Instance,
    magic: Option<u64>,
}

/// What the loop remembers between evaluations.
///
/// Only the debounce. The committed state lives in the database, so a restart
/// resumes from the fleet's real history rather than from an empty map that
/// would re-announce every node's state as new.
#[derive(Default)]
pub(super) struct HealthTracker {
    /// A state seen but not yet held long enough to replace the stored one.
    pending: BTreeMap<String, PendingVerdict>,
    /// Nodes whose last verdict write failed. One failure is reported once,
    /// not on every monitoring interval, until the storage answers again.
    unrecorded: BTreeSet<String>,
    /// Nodes whose sample history could not be read in the per-node fallback.
    /// They are skipped and reported once, never judged from an empty history.
    unreadable_history: BTreeSet<String>,
}

impl HealthTracker {
    /// Drop anything remembered about nodes that no longer exist.
    pub(super) fn forget(&mut self, id: &str) {
        self.pending.remove(id);
        self.unrecorded.remove(id);
        self.unreadable_history.remove(id);
    }

    /// Skip a node whose sample history could not be read, naming the failure
    /// once and saying that its stored verdict was left as it was.
    fn note_history_unreadable(
        &mut self,
        state: &EngineState,
        node: &NodeConfig,
        error: &anyhow::Error,
    ) {
        log::warn!(
            "neo-nexus: could not read the sample history for {}: {error:#}",
            node.id
        );
        if !self.unreadable_history.insert(node.id.clone()) {
            return;
        }
        let message = crate::redaction::redact_multiline(&format!(
            "The sample history for {} could not be read ({error:#}), so this round left its stored verdict unchanged; the console keeps showing the previous verdict, which is no longer current",
            node.name
        ));
        state.journal_checked(
            node,
            EventKind::NodeHistoryUnreadable,
            EventSeverity::Warning,
            message,
        );
    }

    fn note_history_readable(&mut self, node: &NodeConfig) {
        if self.unreadable_history.remove(&node.id) {
            log::info!(
                "neo-nexus: the sample history for {} can be read again",
                node.id
            );
        }
    }

    fn history_unreadable(&self, node_id: &str) -> bool {
        self.unreadable_history.contains(node_id)
    }

    /// Say once, in the log and the journal, that a verdict could not be
    /// written down. Every surface reads the stored verdict back as current,
    /// so an unwritten one is a stale answer, not a quiet success.
    fn note_unrecorded(&mut self, state: &EngineState, node: &NodeConfig, message: String) {
        if !self.unrecorded.insert(node.id.clone()) {
            return;
        }
        let message = crate::redaction::redact_multiline(&message);
        log::warn!("neo-nexus: {message}");
        state.journal_checked(
            node,
            EventKind::NodeHealthUnrecorded,
            EventSeverity::Warning,
            message,
        );
    }

    /// The storage answered again; the next failure is news again.
    fn note_recorded(&mut self, node: &NodeConfig) {
        if self.unrecorded.remove(&node.id) {
            log::info!(
                "neo-nexus: the fleet verdict for {} can be stored again",
                node.id
            );
        }
    }
}

/// Evaluate every node and write down what changed.
///
/// Answers with the sample histories this round judged by, so the caller
/// can hand them to the checks that read them. `Err` means the round could
/// not read what it judges from, and therefore judged nothing at all.
pub(super) fn evaluate_fleet(
    state: &EngineState,
    scheduler: &Scheduler,
    nodes: &[NodeConfig],
    tracker: &mut HealthTracker,
    now_unix: u64,
    monitor_interval_secs: u64,
) -> anyhow::Result<BTreeMap<String, Vec<NodeSample>>> {
    // Every surface reads these verdicts back as current, so a round that
    // could not read them judged nothing — and must not be mistaken for a
    // round that found nothing to change. An empty map here would claim the
    // fleet has no history, which is a different and false statement.
    let stored = state.repository.list_node_health()?;
    let stored: BTreeMap<String, NodeHealth> = stored
        .into_iter()
        .map(|health| (health.node_id.clone(), health))
        .collect();

    let mut histories = match state
        .repository
        .fleet_sample_histories(nodes, DERIVE_WINDOW)
    {
        Ok(histories) => {
            for node in nodes {
                tracker.note_history_readable(node);
            }
            histories
        }
        Err(error) => {
            // Keep judging unaffected nodes if a single history is unreadable,
            // but never judge the node whose read failed from an empty history.
            log::warn!(
                "Cannot read fleet history in one snapshot: {error}. Reading individual nodes."
            );
            let mut histories = BTreeMap::new();
            for node in nodes {
                match state
                    .repository
                    .recent_node_samples(&node.id, DERIVE_WINDOW)
                {
                    Ok(history) => {
                        tracker.note_history_readable(node);
                        histories.insert(node.id.clone(), history);
                    }
                    Err(error) => tracker.note_history_unreadable(state, node, &error),
                }
            }
            histories
        }
    };
    // A lab whose membership could not be read is not a fleet with no labs.
    // `None` tells the classifier the expected peer count is unknown, and a
    // solitary lab node (expected 0) is then judged as one that should have
    // peers, raising a false "nobody to talk to" verdict for a node working as
    // configured. The round judges nothing instead, like every other read its
    // verdicts depend on.
    let labs = state
        .repository
        .lab_expected_peers()
        .context("failed to read the private lab membership expected peers")?;

    // The same threshold the guard chain applies to each node below, so a
    // reading too old to judge a node is also too old to measure its peers by.
    let lifetime = stale_sample_seconds(monitor_interval_secs);
    let boundaries = state
        .repository
        .retain_current_process_samples(&mut histories, now_unix.saturating_sub(lifetime))
        .context("failed to read process changes for the fleet")?;
    tracker.pending.retain(|id, pending| {
        now_unix
            .checked_sub(pending.at)
            .is_some_and(|age| age <= lifetime)
            && boundaries.get(id).is_none_or(|&at| pending.at > at)
    });
    for node in nodes {
        if let Some(history) = histories.get_mut(&node.id) {
            if history.first().is_some_and(|sample| {
                if node.rpc_port == 0 {
                    !sample.endpoint.is_empty()
                } else {
                    sample.endpoint != crate::rpc_health::node_rpc_endpoint(node)
                }
            }) {
                history.clear();
            }
        }
    }
    let references = reference_heads(nodes, &histories, now_unix, lifetime);

    let mut changed = false;
    let mut refreshes = Vec::new();
    for node in nodes {
        if tracker.history_unreadable(&node.id) {
            continue;
        }
        let history = histories.get(&node.id).map(Vec::as_slice).unwrap_or(&[]);
        let reference = references.get(&node.id).unwrap_or(&ReferenceHead::SelfOnly);
        let measured = crate::observe::measurement_history(node.node_type, history);
        let derived = derive_with_rollback_window(&measured, reference, now_unix, Some(lifetime));
        let policy = HealthPolicy::for_block_interval(derived.block_interval_seconds)
            .with_monitor_interval(monitor_interval_secs);
        let uptime = state
            .supervisor()
            .started_at_unix(&node.id)
            .map(|started| now_unix.saturating_sub(started));
        let verdict = classify(&HealthInputs {
            now_unix,
            // "A process exists" rather than "a process is serving": a node
            // still starting has one, and the startup grace above it is what
            // decides whether its silence means anything yet.
            process_running: node.status.is_active(),
            // Anything the operator has not stopped, they asked for. A node in
            // `Error` crashed; they did not ask for that.
            wants_running: !matches!(node.status, crate::types::NodeStatus::Stopped),
            uptime_seconds: uptime,
            starting_grace_seconds: STARTUP_GRACE_SECONDS,
            latest: measured.first(),
            derived: &derived,
            consecutive_failures: scheduler.consecutive_failures(&node.id),
            // A solitary lab creates blocks itself and has no peer to dial.
            expected_peers: labs.get(&node.id).copied(),
            policy,
        });
        let previous = stored.get(&node.id);
        if let Some(previous) = previous.filter(|stored| stored.state == verdict.state()) {
            tracker.pending.remove(&node.id);
            refreshes.push((
                node,
                NodeHealth::from_verdict(&node.id, &verdict, previous.since_unix, now_unix),
            ));
        } else {
            changed |= commit_change(
                state,
                tracker,
                previous,
                node,
                &verdict,
                derived.observed_magic,
                now_unix,
            );
        }
    }
    refresh_unchanged(state, tracker, &refreshes);

    if changed {
        if let Err(error) = state
            .repository
            .prune_health_transitions_keep_recent_per_node(TRANSITIONS_KEPT_PER_NODE)
        {
            log::warn!("neo-nexus: could not prune the recorded health transitions: {error}");
        }
    }
    Ok(histories)
}

/// Only unchanged states can share one transaction. Their original start
/// time remains valid. Each actual change still owns its timeline and alert.
fn refresh_unchanged(
    state: &EngineState,
    tracker: &mut HealthTracker,
    refreshes: &[(&NodeConfig, NodeHealth)],
) {
    if refreshes.is_empty() {
        return;
    }
    let failures = match state
        .repository
        .refresh_node_healths(refreshes.iter().map(|(_, h)| h))
    {
        Ok(failures) => failures,
        Err(_) => {
            // A workspace-wide lock or I/O error is not N independent row
            // errors. Bound the journal attempt too, then retry next round.
            let count = refreshes
                .iter()
                .filter(|(node, _)| tracker.unrecorded.insert(node.id.clone()))
                .count();
            if count != 0 {
                let message = format!("The workspace could not refresh {count} stored health verdicts. Their previous judgement times remain in effect. Check database access.");
                log::warn!("neo-nexus: {message}");
                if state
                    .repository
                    .record_event_batch(&[crate::events::NewRuntimeEvent {
                        node_id: None,
                        node_name: None,
                        kind: EventKind::NodeHealthUnrecorded,
                        severity: EventSeverity::Warning,
                        message,
                    }])
                    .is_err()
                {
                    log::error!("neo-nexus: could not journal the health refresh outage");
                }
            }
            return;
        }
    };
    for (node, health) in refreshes {
        if let Some(error) = failures.get(&node.id) {
            tracker.note_unrecorded(
                state,
                node,
                format!(
                    "{} is {}, but the workspace could not refresh its stored verdict ({error:#}); every surface keeps showing the previous saved verdict and its older judgement time",
                    node.name, health.state
                ),
            );
        } else {
            tracker.note_recorded(node);
        }
    }
}

/// Store a changed verdict only after consecutive sightings on this source.
fn commit_change(
    state: &EngineState,
    tracker: &mut HealthTracker,
    stored: Option<&NodeHealth>,
    node: &NodeConfig,
    verdict: &Verdict,
    magic: Option<u64>,
    now_unix: u64,
) -> bool {
    if needs_confirmation(verdict.state()) {
        let instance = crate::observe::Instance::from(node);
        let seen = match tracker.pending.get(&node.id) {
            Some(pending)
                if pending.state == verdict.state()
                    && pending.instance == instance
                    && pending.magic == magic =>
            {
                pending.seen + 1
            }
            _ => 1,
        };
        if seen < CONFIRM_EVALUATIONS {
            tracker.pending.insert(
                node.id.clone(),
                PendingVerdict {
                    state: verdict.state(),
                    seen,
                    at: now_unix,
                    instance,
                    magic,
                },
            );
            return false;
        }
    }
    tracker.pending.remove(&node.id);

    let health = NodeHealth::from_verdict(&node.id, verdict, now_unix, now_unix);
    if let Err(error) = state.repository.save_node_health(&health) {
        tracker.note_unrecorded(
            state,
            node,
            format!(
                "{} is now {}, but the workspace could not store that verdict ({error:#}); every surface keeps showing the previous verdict until a later round can write it",
                node.name,
                verdict.state()
            ),
        );
        return false;
    }
    tracker.note_recorded(node);
    let transition = HealthTransition {
        node_id: node.id.clone(),
        at_unix: now_unix,
        from: stored.map(|stored| stored.state),
        to: verdict.state(),
        reason: verdict.reason().to_string(),
    };
    let message = match state.repository.record_health_transition(&transition) {
        Ok(()) => transition.summary(),
        Err(error) => {
            log::warn!(
                "neo-nexus: could not record the health transition of {}: {error}",
                node.id
            );
            format!(
                "{}; the verdict was stored, but this change could not be added to the node timeline ({error:#}), so the recorded history is missing it",
                transition.summary()
            )
        }
    };
    state.journal_checked(
        node,
        EventKind::NodeHealthChanged,
        severity_for(verdict.state()),
        crate::redaction::redact_multiline(&message),
    );
    true
}

/// How many consecutive evaluations a new state must survive.
///
/// Evaluation runs on the monitoring interval, so this is measured in intervals
/// rather than in seconds: one round where a node answered late must not put an
/// entry in its timeline and a webhook in someone's inbox.
const CONFIRM_EVALUATIONS: u32 = 2;

/// Whether entering this state has to be seen twice.
///
/// `Stopped` and `Starting` are read straight off the process rather than
/// inferred from evidence that could be noisy. Delaying them buys nothing and
/// leaves an operator who has just pressed Stop looking at `Unreachable`.
fn needs_confirmation(state: HealthState) -> bool {
    !matches!(state, HealthState::Stopped | HealthState::Starting)
}

fn severity_for(state: HealthState) -> crate::events::EventSeverity {
    use crate::events::EventSeverity;
    match state {
        HealthState::Unreachable | HealthState::Stalled => EventSeverity::Critical,
        HealthState::Isolated | HealthState::Degraded => EventSeverity::Warning,
        HealthState::Stopped
        | HealthState::Starting
        | HealthState::Unknown
        | HealthState::Syncing
        | HealthState::Healthy => EventSeverity::Info,
    }
}

/// How many rounds of history one evaluation reads per node.
///
/// Exposed so the retention that writes them and the window that reads them
/// cannot drift: asking for more history than is kept would silently narrow
/// every derivation.
const _: () = assert!(DERIVE_WINDOW <= SAMPLES_KEPT_PER_NODE);

#[cfg(test)]
#[path = "../../../tests/unit/supervision/observation/evaluate_tests.rs"]
mod tests;
