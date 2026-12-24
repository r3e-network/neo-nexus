//! One independent worker walks nodes with saved N3 checkpoints. The
//! original source need not be online for a replica to be evaluated.
use super::{advisor::Advisor, EngineState, EventKind, EventSeverity, JoinHandle, NodeConfig};
use crate::{
    core::block_cache::review::{self, Review},
    observe::Scheduler,
    types::ChainFamily,
};
use std::{collections::HashSet, time::Instant};

type Outcome = (NodeConfig, anyhow::Result<Option<(Review, bool)>>);

#[derive(Default)]
pub(super) struct Checks {
    pending: Option<JoinHandle<Outcome>>,
    cursor: usize,
    remaining: usize,
    unavailable: HashSet<String>,
}
impl Checks {
    pub fn schedule(&mut self, state: &EngineState, nodes: &[NodeConfig]) {
        self.unavailable
            .retain(|id| nodes.iter().any(|n| n.id == *id && n.status.is_running()));
        self.remaining = match review::available(&state.repository) {
            Ok(true) => nodes.iter().filter(|n| eligible(n)).count(),
            Ok(false) => 0,
            Err(error) => {
                log::warn!("Cannot inspect the shared block cache for checkpoint review: {error}");
                0
            }
        };
    }

    pub(super) fn next_target<'a>(
        &mut self,
        nodes: &'a [NodeConfig],
        scheduler: &Scheduler,
    ) -> Option<&'a NodeConfig> {
        if self.remaining == 0 {
            return None;
        }
        let targets = nodes.iter().filter(|n| eligible(n)).collect::<Vec<_>>();
        if targets.is_empty() {
            self.remaining = 0;
            return None;
        }
        let now = Instant::now();
        while self.remaining > 0 {
            let node = targets[self.cursor % targets.len()];
            self.cursor = self.cursor.wrapping_add(1);
            self.remaining -= 1;
            // Deferring this replica is not a review outcome or a recovery.
            if scheduler.can_compare(node, now) {
                return Some(node);
            }
        }
        None
    }

    pub fn poll(
        &mut self,
        state: &EngineState,
        nodes: &[NodeConfig],
        advisor: &mut Advisor,
        scheduler: &Scheduler,
    ) {
        if self.pending.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        if let Some(task) = self.pending.take() {
            match task.join() {
                Ok((node, result)) if nodes.contains(&node) => match result {
                    Ok(Some((report, changed))) => {
                        let recovered = self.unavailable.remove(&node.id);
                        if (changed || recovered) && report.severity() != EventSeverity::Info {
                            advisor.enqueue(
                                state,
                                &node,
                                "N3 cached checkpoint review",
                                report.incident(),
                            );
                        } else if recovered && report.clear() {
                            state.journal(
                                &node,
                                EventKind::BlockCacheReviewed,
                                EventSeverity::Info,
                                format!("区块库巡检已恢复。{}", report.summary()),
                            );
                        }
                    }
                    Err(e) if self.unavailable.insert(node.id.clone()) => {
                        state.journal(
                            &node,
                            EventKind::BlockCacheReviewed,
                            EventSeverity::Warning,
                            format!("本轮区块库巡检未完成，保留此前记录。{e}"),
                        );
                    }
                    _ => {}
                },
                Err(_) => log::warn!("Checkpoint review worker failed"),
                _ => {}
            }
        }
        let Some(node) = self.next_target(nodes, scheduler).cloned() else {
            return;
        };
        let repo = state.repository.clone();
        self.pending = std::thread::Builder::new()
            .name("neonexus-checkpoints".into())
            .spawn(move || {
                let outcome = review::scheduled(&repo, &node);
                (node, outcome)
            })
            .map_err(|e| log::warn!("Unable to schedule cache review: {e}"))
            .ok();
    }
}
fn eligible(n: &NodeConfig) -> bool {
    n.node_type.family() == ChainFamily::NeoN3 && n.status.is_running() && n.rpc_port != 0
}
impl Drop for Checks {
    fn drop(&mut self) {
        if let Some(task) = self.pending.take() {
            let _ = task.join();
        }
    }
}
