//! Deciding what to ask, and what not to.
//!
//! The probe this replaces sampled **one node per tick**. A twenty-node fleet
//! therefore learned each node's state every twenty seconds at best, and a
//! hundred-node fleet every hundred seconds — by which time a stall detector
//! built on it would be reporting history.
//!
//! Two properties matter more than throughput, though:
//!
//! **A node under load must not be pushed harder by its own manager.** After
//! consecutive failures a node's interval backs off geometrically and every
//! class except liveness is dropped, so a node that has been down for an hour
//! costs a handful of requests rather than hundreds — while the operator still
//! sees a recent "last checked".
//!
//! **A tick is bounded.** Sampling is blocking I/O; without a ceiling on how
//! many nodes are contacted per pass, a fleet of unreachable nodes would hold
//! the supervision loop for timeout × fleet size, stalling restarts and alert
//! routing behind it.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use super::sample::SampleClass;
use crate::types::NodeConfig;

/// How the fleet is sampled.
///
/// The loop fills this from the stored policies on every pass: `enabled` and
/// `min_period` come from the RPC health monitor, `max_nodes_per_tick` and
/// `probe_timeout` from the observation budget on the Settings page. The
/// defaults are what an unset workspace runs with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservationPolicy {
    pub enabled: bool,
    /// How many nodes may be contacted in one pass.
    pub max_nodes_per_tick: usize,
    /// How long a single call may take.
    pub probe_timeout: Duration,
    /// The shortest period any class may be asked at.
    ///
    /// This is the operator's configured monitoring interval, and it can only
    /// ever slow sampling down. An operator who sets a sixty-second interval is
    /// asking for less traffic against their nodes, and a per-class default of
    /// fifteen seconds must not quietly overrule that; an operator who sets ten
    /// seconds is not thereby asking for `getversion` six times a minute.
    pub min_period: Duration,
}

impl Default for ObservationPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_nodes_per_tick: 4,
            probe_timeout: Duration::from_secs(3),
            min_period: Duration::from_secs(15),
        }
    }
}

/// The largest multiplier a failing node's interval may reach.
///
/// At the default fifteen-second head period this caps a down node at one
/// attempt every two minutes.
const MAX_BACKOFF: u32 = 8;

/// One node's worth of work for this pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueWork {
    pub node_id: String,
    pub classes: Vec<SampleClass>,
}

/// Remembers what has been asked and when, so the next pass can decide.
#[derive(Default)]
pub struct Scheduler {
    last_run: BTreeMap<String, BTreeMap<SampleClass, Instant>>,
    instances: BTreeMap<String, (Option<u32>, u16)>,
    /// Consecutive liveness failures, which drive the backoff.
    failures: BTreeMap<String, u32>,
}

impl Scheduler {
    /// What to sample this pass.
    ///
    /// Start with unsampled and least recently polled nodes so busy endpoints
    /// at the front of a large fleet cannot starve the rest.
    pub fn due(
        &self,
        nodes: &[NodeConfig],
        now: Instant,
        policy: &ObservationPolicy,
    ) -> Vec<DueWork> {
        if !policy.enabled {
            return Vec::new();
        }
        let mut candidates = Vec::new();
        for node in nodes {
            let backoff = self.backoff_for(&node.id);
            let last = self
                .last_run
                .get(&node.id)
                .and_then(|row| row.get(&SampleClass::Head))
                .copied();
            // A NodeSample always represents a liveness probe. Running just
            // Pool or Identity would persist head_ok=false and hide a good tip.
            if last.is_some()
                && (node.rpc_port == 0
                    || !self.is_due(&node.id, SampleClass::Head, now, backoff, policy))
            {
                continue;
            }
            candidates.push((last, node, backoff));
        }
        candidates.sort_by_key(|(last, _, _)| *last);
        let mut work = Vec::new();
        for (_, node, backoff) in candidates.into_iter().take(policy.max_nodes_per_tick) {
            let classes: Vec<SampleClass> = SampleClass::ALL
                .into_iter()
                .filter(|class| {
                    // While a node is failing, ask only whether it is back.
                    // Its mempool depth is not the question.
                    if (backoff > 1 || node.rpc_port == 0) && !class.is_liveness() {
                        return false;
                    }
                    self.is_due(&node.id, *class, now, backoff, policy)
                })
                .collect();
            if !classes.is_empty() {
                work.push(DueWork {
                    node_id: node.id.clone(),
                    classes,
                });
            }
        }
        work
    }

