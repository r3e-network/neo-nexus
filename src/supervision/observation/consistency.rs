//! Run one bounded comparison at a time, off the liveness and restart paths.
use crate::{
    core::chain_comparison::{audit, audit_witnesses, Audit, Verdict, Window},
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    observe::{HealthState, Scheduler},
    roles::NodeRole,
    supervision::state::EngineState,
    types::NodeConfig,
};
use std::{
    collections::{BTreeMap, HashMap},
    thread::JoinHandle,
    time::{Duration, Instant},
};

type PairResult = (NodeConfig, NodeConfig, anyhow::Result<Audit>);
mod cache;
mod identity;
mod witness;

#[cfg(test)]
#[path = "../../../tests/unit/supervision/observation/consistency_tests.rs"]
mod tests;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Condition {
    verdict: Verdict,
    unresolved: bool,
    gap: bool,
    missing: bool,
    regressed: bool,
    transaction: Option<(u64, usize)>,
}

#[derive(Default)]
pub(super) struct Tracker {
    advisor: advisor::Advisor,
    cache: cache::Checks,
    identity: identity::Checks,
    witness: witness::Checks,
    guards: guards::Guards,
    pending: Option<JoinHandle<PairResult>>,
    cursor: usize,
    remaining: usize,
    unfinished: Vec<(String, String)>,
    outcomes: HashMap<(String, String), Option<Condition>>,
    consensus: HashMap<String, String>,
    groups: HashMap<u32, (crate::core::consensus::quorum::Condition, usize)>,
    /// Whether the last pass could not read the private lab membership.
    ///
    /// Both the scheduling read and the per-wake read that starts a
    /// comparison hang off this one table, so the entry saying chain
    /// comparison has stopped is written once per outage rather than once
    /// a second.
    lab_read_failing: bool,
    /// Whether the last pass could not read the recorded node duties.
    ///
    /// The validator view and the consensus witness schedule both hang off
    /// this one read, so the entry saying they stopped is written once per
    /// outage rather than once an interval.
    roles_read_failing: bool,
}

impl Tracker {
    pub(super) fn assess_cache(
        &mut self,
        state: &EngineState,
        node: &NodeConfig,
        evidence: serde_json::Value,
    ) {
        self.advisor
            .enqueue(state, node, "N3 block cache admission", evidence);
    }

    pub(super) fn assess_neofs(&mut self, state: &EngineState, incident: crate::neofs::Incident) {
        self.advisor.enqueue_neofs(state, incident);
    }

    pub(super) fn tick(
        &mut self,
        state: &EngineState,
        nodes: &[NodeConfig],
        now: u64,
        histories: Option<&BTreeMap<String, Vec<crate::observe::NodeSample>>>,
    ) {
        self.guards.tick(state, nodes);
        self.cache.schedule(state, nodes);
        self.identity.schedule(state, nodes);
        self.consensus_health(state, nodes, now);
        if let Err(err) = self.group_health(state, nodes, now, histories) {
            log::warn!("Cannot evaluate lab quorum: {err}");
        }
        match state.repository.lab_groups() {
            Ok(labs) => {
                self.lab_groups_readable(state);
                match state.repository.unfinished_chain_pairs() {
                    Ok(pairs) => self.unfinished = pairs,
                    Err(error) => {
                        log::warn!("Cannot load outstanding chain checks: {error}")
                    }
                }
                let pairs = cohorts(nodes, &labs, &self.unfinished);
                let keys = pairs
                    .iter()
                    .map(|(a, b)| (&a.id, &b.id))
                    .collect::<std::collections::HashSet<_>>();
                self.outcomes.retain(|(a, b), _| keys.contains(&(a, b)));
                self.remaining = pairs.len();
            }
            Err(error) => self.lab_groups_unreadable(state, &error),
        }
    }

