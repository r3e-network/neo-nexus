//! Keep membership RPC traffic out of the process supervision loop.
use super::{advisor::Advisor, EngineState, JoinHandle, NodeConfig};
use crate::{
    core::identity,
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    types::ChainFamily,
};
use std::collections::{HashSet, VecDeque};

type Outcome = (NodeConfig, anyhow::Result<(identity::Check, bool)>);
#[derive(Default)]
pub(super) struct Checks {
    pending: Option<JoinHandle<Outcome>>,
    queue: VecDeque<String>,
    /// Whether the last scheduling pass could not read the watched nodes.
    ///
    /// The read happens once per monitoring interval, so the entry saying
    /// no check was scheduled is written once per failure rather than once
    /// a wake.
    targets_read_failing: bool,
}
impl Checks {
    pub fn schedule(&mut self, state: &EngineState, nodes: &[NodeConfig]) {
        let targets = match state.repository.identity_targets() {
            Ok(targets) => {
                if self.targets_read_failing {
                    self.targets_read_failing = false;
                    log::info!(
                        "neo-nexus: the N3 identity targets could be read again; identity checks resume"
                    );
                    if let Err(write_error) = state.repository.record_read_recovered(
                        EventKind::IdentityTargetsUnreadable,
                        "The N3 identity targets could be read again, so identity checks \
                         resume: watched nodes are scheduled again and the retained membership \
                         results are refreshed.",
                    ) {
                        log::error!(
                            "neo-nexus: could not journal that the N3 identity targets are readable again: {write_error}"
                        );
                    }
                }
                targets
            }
            Err(error) => {
                // Nothing below runs without this read: no node is
                // scheduled, none is pruned, and the retained membership
                // results keep answering the identity questions an agent
                // asks as if they were current.
                if !self.targets_read_failing {
                    self.targets_read_failing = true;
                    log::warn!(
                        "neo-nexus: could not read the N3 identity targets, scheduling no identity check: {error}"
                    );
                    let message = crate::redaction::redact_multiline(&format!(
                        "The N3 identity targets could not be read, so this round scheduled no \
                         identity check and pruned none: a node that started being watched is not \
                         checked, and the retained membership results keep answering as if they \
                         were current. {error}"
                    ));
                    if let Err(write_error) = state.repository.record_event(NewRuntimeEvent {
                        node_id: None,
                        node_name: None,
                        kind: EventKind::IdentityTargetsUnreadable,
                        severity: EventSeverity::Warning,
                        message,
                    }) {
                        log::error!(
                            "neo-nexus: could not journal that the N3 identity targets are unreadable: {write_error}"
                        );
                    }
                }
                return;
            }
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
