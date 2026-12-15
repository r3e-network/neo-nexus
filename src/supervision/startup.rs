//! Settling the runtime-state rows a previous process left behind.
//!
//! Deliberately not a blanket "mark everything stopped": a workbench killed with
//! SIGKILL leaves its nodes running as orphans. Clearing those rows would lose
//! the only handle on them, and the next Start would launch a second node onto
//! the same ports. A node whose pid is answered by a *different* program is
//! settled too, but reported separately — the number was recycled, so the old
//! process is gone and something unrelated now holds its identity.

use crate::{
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    supervisor::{recorded_process, RecordedProcess},
    types::NodeStatus,
};

use super::state::EngineState;

/// Settle stale runtime rows and answer the recovery summary when the journal
/// refused it, so the supervision loop can retry the entry later.
pub(super) fn reconcile_startup(state: &EngineState) -> Option<NewRuntimeEvent> {
    let mut settled = Vec::new();
    let mut recycled = Vec::new();
    let mut unsettled = Vec::new();
    let nodes = match state.nodes() {
        Ok(nodes) => nodes,
        Err(error) => {
            log::warn!(
                "neo-nexus: could not read the node list to settle stale runtime state: {error}"
            );
            return None;
        }
    };
    for node in nodes {
        if !matches!(node.status, NodeStatus::Running | NodeStatus::Starting) {
            continue;
        }
        // One classification per node: each probe reads the process table.
        let verdict = recorded_process(&node);
        if verdict == RecordedProcess::Alive {
            if node.status.is_starting() {
                // A controller can die after claiming a restart but before it
                // changes the still-live old process. Preserve that process and
                // settle the transient lease back to Running.
                let outcome = state.repository.transition_node_status(
                    &node.id,
                    NodeStatus::Starting,
                    node.pid,
                    NodeStatus::Running,
                    node.pid,
                );
                if let Err(error) = outcome {
                    log::warn!(
                        "neo-nexus: could not settle the starting lease of {}: {error}",
                        node.name
                    );
                    unsettled.push(format!("{} ({error})", node.name));
                }
            }
            continue;
        }
        let outcome = state.repository.transition_node_status(
            &node.id,
            node.status,
            node.pid,
            NodeStatus::Stopped,
            None,
        );
        match outcome {
            Ok(true) => match verdict {
                RecordedProcess::Reused => recycled.push(node.name),
                _ => settled.push(node.name),
            },
            // Another controller already moved this row on. Nothing was
            // recovered here, so nothing here is claimed.
            Ok(false) => {}
            // A settle that could not be written is not a recovery: the row
            // still records what the dead process left behind, and counting it
            // would tell an operator the workspace had been put right when it
            // had not been touched.
            Err(error) => {
                log::warn!(
                    "neo-nexus: could not settle the stale runtime state of {}: {error}",
                    node.name
                );
                unsettled.push(format!("{} ({error})", node.name));
            }
        }
    }
    let total = settled.len() + recycled.len();
    if total == 0 && unsettled.is_empty() {
        return None;
    }
    let mut message = if total == 0 {
        "No stale runtime state records were recovered".to_string()
    } else {
        format!("Recovered {total} stale runtime state records")
    };
    if !recycled.is_empty() {
        message.push_str(&format!(
            "; {} pid(s) now belong to another program",
            recycled.len()
        ));
    }
    if !unsettled.is_empty() {
        message.push_str(&format!(
            "; {} could not be settled and still records what the previous process left behind: {}",
            unsettled.len(),
            unsettled.join(", ")
        ));
    }
    let event = NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind: EventKind::RuntimeRecovered,
        severity: EventSeverity::Warning,
        message,
    };
    match state.repository.record_event(event.clone()) {
        Ok(_) => None,
        Err(error) => {
            log::warn!("neo-nexus: could not journal the runtime recovery summary: {error}");
            Some(event)
        }
    }
}