    fn next_comparison(
        &mut self,
        nodes: &[NodeConfig],
        labs: &HashMap<String, u32>,
        scheduler: &Scheduler,
    ) -> Option<(NodeConfig, NodeConfig, Vec<NodeConfig>)> {
        // Keep the original cohort, including its outstanding work and alerts.
        // Skip blocked pairs in place rather than promoting another anchor.
        let pairs = cohorts(nodes, labs, &self.unfinished);
        if pairs.is_empty() {
            self.remaining = 0;
            return None;
        }
        let now = Instant::now();
        let available = |node: &NodeConfig| scheduler.can_compare(node, now);
        while self.remaining > 0 {
            let (a, b) = pairs[self.cursor % pairs.len()];
            self.cursor = self.cursor.wrapping_add(1);
            self.remaining -= 1;
            if available(a) && available(b) {
                let peers = audit_witnesses(labs, labs.get(&a.id).copied(), nodes, a, b, available)
                    .cloned()
                    .collect();
                return Some((a.clone(), b.clone(), peers));
            }
        }
        None
    }

    // Drain an entire pass between monitoring intervals, one bounded worker at
    // a time. Publish a finished incident on the next wake, even if no new
    // monitoring round is due.
    pub(super) fn poll(
        &mut self,
        state: &EngineState,
        nodes: &[NodeConfig],
        scheduler: &Scheduler,
    ) {
        self.cache.poll(state, nodes, &mut self.advisor, scheduler);
        self.identity.poll(state, nodes, &mut self.advisor);
        self.witness.poll(state, nodes, &mut self.advisor);
        if self.pending.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        if let Some(task) = self.pending.take() {
            if let Ok((a, b, result)) = task.join() {
                if nodes.contains(&a) && nodes.contains(&b) {
                    self.record(state, &a, &b, result);
                }
            }
        }
        if self.remaining == 0 {
            return;
        }
        let labs = match state.repository.lab_groups() {
            Ok(labs) => {
                self.lab_groups_readable(state);
                labs
            }
            Err(error) => {
                self.lab_groups_unreadable(state, &error);
                return;
            }
        };
        let Some((left, right, peers)) = self.next_comparison(nodes, &labs, scheduler) else {
            return;
        };
        let repository = state.repository.clone();
        self.pending = std::thread::Builder::new()
            .name("neonexus-comparison".into())
            .spawn(move || {
                let report = audit(
                    &labs,
                    &peers,
                    &left,
                    &right,
                    Window::Monitor(&repository),
                    Duration::from_secs(5),
                );
                (left, right, report)
            })
            .map_err(|err| log::warn!("cannot start comparison: {err}"))
            .ok();
    }

