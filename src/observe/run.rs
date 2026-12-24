//! One sampling pass over the fleet.
//!
//! Kept separate from the scheduler so the decision of *what to ask* stays
//! pure and testable, and the blocking I/O lives in one place that a caller
//! can choose where to run.

use std::time::{Duration, Instant};

use super::{
    client,
    sample::{sample_node, SampleClass, SampleRound},
    schedule::{DueWork, ObservationPolicy, Scheduler},
};
use crate::types::NodeConfig;

/// Sample whatever is due, and tell the scheduler what happened.
///
/// Returns only the nodes actually contacted this pass, so a caller can persist
/// exactly what was learned rather than rewriting rows for nodes nobody asked.
///
/// **This blocks.** Every call inside carries the policy's timeout, and the
/// pass is bounded by `max_nodes_per_tick`, so the worst case is timeout ×
/// ceiling — but that is still seconds, and it must not run on a thread that
/// something latency-sensitive is waiting on.
pub fn run_pass(
    scheduler: &mut Scheduler,
    nodes: &[NodeConfig],
    policy: &ObservationPolicy,
    now_unix: u64,
) -> SampleRound {
    let due = scheduler.plan_pass(nodes.iter(), policy);
    run_pass_for(scheduler, nodes.iter(), due, policy.probe_timeout, now_unix)
}

/// The automatic loop borrows running nodes from its current inventory.
/// Only the iterator is cloned, never a node's arguments or configuration.
pub(crate) fn run_pass_for<'a>(
    scheduler: &mut Scheduler,
    nodes: impl Iterator<Item = &'a NodeConfig> + Clone,
    mut due: Vec<DueWork>,
    timeout: Duration,
    now_unix: u64,
) -> SampleRound {
    if due.is_empty() {
        return SampleRound::default();
    }
    // A failed head stops sample_node immediately. On the first successful
    // retry also establish identity and connectivity before publishing the
    // sample, so a restarted process need not wait another head interval.
    for work in &mut due {
        if scheduler.consecutive_failures(&work.node_id) > 0 && work.classes == [SampleClass::Head]
        {
            work.classes
                .extend([SampleClass::Peers, SampleClass::Identity]);
        }
    }

    // One agent for the pass: `ureq` pools connections on the agent, and a
    // manager polling the same nodes every fifteen seconds should not open a
    // fresh connection each time.
    let agent = client::agent(timeout);
    // Poll independent endpoints together but keep both the upper bound and
    // deterministic scheduler order even when responses finish out of order.
    let mut samples = Vec::with_capacity(due.len());
    for batch in due.chunks(4) {
        std::thread::scope(|scope| {
            let mut pending = Vec::with_capacity(batch.len());
            for work in batch {
                let Some(node) = nodes.clone().find(|node| node.id == work.node_id) else {
                    continue;
                };
                let probe = || sample_node(&agent, node, &work.classes, now_unix);
                let handle = if batch.len() > 1 {
                    std::thread::Builder::new()
                        .name("neonexus-sample".to_owned())
                        .spawn_scoped(scope, probe)
                        .ok()
                } else {
                    None
                };
                pending.push((work, node, handle));
            }
            for (work, node, handle) in pending {
                let (sample, completed, retry_after) = match handle {
                    Some(task) => match task.join() {
                        Ok(sample) => sample,
                        Err(_) => {
                            log::warn!("Sampling worker failed for {}", node.id);
                            continue;
                        }
                    },
                    None => sample_node(&agent, node, &work.classes, now_unix),
                };
                // Rejected and unattempted sparse work remains due. The
                // head still controls when this endpoint may be tried again.
                let classes = &work.classes[..completed];
                scheduler.record_with_delay(
                    &node.id,
                    classes,
                    Instant::now(),
                    sample.head_ok,
                    retry_after,
                );
                if sample.head_ok
                    && classes.contains(&SampleClass::Identity)
                    && matches!(
                        sample.observed_magic,
                        super::Observation::Unknown(super::NotSampled::CallFailed { .. })
                    )
                {
                    scheduler.retry_identity(&node.id);
                }
                samples.push(sample);
            }
        });
    }
    SampleRound { samples }
}

/// Drop anything remembered about nodes that no longer exist.
///
/// Without this a workspace that churns nodes grows the scheduler's maps for
/// the life of the process.
pub fn forget_missing(scheduler: &mut Scheduler, nodes: &[NodeConfig], known: &mut Vec<String>) {
    if known.iter().eq(nodes.iter().map(|node| &node.id)) {
        return;
    }
    known.retain(|id| {
        let present = nodes.iter().any(|node| &node.id == id);
        if !present {
            scheduler.forget(id);
        }
        present
    });
    for node in nodes {
        if !known.contains(&node.id) {
            known.push(node.id.clone());
        }
    }
}
