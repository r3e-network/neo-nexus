//! Deciding what a finished process means, and bringing a crashed node back
//! within the restart policy the Settings page describes.

use std::path::PathBuf;

use log::warn;

use crate::{
    core::{lifecycle::LaunchAction, node::NodeConfig},
    events::{EventKind, EventSeverity},
    health_events::{exit_notice, exit_was_clean},
    logs::LogReader,
    supervisor::{log_path_for, ProcessExit},
    types::NodeStatus,
    watchdog::RestartOutcome,
};

use super::{
    launch::launch_node,
    state::{EngineState, LoopState},
};

/// How much of a node's log is read to explain a crash. Enough for the tail
/// lines that carry the diagnosis, small enough to stay cheap on a tick.
const LOG_MAX_BYTES: usize = 64 * 1024;

impl LoopState {
    pub(super) fn sync_policy(&mut self, state: &EngineState) {
        match state.repository.load_watchdog_policy() {
            Ok(policy) => {
                self.note_policy_read(state);
                // `update_policy` clears pending restarts, so pushing it on every tick
                // would wipe a scheduled retry before its delay ever elapsed.
                if policy != self.applied_policy {
                    self.watchdog.update_policy(policy);
                    crate::neofs::sync_pending(state, &mut self.watchdog);
                    self.applied_policy = policy;
                }
            }
            // The last policy this loop read stays in force. Cancelling a
            // scheduled retry because the workspace stopped answering would
            // leave a crashed node down for as long as the read is broken;
            // the journal says what is happening instead.
            Err(error) => self.note_policy_read_failure(state, &error),
        }
    }

    /// Take every process the supervisor was watching that has now finished,
    /// and decide what it means.
    pub(super) fn reconcile_exits(&mut self, state: &EngineState) {
        self.retry_pending_pid_clears(state);
        if !state.supervisor().has_managed_children() {
            return;
        }
        // The fleet is read before anything is reaped. `reap_finished` consumes
        // the exits, and a failed read used to become an empty fleet: every exit
        // then matched no node and was dropped, so a crash was neither journalled
        // nor restarted, and the next sweep settled the node as merely stopped.
        let nodes = match state.nodes() {
            Ok(nodes) => nodes,
            Err(error) => {
                warn!("neo-nexus: could not read the node list, leaving finished processes for the next tick: {error}");
                return;
            }
        };
        let exits = match state.supervisor().reap_finished() {
            Ok(exits) => exits,
            Err(error) => {
                warn!("neo-nexus: failed to reap finished processes: {error}");
                return;
            }
        };
        if exits.is_empty() {
            return;
        }
        for exit in exits {
            if exit.process_id.starts_with("neofs:") {
                crate::neofs::exited(state, &mut self.watchdog, &exit);
                continue;
            }
            let Some(node) = nodes.iter().find(|node| node.id == exit.node_id) else {
                continue;
            };
            // Another launcher may have replaced this process between reaping
            // and reading the workspace. Never apply an old exit to its successor.
            if node.pid != Some(exit.pid) {
                continue;
            }
            // `Stopped` is also the durable stop intent used by another CLI
            // process. A forced/TERM exit caused by that request is not a crash
            // and must never be scheduled for automatic restart.
            if !node.status.is_active() {
                self.watchdog.clear(&node.id);
                if node.status == NodeStatus::Stopped {
                    match state.repository.transition_node_status(
                        &node.id,
                        NodeStatus::Stopped,
                        Some(exit.pid),
                        NodeStatus::Stopped,
                        None,
                    ) {
                        Ok(true) | Ok(false) => {}
                        // The exit was reaped, so nothing else will notice this
                        // row still names a dead process. A peer sharing its
                        // signer binding would then be refused a launch on that
                        // stale pid, so keep retrying and say why.
                        Err(error) => {
                            warn!(
                                "neo-nexus: could not clear the recorded process identity of stopped node {} (pid {}): {error}",
                                node.id, exit.pid
                            );
                            self.pending_pid_clears.push((node.id.clone(), exit.pid));
                            state.journal_checked(
                                node,
                                EventKind::NodeExited,
                                EventSeverity::Warning,
                                format!(
                                    "{} exited after a stop request, but the workspace could not clear its recorded process identity (pid {}); the row still names that process and a later sweep will retry ({error})",
                                    node.name, exit.pid
                                ),
                            );
                        }
                    }
                }
                continue;
            }
            if exit_was_clean(&exit) {
                let settled = state.repository.transition_node_status(
                    &node.id,
                    node.status,
                    node.pid,
                    NodeStatus::Stopped,
                    None,
                );
                match settled {
                    Ok(true) => {
                        self.watchdog.clear(&node.id);
                        state.journal(
                            node,
                            EventKind::NodeExited,
                            EventSeverity::Info,
                            exit_notice(&node.name, &exit),
                        );
                    }
                    // Another controller already moved this row on; its
                    // decision stands and nothing here claims it.
                    Ok(false) => {}
                    // A clean exit nobody could record is still an exit, and
                    // the row still says the node runs. Saying so is the whole
                    // difference between a journal an operator can read and
                    // one that looks as though the node simply went quiet.
                    Err(error) => {
                        warn!(
                            "neo-nexus: could not record the clean exit of {}: {error}",
                            node.id
                        );
                        state.journal_checked(
                            node,
                            EventKind::NodeExited,
                            EventSeverity::Warning,
                            format!(
                                "{} exited normally, but the workspace could not record it ({error}); the row still says it runs until a later sweep settles it",
                                node.name
                            ),
                        );
                    }
                }
                continue;
            }
            let reason = self.exit_notice_with_log(node, &exit, &state.workspace_child_dir("logs"));
            self.schedule_restart(state, node, &reason);
        }
    }

