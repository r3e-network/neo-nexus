//! What the loop is given, and what it remembers between ticks.
//!
//! `EngineState` is deliberately not called `WebState`: the supervisor is
//! shared with the browser, and the repository is opened per call as everywhere
//! else in the workspace. `LoopState` holds only what cannot be re-derived from
//! the database — policies are re-read every tick so a change made in Settings
//! takes effect without a restart.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use crate::{
    core::node::NodeConfig,
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    metrics::MetricsStore,
    repository::Repository,
    signing::SignerRegistry,
    supervisor::ProcessSupervisor,
    watchdog::{default_restart_policy, RestartPolicy, Watchdog},
};

/// Everything the engine needs to run one tick.
#[derive(Clone)]
pub struct EngineState {
    pub repository: Repository,
    pub data_dir: PathBuf,
    pub supervisor: Arc<Mutex<ProcessSupervisor>>,
    pub signer_registry: SignerRegistry,
    /// The same store the browser reads, so a page shows the reading the tick
    /// took rather than one it takes for itself. Two collectors would sample
    /// the host at unrelated moments and disagree about its load.
    pub metrics: Arc<MetricsStore>,
}

impl EngineState {
    /// Called once the web listener and background workers have stopped.
    /// Never fall back to signalling a PID read from the workspace database.
    pub fn shutdown_owned(&self) -> anyhow::Result<()> {
        let mut supervisor = self.supervisor();
        let mut ids = supervisor.managed_node_ids();
        // Shut down dependent services before their chain clients.
        ids.sort_by_key(|id| !id.starts_with("neofs:"));
        let mut failures = Vec::new();
        for id in ids {
            let stop = match supervisor.stop_process(&id) {
                Ok(Some(stop)) => stop,
                Ok(None) => continue,
                Err(e) => {
                    failures.push(format!("{id} · {e}"));
                    continue;
                }
            };
            let severity = stop.event_severity();
            if let Some(name) = id.strip_prefix("neofs:") {
                supervisor.neofs.remove(&id);
                let _ = self.repository.record_event(NewRuntimeEvent {
                    node_id: None,
                    node_name: None,
                    kind: EventKind::NeoFsHealthChanged,
                    severity,
                    message: format!(
                        "NeoFS {name} · workbench shutdown · {}",
                        stop.operator_summary()
                    ),
                });
            } else if let Ok(node) = self.repository.node_by_name_or_id(&id) {
                if node.id == id && node.pid == Some(stop.pid) {
                    let saved = self.repository.transition_node_status(
                        &id,
                        node.status,
                        node.pid,
                        crate::types::NodeStatus::Stopped,
                        None,
                    );
                    if !matches!(saved, Ok(true)) {
                        failures.push(format!("{id} · could not settle stopped process"));
                        continue;
                    }
                    self.journal(
                        &node,
                        EventKind::NodeStopped,
                        severity,
                        format!("Workbench shutdown · {}", stop.operator_summary()),
                    );
                }
            }
        }
        supervisor.neofs.retain(|_, slot| slot.is_running());
        anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
        Ok(())
    }

    pub(super) fn supervisor(&self) -> std::sync::MutexGuard<'_, ProcessSupervisor> {
        self.supervisor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(super) fn workspace_child_dir(&self, child: &str) -> PathBuf {
        self.data_dir.join(child)
    }

    /// The fleet, or the reason it could not be read.
    ///
    /// A failed read used to become an empty fleet. Every caller that decides
    /// something from this list — settle a stale row, reap an exit, cancel a
    /// scheduled restart, forget what the observation loop remembers — then
    /// acted on "there are no nodes", which is a different statement from
    /// "the database did not answer".
    pub(super) fn nodes(&self) -> anyhow::Result<Vec<NodeConfig>> {
        self.repository.list_nodes()
    }

    pub(super) fn journal(
        &self,
        node: &NodeConfig,
        kind: EventKind,
        severity: EventSeverity,
        message: String,
    ) {
        let _ = self.repository.record_event(NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind,
            severity,
            message,
        });
    }
}

/// What the loop remembers between ticks. Policies are re-read every tick so a
/// change made in Settings takes effect without a restart; these are the things
/// that cannot be re-derived from the database.
pub(super) struct LoopState {
    pub(super) watchdog: Watchdog,
    /// The policy the watchdog is running under, so a tick that reads an
    /// unchanged policy leaves scheduled restarts alone.
    pub(super) applied_policy: RestartPolicy,
}

impl LoopState {
    pub(super) fn bootstrap(state: &EngineState) -> Self {
        let policy = state
            .repository
            .load_watchdog_policy()
            .unwrap_or_else(|_| default_restart_policy());
        Self {
            watchdog: Watchdog::new(policy),
            applied_policy: policy,
        }
    }

    pub(super) fn tick(&mut self, state: &EngineState) {
        self.sync_policy(state);
        self.reconcile_exits(state);
        self.run_due_restarts(state);
        self.watch_external_processes(state);
        // Cheap: the store decides whether a sample is due, and a reading that
        // is not due costs one comparison.
        match state.nodes() {
            Ok(nodes) => state.metrics.refresh_if_due(&nodes),
            Err(error) => {
                log::warn!("neo-nexus: could not read the node list for metrics: {error}")
            }
        }
    }
}