    fn is_due(
        &self,
        node_id: &str,
        class: SampleClass,
        now: Instant,
        backoff: u32,
        policy: &ObservationPolicy,
    ) -> bool {
        let period = (class.default_period() * backoff).max(policy.min_period);
        self.last_run
            .get(node_id)
            .and_then(|row| row.get(&class))
            .is_none_or(|last| now.duration_since(*last) >= period)
    }

    /// The current interval multiplier for a node.
    fn backoff_for(&self, node_id: &str) -> u32 {
        match self.failures.get(node_id).copied().unwrap_or(0) {
            0 => 1,
            failures => (1u32 << failures.min(3)).min(MAX_BACKOFF),
        }
    }

    /// Record that a pass ran, and whether the node answered.
    ///
    /// A single success clears the backoff entirely rather than stepping it
    /// down: a node that has come back should be watched closely again
    /// immediately, and the cost of being wrong is one extra request.
    pub fn record(&mut self, node_id: &str, classes: &[SampleClass], now: Instant, head_ok: bool) {
        let row = self.last_run.entry(node_id.to_owned()).or_default();
        if !head_ok && classes.contains(&SampleClass::Head) {
            // The sampler aborts after a failed head. Recheck identity and
            // peers on the first full pass after liveness returns.
            row.clear();
            row.insert(SampleClass::Head, now);
        } else {
            for class in classes {
                row.insert(*class, now);
            }
        }
        if !classes.iter().any(|class| class.is_liveness()) {
            return;
        }
        if head_ok {
            self.failures.remove(node_id);
        } else {
            let failures = self.failures.entry(node_id.to_string()).or_insert(0);
            *failures = failures.saturating_add(1);
        }
    }

    /// A transient getversion / eth_chainId failure must not defer identity
    /// for fifteen minutes. Retry alongside the next due head, never sooner.
    pub(super) fn retry_identity(&mut self, node_id: &str) {
        if let Some(classes) = self.last_run.get_mut(node_id) {
            classes.remove(&SampleClass::Identity);
        }
    }

    /// How many consecutive times a node has failed to answer.
    ///
    /// The health state machine needs this to tell a single missed reply from
    /// a node that is genuinely down.
    pub fn consecutive_failures(&self, node_id: &str) -> u32 {
        self.failures.get(node_id).copied().unwrap_or(0)
    }

    /// Forget a node that no longer exists, so a deleted node's history does
    /// not keep its id alive in memory for the life of the process.
    pub fn forget(&mut self, node_id: &str) {
        self.last_run.remove(node_id);
        self.instances.remove(node_id);
        self.failures.remove(node_id);
    }

    /// A new process at a reused address may serve a different network.
    pub(super) fn sync_instances(&mut self, running: &[NodeConfig]) {
        if self.instances.len() == running.len()
            && running
                .iter()
                .all(|n| self.instances.get(&n.id) == Some(&(n.pid, n.rpc_port)))
        {
            return;
        }
        let mut current = BTreeMap::new();
        for node in running {
            let instance = (node.pid, node.rpc_port);
            if self
                .instances
                .get(&node.id)
                .is_some_and(|old| *old != instance)
            {
                self.last_run.remove(&node.id);
                self.failures.remove(&node.id);
            }
            current.insert(node.id.clone(), instance);
        }
        self.last_run.retain(|id, _| current.contains_key(id));
        self.failures.retain(|id, _| current.contains_key(id));
        self.instances = current;
    }
}

#[cfg(test)]
#[path = "../../tests/unit/observe/schedule_tests.rs"]
mod tests;