    /// A crash message is worth more with the log's own diagnosis attached: the
    /// exit code says it failed, the log says why.
    fn exit_notice_with_log(
        &self,
        node: &NodeConfig,
        exit: &ProcessExit,
        log_dir: &PathBuf,
    ) -> String {
        let base = exit_notice(&node.name, exit);
        let Ok(snapshot) = LogReader::snapshot(log_path_for(log_dir, node), LOG_MAX_BYTES) else {
            return base;
        };
        let diagnosis = LogReader::diagnose(&snapshot);
        match diagnosis.status {
            crate::logs::LogDiagnosisStatus::Critical
            | crate::logs::LogDiagnosisStatus::Warning => {
                format!("{base}; log diagnosis: {}", diagnosis.summary)
            }
            _ => base,
        }
    }

    pub(super) fn schedule_restart(
        &mut self,
        state: &EngineState,
        node: &NodeConfig,
        reason: &str,
    ) {
        // A held node is marked `Error` and left alone. Without this, the only
        // way to stop the watchdog relaunching the node an operator was editing
        // was to disable automatic restart for the entire fleet — leaving every
        // other node unsupervised for the duration.
        let held = match state.repository.node_restart_hold(&node.id) {
            Ok(Some((_, hold_reason))) => Some(hold_reason),
            Ok(None) => None,
            Err(error) => {
                // A hold that cannot be read is not a hold that is absent.
                // Relaunching a node an operator parked while editing it is the
                // one thing this branch exists to prevent, so the node stays
                // down and the journal says why.
                warn!(
                    "neo-nexus: could not read the restart hold for {}: {error}",
                    node.id
                );
                Some(format!("the hold could not be read ({error})"))
            }
        };
        if let Some(hold_reason) = held {
            self.watchdog.clear(&node.id);
            let settled = state.repository.transition_node_status(
                &node.id,
                node.status,
                node.pid,
                NodeStatus::Error,
                None,
            );
            let base = if hold_reason.trim().is_empty() {
                format!("{reason}; automatic restart is held for this node")
            } else {
                format!("{reason}; automatic restart is held for this node: {hold_reason}")
            };
            let message = match settled {
                Ok(_) => base,
                Err(error) => {
                    warn!(
                        "neo-nexus: could not record the crash of held node {}: {error}",
                        node.id
                    );
                    format!(
                        "{base}; the workspace could not record that the node is not running ({error})"
                    )
                }
            };
            state.journal_checked(
                node,
                EventKind::WatchdogSkipped,
                EventSeverity::Warning,
                message,
            );
            return;
        }
        let claimed = state.repository.transition_node_status(
            &node.id,
            node.status,
            node.pid,
            NodeStatus::Error,
            None,
        );
        match claimed {
            Ok(true) => {}
            // A concurrent Stop/Edit/Delete won. Its persisted decision takes
            // precedence over a stale exit snapshot.
            Ok(false) => {
                self.watchdog.clear(&node.id);
                return;
            }
            // The workspace could not record the crash. That is not a lost
            // race — nothing else decided anything — and the watchdog must not
            // quietly give up on a node that died. It cannot schedule a retry
            // either: a retry launches a node whose row does not say it
            // crashed, so the journal says what happened and what did not.
            Err(error) => {
                warn!(
                    "neo-nexus: could not record the crash of {}: {error}",
                    node.id
                );
                self.watchdog.clear(&node.id);
                state.journal_checked(
                    node,
                    EventKind::WatchdogSkipped,
                    EventSeverity::Warning,
                    format!(
                        "{reason}; no automatic restart was scheduled because the workspace could not record the crash ({error})"
                    ),
                );
                return;
            }
        }
        match self
            .watchdog
            .record_failure(&node.id, std::time::Instant::now())
        {
            RestartOutcome::Scheduled { attempt, delay } => state.journal(
                node,
                EventKind::WatchdogScheduled,
                EventSeverity::Warning,
                format!(
                    "{reason}; watchdog will retry in {}s (attempt {attempt})",
                    delay.as_secs()
                ),
            ),
            RestartOutcome::Exhausted { attempts } => state.journal(
                node,
                EventKind::WatchdogExhausted,
                EventSeverity::Critical,
                format!("{reason}; watchdog gave up after {attempts} attempts"),
            ),
            RestartOutcome::Disabled => state.journal(
                node,
                EventKind::NodeExited,
                EventSeverity::Warning,
                if self.policy_never_read {
                    format!("{reason}; automatic restart is off because the watchdog restart policy could not be read")
                } else {
                    format!("{reason}; automatic restart is off")
                },
            ),
        }
    }

