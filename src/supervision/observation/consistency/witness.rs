//! At most one verification at a time, outside the process liveness loop.
use super::{
    advisor::Advisor, Duration, EngineState, EventSeverity, HashMap, JoinHandle, NodeConfig,
    NodeRole,
};
use crate::{core::consensus::monitor, types::ChainFamily};
use std::{
    collections::{HashSet, VecDeque},
    time::Instant,
};

type Outcome = (NodeConfig, anyhow::Result<(monitor::Report, bool)>);

#[derive(Default)]
pub(super) struct Checks {
    pending: Option<JoinHandle<Outcome>>,
    queue: VecDeque<String>,
    started: HashMap<String, Instant>,
}

impl Checks {
    pub fn schedule(
        &mut self,
        nodes: &[NodeConfig],
        roles: &HashMap<String, NodeRole>,
        delegated: &HashSet<String>,
    ) {
        let active = nodes
            .iter()
            .filter(|n| {
                n.status.is_running()
                    && (n.rpc_port != 0 || delegated.contains(&n.id))
                    && monitor::eligible(n, roles.get(&n.id).copied())
            })
            .map(|n| n.id.as_str())
            .collect::<HashSet<_>>();
        self.started.retain(|id, _| active.contains(id.as_str()));
        self.queue.retain(|id| active.contains(id.as_str()));
        let mut queued = self.queue.iter().cloned().collect::<HashSet<_>>();
        for n in nodes {
            if active.contains(n.id.as_str())
                && self
                    .started
                    .get(&n.id)
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(15))
                && queued.insert(n.id.clone())
            {
                self.queue.push_back(n.id.clone());
            }
        }
    }

    pub fn poll(&mut self, state: &EngineState, nodes: &[NodeConfig], advisor: &mut Advisor) {
        if self.pending.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        if let Some(t) = self.pending.take() {
            match t.join() {
                Ok((node, Ok((report, true))))
                    if nodes.contains(&node) && report.severity() != EventSeverity::Info =>
                {
                    let topic = match node.node_type.family() {
                        ChainFamily::NeoN3 => "N3 consensus witness",
                        ChainFamily::NeoX => "Neo X dBFT seal",
                    };
                    advisor.enqueue(state, &node, topic, report.incident());
                }
                Ok((_, Err(e))) => log::warn!("Could not record consensus sample: {e}"),
                Err(_) => log::warn!("Consensus verification worker failed"),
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
            self.started.insert(id, Instant::now());
            self.pending = std::thread::Builder::new()
                .name("neonexus-consensus".into())
                .spawn(move || {
                    let result = monitor::run(&repo, &registry, &node);
                    (node, result)
                })
                .map_err(|e| log::warn!("Cannot schedule consensus inspection: {e}"))
                .ok();
            break;
        }
    }
}

impl Drop for Checks {
    fn drop(&mut self) {
        if let Some(t) = self.pending.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/supervision/witness.rs"]
mod tests;
