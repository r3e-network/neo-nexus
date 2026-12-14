//! Watching processes this server does not hold a handle for — started by the
//! CLI, or left alive across a restart — so their recorded status cannot stay
//! true after the process is gone.

use crate::{
    core::node::NodeConfig,
    events::EventKind,
    events::EventSeverity,
    supervisor::{recorded_processes, RecordedProcess},
    types::NodeStatus,
};

use super::state::{EngineState, LoopState};

impl LoopState {
    pub(super) fn watch_external_processes(&mut self, state: &EngineState) {
        // The database read happens before the process lock is taken. This runs
        // on every tick, and holding the supervisor lock across a SQLite read
        // would put every start, stop and restart from the browser behind that
        // read for as long as the database is busy.
        let running: Vec<NodeConfig> = match state.nodes() {
            Ok(nodes) => nodes
                .into_iter()
                .filter(|node| node.status.is_running())
                .filter(|node| node.pid.is_some())
                .collect(),
            Err(error) => {
                log::warn!("neo-nexus: could not read the node list, skipping the external-process sweep: {error}");
                return;
            }
        };
        if running.is_empty() {
            return;
        }
        let candidates: Vec<NodeConfig> = {
            let supervisor = state.supervisor();
            running
                .into_iter()
                .filter(|node| !supervisor.is_managing(&node.id))
                .collect()
        };
        if candidates.is_empty() {
            return;
        }
        let verdicts = recorded_processes(&candidates);
        for node in candidates {
            let pid = node.pid.unwrap_or_default();
            let verdict = verdicts
                .get(&node.id)
                .copied()
                .unwrap_or(RecordedProcess::Gone);
            if verdict == RecordedProcess::Alive {
                continue;
            }
            let settled = state.repository.transition_node_status(
                &node.id,
                node.status,
                node.pid,
                NodeStatus::Stopped,
                None,
            );
            if !matches!(settled, Ok(true)) {
                continue;
            }
            state.journal(
                &node,
                EventKind::NodeExited,
                EventSeverity::Warning,
                match verdict {
                    // What this sweep actually knows is that it holds no
                    // handle for the node. It does not know whether this
                    // server once did: a node whose crash or clean exit
                    // could not be recorded reaches this sweep too, and
                    // "it was not supervised by this server" would be a
                    // claim about that node that nothing here observed.
                    RecordedProcess::Gone => format!(
                        "{} is no longer running (pid {pid}); nothing in this workspace was still holding it",
                        node.name
                    ),
                    RecordedProcess::Reused => format!(
                        "{} stopped being tracked because pid {pid} now belongs to another executable",
                        node.name
                    ),
                    RecordedProcess::Alive => unreachable!(),
                },
            );
        }
    }
}