    /// Say once that the lab table could not be read, and say it again only
    /// after a read has succeeded in between.
    ///
    /// Without the entry, a workspace whose lab membership this build cannot
    /// decode keeps answering audit-progress and chain-dispute questions
    /// from records nothing is refreshing any more, and the compare page
    /// still promises that monitoring retries missing evidence.
    fn lab_groups_unreadable(&mut self, state: &EngineState, error: &anyhow::Error) {
        if self.lab_read_failing {
            return;
        }
        self.lab_read_failing = true;
        log::warn!(
            "neo-nexus: could not read the private lab membership, starting no chain comparison: {error}"
        );
        let message = crate::redaction::redact_multiline(&format!(
            "The private lab membership could not be read, so this round started no chain comparison: no pair was scheduled and no unfinished pair was retried. The saved audits are no longer being refreshed, so the audit progress and chain dispute answers keep showing the last records. {error}"
        ));
        if let Err(write_error) = state.repository.record_event(NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::LabGroupsUnreadable,
            severity: EventSeverity::Warning,
            message,
        }) {
            log::error!(
                "neo-nexus: could not journal that the private lab membership is unreadable: {write_error}"
            );
        }
    }

    /// Say once that the duty table could not be read, and say it again only
    /// after a read has succeeded in between.
    ///
    /// Without the entry, a workspace whose duties this build cannot decode
    /// keeps showing the last validator verdicts and schedules no witness
    /// check, and nothing distinguishes that from a fleet whose validators
    /// have nothing to report.
    fn roles_unreadable(&mut self, state: &EngineState, error: &anyhow::Error) {
        if self.roles_read_failing {
            return;
        }
        self.roles_read_failing = true;
        log::warn!(
            "neo-nexus: could not read the recorded node duties, judging no validator: {error}"
        );
        let message = crate::redaction::redact_multiline(&format!(
            "The recorded node duties could not be read, so this round judged no validator and scheduled no consensus witness check: no consensus health entry was written and no node was offered to the advisor. The journal keeps showing the last validator verdicts, which are no longer current. {error}"
        ));
        if let Err(write_error) = state.repository.record_event(NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::NodeRolesUnreadable,
            severity: EventSeverity::Warning,
            message,
        }) {
            log::error!(
                "neo-nexus: could not journal that the recorded node duties are unreadable: {write_error}"
            );
        }
    }

    /// Say once, in the journal, that the duty table can be read again.
    ///
    /// The entry that says the duties could not be read has no end without
    /// this one: an outage that finished reads exactly like one still
    /// running, and the validator verdicts it names are the ones the
    /// operator is still shown.
    fn roles_readable(&mut self, state: &EngineState) {
        if self.roles_read_failing {
            self.roles_read_failing = false;
            log::info!(
                "neo-nexus: the recorded node duties could be read again; validator verdicts resume"
            );
            if let Err(write_error) = state.repository.record_read_recovered(
                EventKind::NodeRolesUnreadable,
                "The recorded node duties could be read again, so validator verdicts and \
                 consensus witness checks resume.",
            ) {
                log::error!(
                    "neo-nexus: could not journal that the recorded node duties are readable again: {write_error}"
                );
            }
        }
    }

    /// Say once, in the journal, that the lab table can be read again.
    ///
    /// The entry that says the membership could not be read has no end
    /// without this one: the audit progress and chain dispute answers it
    /// named as stale are the ones still being shown.
    fn lab_groups_readable(&mut self, state: &EngineState) {
        if self.lab_read_failing {
            self.lab_read_failing = false;
            log::info!(
                "neo-nexus: the private lab membership could be read again; chain comparison resumes"
            );
            if let Err(write_error) = state.repository.record_read_recovered(
                EventKind::LabGroupsUnreadable,
                "The private lab membership could be read again, so chain comparison resumes: \
                 pairs are scheduled again and unfinished pairs are retried.",
            ) {
                log::error!(
                    "neo-nexus: could not journal that the private lab membership is readable again: {write_error}"
                );
            }
        }
    }

    fn record(
        &mut self,
        state: &EngineState,
        a: &NodeConfig,
        b: &NodeConfig,
        result: anyhow::Result<Audit>,
    ) {
        let result = result.and_then(|r| {
            state.repository.record_chain_audit(&r)?;
            Ok(r)
        });
        let current = result.as_ref().ok().map(|r| Condition {
            verdict: r.focus.verdict,
            unresolved: r.unresolved_at.is_some() || r.focus.divergence.is_some(),
            gap: r.skipped != 0,
            missing: !r.incomplete.is_empty(),
            regressed: r.tip_regressed,
            transaction: r
                .coverage
                .first_difference()
                .and_then(|p| Some((p.height, p.difference_at?))),
        });
        let prior = self.outcomes.insert((a.id.clone(), b.id.clone()), current);
        if prior == Some(current) {
            return;
        }
        let severity = result
            .as_ref()
            .map_or(EventSeverity::Warning, Audit::severity);
        if let Ok(range) = &result {
            if !range.verified() {
                self.advisor
                    .enqueue(state, a, "chain comparison", range.incident());
            }
        }
        let detail = match result {
            Ok(r) => format!(
                "{}. {} Hashes {} / {}. Roots {} / {}.",
                r.summary(),
                r.focus.summary(),
                r.focus.left.block_hash,
                r.focus.right.block_hash,
                r.focus.left.state_root.as_deref().unwrap_or("unavailable"),
                r.focus.right.state_root.as_deref().unwrap_or("unavailable")
            ),
            Err(err) => format!("Unable to compare chain evidence. {err}"),
        };
        for (node, other) in [(a, b), (b, a)] {
            state.journal(
                node,
                EventKind::ChainComparisonChanged,
                severity,
                format!(
                    "Comparison with {}. Left {} / right {}. {detail}",
                    other.name, a.name, b.name
                ),
            );
        }
    }

    fn group_health(
        &mut self,
        state: &EngineState,
        nodes: &[NodeConfig],
        now: u64,
        histories: Option<&BTreeMap<String, Vec<crate::observe::NodeSample>>>,
    ) -> anyhow::Result<()> {
        use crate::core::consensus::quorum::{with_samples, Condition as Group};
        // No verdict rather than a verdict from nothing: the caller could not
        // read the stored health, so there is no view to build. "Not evaluated"
        // and "not enough evidence" are different answers, and the caller has
        // already put the first one in the journal.
        let Some(histories) = histories else {
            return Ok(());
        };
        let reports = with_samples(&state.repository, nodes, now, Some(histories))?;
        self.groups.retain(|magic, _| reports.contains_key(magic));
        for (magic, report) in reports {
            if report.condition == Group::Inactive {
                self.groups.remove(&magic);
                continue;
            }
            let current = (report.condition, report.running);
            let previous = self.groups.insert(magic, current);
            if previous == Some(current)
                || (previous.is_none() && report.condition == Group::Aligned)
            {
                continue;
            }
            let Some(anchor) = report
                .members
                .first()
                .and_then(|m| nodes.iter().find(|n| n.id == m.node_id))
            else {
                continue;
            };
            if report.severity() != EventSeverity::Info {
                self.advisor
                    .enqueue(state, anchor, "consensus", report.counts());
            }
            state.journal(
                anchor,
                EventKind::ConsensusHealthChanged,
                report.severity(),
                report.summary(),
            );
        }
        Ok(())
    }

    fn consensus_health(&mut self, state: &EngineState, nodes: &[NodeConfig], now: u64) {
        let roles = match state.repository.list_node_roles() {
            Ok(roles) => {
                self.roles_readable(state);
                roles
            }
            Err(error) => {
                self.roles_unreadable(state, &error);
                return;
            }
        };
        // The stored verdicts are read again here for the validator view.
        // When they cannot be read, the evaluation that ran moments ago in
        // the same pass has already journalled that the fleet was not
        // judged, so this read stays quiet rather than writing a second
        // entry for one failure.
        let Ok(rows) = state.repository.list_node_health() else {
            return;
        };
        let delegated = state
            .repository
            .inspection_targets()
            .unwrap_or_else(|error| {
                log::warn!("Cannot read N3 inspection sources: {error}");
                Default::default()
            });
        self.witness.schedule(nodes, &roles, &delegated);
        let health: HashMap<_, _> = rows.iter().map(|r| (r.node_id.as_str(), r)).collect();
        for node in nodes {
            let Some(row) = health.get(node.id.as_str()) else {
                continue;
            };
            if row.since_unix == now
                && row.evaluated_at_unix == now
                && roles.get(&node.id) != Some(&NodeRole::Consensus)
                && matches!(
                    row.state,
                    HealthState::Stalled
                        | HealthState::Degraded
                        | HealthState::Unreachable
                        | HealthState::Isolated
                )
            {
                self.advisor.enqueue(
                    state,
                    node,
                    "node health",
                    serde_json::json!({
                        "client":node.node_type.to_string(),"health":row.state.label(),
                        "role":roles.get(&node.id).map(|r|r.slug()),"rpc_enabled":node.rpc_port!=0
                    }),
                );
            }
        }
        self.consensus
            .retain(|id, _| roles.get(id) == Some(&NodeRole::Consensus));
        for node in nodes
            .iter()
            .filter(|n| roles.get(&n.id) == Some(&NodeRole::Consensus))
        {
            if node.status.is_stopped() {
                self.consensus.remove(&node.id);
                continue;
            }
            let Some(row) = health.get(node.id.as_str()) else {
                continue;
            };
            if row.evaluated_at_unix != now {
                continue;
            }
            let round = if node.node_type == crate::types::NodeType::NeoGo
                && node.status.is_running()
            {
                let path = crate::supervisor::log_path_for(state.workspace_child_dir("logs"), node);
                crate::logs::LogReader::snapshot(path, 65536)
                    .ok()
                    .and_then(|s| crate::logs::consensus::latest(&s))
            } else {
                None
            };
            let struggling = round.as_ref().is_some_and(|r| r.struggling());
            let severity = match row.state {
                HealthState::Stalled | HealthState::Isolated | HealthState::Unreachable => {
                    EventSeverity::Critical
                }
                HealthState::Degraded | HealthState::Syncing | HealthState::Unknown => {
                    EventSeverity::Warning
                }
                HealthState::Healthy if struggling => EventSeverity::Warning,
                HealthState::Healthy => EventSeverity::Info,
                HealthState::Stopped | HealthState::Starting => continue,
            };
            let watching = round.as_ref().is_some_and(|r| r.watch_only());
            let condition = format!("{}:{struggling}:{watching}", row.state.label());
            let previous = self.consensus.insert(node.id.clone(), condition.clone());
            if previous.as_ref() == Some(&condition)
                || (previous.is_none() && row.state == HealthState::Healthy && !struggling)
            {
                continue;
            }
            if struggling
                || matches!(
                    row.state,
                    HealthState::Stalled
                        | HealthState::Degraded
                        | HealthState::Unreachable
                        | HealthState::Isolated
                )
            {
                self.advisor.enqueue(state,node,"consensus",serde_json::json!({
                    "health":row.state.label(),"round":round,"client":node.node_type.to_string(),"role":"validator"
                }));
            }
            let evidence = round.map_or_else(String::new, |r| r.summary());
            state.journal(node, EventKind::ConsensusHealthChanged, severity,
                format!("Validator node {}. {} {evidence} Check validator membership, signer availability and peer connectivity.",row.state.label(),row.reason));
        }
    }
}

