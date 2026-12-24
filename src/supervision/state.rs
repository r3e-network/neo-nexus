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
    watchdog::{unreadable_restart_policy, RestartPolicy, Watchdog},
};

#[cfg(test)]
std::thread_local! {
    pub(super) static FLEET_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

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
    /// The signer registry as it stands now.
    ///
    /// When the console serves this workspace its reloadable registry is shared
    /// with every repository clone, so a hot reload reaches watchdog launches,
    /// observation checks and upgrade work without a restart. A directly built
    /// engine keeps the snapshot it was given.
    pub fn signer_registry(&self) -> SignerRegistry {
        self.repository
            .signer_registry_source()
            .map_or_else(|| self.signer_registry.clone(), |source| source.current())
    }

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
                if let Err(error) = self.repository.record_event(NewRuntimeEvent {
                    node_id: None,
                    node_name: None,
                    kind: EventKind::NeoFsHealthChanged,
                    severity,
                    message: format!(
                        "NeoFS {name} · workbench shutdown · {}",
                        stop.operator_summary()
                    ),
                }) {
                    failures.push(format!(
                        "{id} · could not record the shutdown event ({error})"
                    ));
                }
            } else {
                match self.repository.node_by_name_or_id(&id) {
                    Ok(node) => {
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
                    // The process this workbench owned has been stopped, but the
                    // row that records it could not be read: whether it still named
                    // this generation could not be checked, and the row may keep
                    // saying the node runs. Reporting a clean shutdown would hide
                    // exactly that.
                    Err(error) => failures.push(format!(
                        "{id} · could not read the node to settle its stopped process ({error})"
                    )),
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
        #[cfg(test)]
        FLEET_READS.set(FLEET_READS.get() + 1);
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

    /// Like [`Self::journal`], but answers the note to append to an operator
    /// answer when the entry could not be written. The action itself has
    /// already happened; the answer names the missing entry.
    pub(super) fn journal_note(
        &self,
        node: &NodeConfig,
        kind: EventKind,
        severity: EventSeverity,
        message: String,
    ) -> Option<String> {
        match self.repository.record_event(NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind,
            severity,
            message,
        }) {
            Ok(_) => None,
            Err(error) => {
                log::warn!("node control action was not journalled: {error}");
                Some(format!(
                    " — the journal entry could not be recorded: {error}"
                ))
            }
        }
    }

    /// Journal an entry whose loss would leave a decision unrecorded.
    ///
    /// [`Self::journal`] describes what already happened, so a failed write
    /// costs nothing but the entry. This one is for the cases where the loop
    /// is reporting that it could *not* do something: losing that entry would
    /// leave an operator reading a silent journal, so the failure to write it
    /// is logged at error level rather than dropped.
    pub(super) fn journal_checked(
        &self,
        node: &NodeConfig,
        kind: EventKind,
        severity: EventSeverity,
        message: String,
    ) {
        if let Err(error) = self.repository.record_event(NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind,
            severity,
            message,
        }) {
            log::error!(
                "neo-nexus: could not journal {kind} for {}: {error}",
                node.id
            );
        }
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
    /// Whether the workspace has ever answered with a restart policy.
    ///
    /// A policy nobody could read is not the built-in default. Until the
    /// workspace answers, the loop runs under [`unreadable_restart_policy`],
    /// which relaunches nothing.
    pub(super) policy_never_read: bool,
    /// Whether the last attempt to read the policy failed, so one failure is
    /// reported once instead of on every tick.
    policy_read_failing: bool,
    /// Whether the outage entry for this failure was actually written. A
    /// failed journal write leaves it false so the next tick retries.
    policy_failure_journalled: bool,
    /// Stopped rows whose recorded process identity could not be cleared after
    /// the process exited. The exit was reaped, so nothing else would retry;
    /// each tick tries again until the row settles or another controller moves
    /// it on.
    pub(super) pending_pid_clears: Vec<(String, u32)>,
    /// The startup recovery summary when the journal refused it as the engine
    /// started. The recovery already happened, so the entry is kept and
    /// retried on later ticks.
    pub(super) pending_startup_event: Option<NewRuntimeEvent>,
}

impl LoopState {
    pub(super) fn bootstrap(state: &EngineState) -> Self {
        match state.repository.load_watchdog_policy() {
            Ok(policy) => Self::with_policy(policy, false),
            Err(error) => {
                let mut loop_state = Self::with_policy(unreadable_restart_policy(), true);
                loop_state.note_policy_read_failure(state, &error);
                loop_state
            }
        }
    }

    pub(super) fn with_policy(policy: RestartPolicy, policy_never_read: bool) -> Self {
        Self {
            watchdog: Watchdog::new(policy),
            applied_policy: policy,
            policy_never_read,
            policy_read_failing: false,
            policy_failure_journalled: false,
            pending_pid_clears: Vec::new(),
            pending_startup_event: None,
        }
    }

    /// The workspace answered with a policy again.
    ///
    /// The journal says when the read started failing, so it says when it
    /// stopped: an outage entry with nothing after it reads as an outage
    /// that is still running, and nobody reading the journal can tell the
    /// two apart.
    pub(super) fn note_policy_read(&mut self, state: &EngineState) {
        let was_failing = self.policy_read_failing;
        self.policy_never_read = false;
        self.policy_read_failing = false;
        self.policy_failure_journalled = false;
        if was_failing {
            log::info!("neo-nexus: the watchdog restart policy could be read again");
            if let Err(write_error) = state.repository.record_read_recovered(
                EventKind::WatchdogPolicyUnreadable,
                "The watchdog restart policy could be read again, so the policy the workspace \
                 holds is in force: automatic restarts follow it, and a change saved while the \
                 read was failing takes effect now.",
            ) {
                log::error!(
                    "neo-nexus: could not journal that the watchdog restart policy is readable again: {write_error}"
                );
            }
        }
    }

    /// Say once, in the journal, that the workspace is not answering.
    ///
    /// The Settings page tells an operator that a saved policy is applied by
    /// this process on its own tick. While the read fails it is not: either the
    /// loop has never seen a policy and refuses to restart anything, or it
    /// keeps the last policy it did read and a change saved now does not take
    /// effect. Both are states an operator has to be told about, and once is
    /// enough — the loop ticks every second.
    pub(super) fn note_policy_read_failure(&mut self, state: &EngineState, error: &anyhow::Error) {
        if !self.policy_read_failing {
            self.policy_read_failing = true;
            self.policy_failure_journalled = false;
            log::warn!("neo-nexus: could not read the watchdog restart policy: {error}");
        }
        if self.policy_failure_journalled {
            return;
        }
        let message = if self.policy_never_read {
            format!(
                "The watchdog restart policy could not be read ({error}); automatic restarts stay off until the workspace answers"
            )
        } else {
            format!(
                "The watchdog restart policy could not be read ({error}); the last policy this workbench read stays in force, so a change saved now does not take effect"
            )
        };
        // Mark the entry as written only once the write succeeds: a refused
        // insert must not silence the outage notice for the whole failure.
        match state.repository.record_event(NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::WatchdogPolicyUnreadable,
            severity: EventSeverity::Warning,
            message,
        }) {
            Ok(_) => self.policy_failure_journalled = true,
            Err(write_error) => log::error!(
                "neo-nexus: could not journal that the watchdog restart policy is unreadable: {write_error}"
            ),
        }
    }

    /// Retry the startup recovery summary if the journal refused it when the
    /// engine started.
    pub(super) fn record_pending_startup_event(&mut self, state: &EngineState) {
        let Some(event) = self.pending_startup_event.take() else {
            return;
        };
        if let Err(error) = state.repository.record_event(event.clone()) {
            log::warn!("neo-nexus: could not journal the runtime recovery summary yet: {error}");
            self.pending_startup_event = Some(event);
        }
    }

    pub(super) fn tick(&mut self, state: &EngineState) {
        self.record_pending_startup_event(state);
        self.sync_policy(state);
        self.reconcile_exits(state);
        self.run_due_restarts(state);
        self.watch_external_processes(state);
        if state.metrics.refresh_due() {
            match state.nodes() {
                Ok(nodes) => state.metrics.refresh_if_due(&nodes),
                Err(error) => {
                    log::warn!("neo-nexus: could not read the node list for metrics: {error}")
                }
            }
        }
    }
}
