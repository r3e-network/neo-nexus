//! Keep membership RPC traffic out of the process supervision loop.
use super::{advisor::Advisor, EngineState, JoinHandle, NodeConfig};
use crate::{core::identity, types::ChainFamily};
use std::collections::{HashSet, VecDeque};

type Outcome = (NodeConfig, anyhow::Result<(identity::Check, bool)>);
#[derive(Default)]
pub(super) struct Checks {
    pending: Option<JoinHandle<Outcome>>,
    queue: VecDeque<String>,
}
impl Checks {
    pub fn schedule(&mut self, state: &EngineState, nodes: &[NodeConfig]) {
        let Ok(targets) = state.repository.identity_targets() else {
            log::warn!("Unable to read N3 identity targets");
            return;
        };
        let eligible = |n: &NodeConfig| {
            n.node_type.family() == ChainFamily::NeoN3
                && n.status.is_running()
                && targets.contains(&n.id)
        };
        let active = nodes
            .iter()
            .filter(|n| eligible(n))
            .map(|n| n.id.as_str())
            .collect::<HashSet<_>>();
        self.queue.retain(|id| active.contains(id.as_str()));
        if self.queue.is_empty() {
            self.queue
                .extend(nodes.iter().filter(|n| eligible(n)).map(|n| n.id.clone()));
        }
    }
    pub fn poll(&mut self, state: &EngineState, nodes: &[NodeConfig], advisor: &mut Advisor) {
        if self.pending.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        if let Some(task) = self.pending.take() {
            match task.join() {
                Ok((node, Ok((check, true))))
                    if nodes.contains(&node) && check.needs_attention() =>
                {
                    advisor.enqueue(state, &node, "N3 identity", check.incident());
                }
                Ok((_, Err(error))) => log::warn!("Could not record identity check: {error}"),
                Err(_) => log::warn!("Identity worker failed"),
                _ => {}
            }
        }
        while let Some(id) = self.queue.pop_front() {
            let Some(node) = nodes
                .iter()
                .find(|n| n.id == id && n.status.is_running())
                .cloned()
            else {
                continue;
            };
            let repo = state.repository.clone();
            let registry = state.signer_registry.clone();
            self.pending = std::thread::Builder::new()
                .name("neonexus-identity".into())
                .spawn(move || {
                    let result = identity::run(&repo, &registry, &node, false);
                    (node, result)
                })
                .map_err(|e| log::warn!("Unable to schedule identity inspection: {e}"))
                .ok();
            break;
        }
    }
}
impl Drop for Checks {
    fn drop(&mut self) {
        if let Some(task) = self.pending.take() {
            let _ = task.join();
        }
    }
}