pub(super) mod advisor;
mod guards;

impl Drop for Tracker {
    fn drop(&mut self) {
        if let Some(task) = self.pending.take() {
            let _ = task.join();
        }
    }
}

// Keep direct comparisons to an anchor and link the other replicas in a
// chain. If the anchor's RPC is down, the rest still have independent checks.
fn cohorts<'a>(
    nodes: &'a [NodeConfig],
    labs: &HashMap<String, u32>,
    unfinished: &[(String, String)],
) -> Vec<(&'a NodeConfig, &'a NodeConfig)> {
    let mut groups = BTreeMap::new();
    let mut pairs = Vec::new();
    for node in nodes
        .iter()
        .filter(|n| n.status.is_running() && n.rpc_port != 0)
    {
        let key = (
            node.node_type.family(),
            node.network.to_string(),
            labs.get(&node.id),
        );
        let (first, last) = groups.entry(key).or_insert((node, node));
        if first.id != node.id {
            pairs.push((*first, node));
            if first.id != last.id {
                pairs.push((*last, node));
            }
            *last = node;
        }
    }
    if !unfinished.is_empty() {
        let active = nodes
            .iter()
            .filter(|n| n.status.is_running() && n.rpc_port > 0)
            .map(|n| (&n.id, n))
            .collect::<HashMap<_, _>>();
        let mut seen = pairs
            .iter()
            .map(|(a, b)| (&a.id, &b.id))
            .collect::<std::collections::HashSet<_>>();
        for (first, second) in unfinished {
            let (Some(&a), Some(&b)) = (active.get(first), active.get(second)) else {
                continue;
            };
            if a.id != b.id
                && a.network == b.network
                && a.node_type.family() == b.node_type.family()
                && labs.get(first) == labs.get(second)
                && a.rpc_port != b.rpc_port
                && !seen.contains(&(&b.id, &a.id))
                && seen.insert((&a.id, &b.id))
            {
                pairs.push((a, b));
            }
        }
    }
    pairs
}