    /// Retry the stopped rows whose process identity could not be cleared when
    /// their exit was reaped.
    fn retry_pending_pid_clears(&mut self, state: &EngineState) {
        if self.pending_pid_clears.is_empty() {
            return;
        }
        let mut remaining = Vec::new();
        for (node_id, pid) in std::mem::take(&mut self.pending_pid_clears) {
            match state.repository.transition_node_status(
                &node_id,
                NodeStatus::Stopped,
                Some(pid),
                NodeStatus::Stopped,
                None,
            ) {
                Ok(true) => {
                    log::info!(
                        "neo-nexus: cleared the recorded process identity of stopped node {node_id} (pid {pid}) after an earlier failure"
                    );
                }
                // Another controller relaunched or edited the row: its state
                // stands and there is nothing left to clear.
                Ok(false) => {}
                Err(error) => {
                    log::warn!(
                        "neo-nexus: could not clear the recorded process identity of stopped node {node_id} (pid {pid}) yet: {error}"
                    );
                    remaining.push((node_id, pid));
                }
            }
        }
        self.pending_pid_clears = remaining;
    }

    pub(super) fn run_due_restarts(&mut self, state: &EngineState) {
        self.watchdog.clear_stable(std::time::Instant::now());
        if !self.watchdog.has_pending_restart() {
            return;
        }
        // `due_restarts` consumes the pending timestamp, so the fleet is read
        // first: a failed read used to become an empty fleet, and every node it
        // could not see had its schedule cleared — a restart cancelled with
        // nothing journalled anywhere.
        let nodes = match state.nodes() {
            Ok(nodes) => nodes,
            Err(error) => {
                warn!("neo-nexus: could not read the node list, leaving scheduled restarts pending: {error}");
                return;
            }
        };
        let due = self.watchdog.due_restarts(std::time::Instant::now());
        if due.is_empty() {
            return;
        }
        for attempt in due {
            if attempt.node_id.starts_with("neofs:") {
                crate::neofs::retry(state, &mut self.watchdog, &attempt.node_id);
                continue;
            }
            let Some(node) = nodes.iter().find(|node| node.id == attempt.node_id) else {
                self.watchdog.clear(&attempt.node_id);
                continue;
            };
            if node.status != NodeStatus::Error || node.pid.is_some() {
                // Most importantly, a CLI stop changes this to Stopped while a
                // retry is pending. Clear the stale schedule instead of undoing
                // the operator's request.
                self.watchdog.clear(&attempt.node_id);
                continue;
            }
            let held = match state.repository.node_restart_hold(&node.id) {
                Ok(Some((_, hold_reason))) => Some(hold_reason),
                Ok(None) => None,
                Err(error) => {
                    warn!(
                        "neo-nexus: could not read the restart hold for {}: {error}",
                        node.id
                    );
                    Some(format!("the hold could not be read ({error})"))
                }
            };
            if let Some(hold_reason) = held {
                self.watchdog.clear(&node.id);
                state.journal(
                    node,
                    EventKind::WatchdogSkipped,
                    EventSeverity::Warning,
                    if hold_reason.trim().is_empty() {
                        "automatic restart is held for this node".to_string()
                    } else {
                        format!("automatic restart is held for this node: {hold_reason}")
                    },
                );
                continue;
            }
            match launch_node(state, node, LaunchAction::Start) {
                Ok(message) => {
                    // Keep attempt count across the immediate settle window so
                    // crash loops after >600ms still hit max_restart_attempts.
                    self.watchdog
                        .mark_restarted(&node.id, std::time::Instant::now());
                    state.journal(
                        node,
                        EventKind::WatchdogRestarted,
                        EventSeverity::Warning,
                        format!("watchdog attempt {}: {message}", attempt.attempt),
                    );
                }
                Err(error) => {
                    let failure = format!("watchdog attempt {} failed: {error}", attempt.attempt);
                    state.journal(
                        node,
                        EventKind::NodeStartFailed,
                        EventSeverity::Critical,
                        failure.clone(),
                    );
                    // `due_restarts` consumes the pending timestamp. Without a
                    // fresh failure record, max_restart_attempts was effectively
                    // always one no matter what Settings said.
                    self.schedule_restart(state, node, &failure);
                }
            }
        }
    }
}
