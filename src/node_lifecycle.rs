//! Node lifecycle orchestration: the shared core that wires config export,
//! process supervision, and status persistence into one operation usable by both
//! the GUI shell and a headless CLI.
//!
//! Previously this pipeline (export managed config -> supervisor.start/restart ->
//! `repository.update_node_status`) was duplicated three times inside `src/app/`
//! (`node_lifecycle_flow/runtime/{start,restart}.rs` and
//! `managed_config_flow/config_actions/restart.rs`). Each copy re-implemented the
//! failure -> `update_node_status(Error)` path, and none existed in core — so the
//! "extract core, support dual mode" goal was unmet for the single most important
//! operation.
//!
//! This module is the one source of truth. It knows nothing about UI shells, notices,
//! or event journals — those are presentation concerns that each frontend maps the
//! [`NodeLaunchOutcome`] to. The readiness evaluation stays a caller
//! responsibility (it returns a rich report the frontend may surface), so a future
//! CLI `--node-start` and the GUI use the identical launch path.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::{
    catalog::PluginState,
    config::ConfigExporter,
    core::node_signer::prepare_node_signer_launch,
    launch::LaunchPlan,
    repository::Repository,
    signing::SignerRegistry,
    supervisor::{PidStop, ProcessStart, ProcessSupervisor, LAUNCH_SETTLE_WINDOW},
    types::{NodeConfig, NodeStatus},
};

/// Whether to start a fresh process or restart a running one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchAction {
    /// Spawn the node process fresh (it is not currently running).
    Start,
    /// Stop then start again (used for restart and managed-config-apply).
    Restart,
}

/// The outcome of executing a node launch or restart. The core persists status on
/// every path (success -> `Running` + pid; failure -> `Error`), so the frontend
/// only needs to map the outcome to its own notice/event presentation.
#[derive(Debug, Clone)]
pub enum NodeLaunchOutcome {
    /// The process launched and its `Running` status + pid were persisted.
    Started {
        pid: u32,
        log_path: PathBuf,
        replaced_unmanaged: bool,
    },
    /// A step failed. When the failure happened at supervision time, the node's
    /// status has already been persisted as `Error`; for an export failure the
    /// prior status is left untouched.
    Failed { message: String },
}

/// Immutable inputs for one launch attempt. Grouping them makes the lifecycle
/// boundary explicit while the repository and supervisor remain shared
/// orchestration services.
#[derive(Debug)]
pub struct NodeLaunchRequest<'a> {
    pub signer_registry: Option<&'a SignerRegistry>,
    pub node: &'a NodeConfig,
    pub plan: &'a LaunchPlan,
    pub log_path: PathBuf,
    pub action: LaunchAction,
    pub managed_config: Option<ManagedConfig<'a>>,
}

/// Executes the shared launch/restart pipeline: optionally exports the managed
/// config, runs (or restarts) the supervised process, and persists the resulting
/// status. Returns a [`NodeLaunchOutcome`] the caller maps to notices/events.
///
/// `managed_config_path`, when `Some`, is written via [`ConfigExporter`] before
/// supervision; `None` means the node uses runtime args only and there is nothing
/// to export (e.g. a restart that already has its config on disk).
pub fn execute_node_launch(
    repository: &Repository,
    supervisor: &mut ProcessSupervisor,
    request: NodeLaunchRequest<'_>,
) -> NodeLaunchOutcome {
    let NodeLaunchRequest {
        signer_registry,
        node,
        plan,
        log_path,
        action,
        managed_config,
    } = request;
    if action == LaunchAction::Start && (node.status.is_active() || node.pid.is_some()) {
        return NodeLaunchOutcome::Failed {
            message: format!(
                "{} is active or still has a recorded process; stop and settle it before starting",
                node.name
            ),
        };
    }
    if action == LaunchAction::Restart
        && (!node.status.is_running() || (node.pid.is_none() && !supervisor.is_managing(&node.id)))
    {
        return NodeLaunchOutcome::Failed {
            message: format!(
                "{} must have a running process controlled by a handle or recorded pid before restart",
                node.name
            ),
        };
    }

    let lab = match repository.lab_profile(&node.id) {
        Ok(profile) if profile.is_none() || managed_config.is_some() => profile,
        Ok(_) => {
            return NodeLaunchOutcome::Failed {
                message: "A lab requires managed configuration".into(),
            }
        }
        Err(error) => {
            return NodeLaunchOutcome::Failed {
                message: error.to_string(),
            }
        }
    };
    let signer_plugins = managed_config.as_ref().map_or_else(
        || repository.list_plugin_states(&node.id),
        |config| Ok(config.plugins.to_vec()),
    );
    let signer_plugins = match signer_plugins {
        Ok(plugins) => plugins,
        Err(error) => {
            return NodeLaunchOutcome::Failed {
                message: format!("failed to read {} plugin state: {error}", node.name),
            }
        }
    };
    // One typed decision drives config and process startup. A missing profile,
    // incompatible runtime, wrong network/key, or misplaced plugin fails here
    // before the launch lease is claimed.
    let signer_launch = match prepare_node_signer_launch(
        repository,
        signer_registry,
        node,
        &signer_plugins,
        &plan.working_dir,
    ) {
        Ok(launch) => launch,
        Err(error) => {
            return NodeLaunchOutcome::Failed {
                message: error.to_string(),
            }
        }
    };

    let native = signer_launch.neo_rs_unlock().zip(signer_launch.role());
    if let Some((unlock, _)) = native {
        if let Err(error) = unlock.validate_plan(
            repository,
            node,
            plan,
            managed_config.as_ref().map(|m| m.path),
        ) {
            return NodeLaunchOutcome::Failed {
                message: error.to_string(),
            };
        }
    }

    // `Starting` is the operation lease shared by every controller. Keep the
    // old pid during a restart: if this process crashes while rendering config,
    // a later Stop can still reach the untouched old process.
    let claim_pid = node.pid;
    let claimed = repository.claim_node_launch(node);
    match claimed {
        Ok(true) => {}
        Ok(false) => {
            return NodeLaunchOutcome::Failed {
                message: format!(
                    "{} runtime state changed concurrently; reload it before launching",
                    node.name
                ),
            };
        }
        Err(error) => {
            return NodeLaunchOutcome::Failed {
                message: format!("failed to claim {} for launch: {error}", node.name),
            };
        }
    }

    if let Err(error) =
        crate::core::runtime_change::verify_binding(repository, node, &plan.binary_path)
    {
        let restore = restore_launch_claim(repository, node, claim_pid);
        return NodeLaunchOutcome::Failed {
            message: format!("{error}{restore}"),
        };
    }
    if let Err(error) = signer_launch.validate_claim(repository, node) {
        let restore = restore_launch_claim(repository, node, claim_pid);
        return NodeLaunchOutcome::Failed {
            message: format!("{error}{restore}"),
        };
    }

    if let Some(config) = managed_config {
        // Rendered for the duty and peers the workspace records, not as a bare
        // relay. A context-free render here silently overwrote the section an
        // operator had just applied, so the node started as a relay while the
        // workbench still showed its duty.
        let peers = match repository.load_node_peers(&node.id) {
            Ok(peers) => peers,
            Err(error) => {
                let restore = restore_launch_claim(repository, node, claim_pid);
                return NodeLaunchOutcome::Failed {
                    message: format!(
                        "failed to read {} configured peers: {error}{restore}",
                        node.name
                    ),
                };
            }
        };
        let generation = signer_launch.generation_context().with_peers(peers);
        if let Err(error) = ConfigExporter::write_node_config_to_path_with_context(
            config.path,
            node,
            config.plugins,
            lab.as_ref(),
            &generation,
        ) {
            let restore = restore_launch_claim(repository, node, claim_pid);
            return NodeLaunchOutcome::Failed {
                message: format!("{error}{restore}"),
            };
        }
    }

    // Configuration is known-good before a restart stops the healthy old
    // process. Failure to identify or stop it restores the original state.
    let replaced_unmanaged = if action == LaunchAction::Restart {
        match quiesce_before_restart(supervisor, node, &log_path) {
            Ok(replaced) => replaced,
            Err(error) => {
                let restore = restore_launch_claim(repository, node, claim_pid);
                return NodeLaunchOutcome::Failed {
                    message: format!("{error}{restore}"),
                };
            }
        }
    } else {
        false
    };

    // A concurrent Stop may have claimed the row while config was rendered or
    // the old process was quiesced. Revalidate the lease before spawning.
    let still_claimed = repository.transition_node_status(
        &node.id,
        NodeStatus::Starting,
        claim_pid,
        NodeStatus::Starting,
        claim_pid,
    );
    match still_claimed {
        Ok(true) => {}
        Ok(false) => {
            return NodeLaunchOutcome::Failed {
                message: format!(
                    "{} runtime state changed concurrently; reload it before launching",
                    node.name
                ),
            };
        }
        Err(error) => {
            return NodeLaunchOutcome::Failed {
                message: format!("failed to claim {} for launch: {error}", node.name),
            };
        }
    }

    let start = if let Some((unlock, _)) = native {
        // quiesce_before_restart only replaces an adopted PID. A child
        // supervised here still owns its wallet and RocksDB lock.
        if action == LaunchAction::Restart {
            if let Err(error) = supervisor.stop(&node.id) {
                let restore = restore_launch_claim(repository, node, claim_pid);
                return NodeLaunchOutcome::Failed {
                    message: format!("无法停止原 neo-rs 进程，已取消重启。{error}{restore}"),
                };
            }
        }
        supervisor.start_neo_rs(node, plan, &log_path, unlock)
    } else {
        match action {
            LaunchAction::Start => supervisor.start(node, plan, &log_path),
            LaunchAction::Restart => supervisor.restart(node, plan, &log_path),
        }
    };

    match start {
        Ok(ProcessStart { pid, log_path }) => {
            if let Some((_, role)) = native {
                if let Err(error) = supervisor.confirm_neo_rs_signing(&node.id, role) {
                    let cleanup =
                        cleanup_uncommitted_start(repository, supervisor, node, claim_pid, pid);
                    return NodeLaunchOutcome::Failed {
                        message: format!("{error} {cleanup}"),
                    };
                }
            }
            // `spawn` returning only proves the kernel accepted the executable.
            // Watch the process long enough to notice one that dies of its own
            // arguments, so the row never says Running for something that is
            // already gone and the operator gets the runtime's own reason
            // instead of a pid to go hunting for.
            if let Some(reason) = supervisor
                .confirm_startup(&node.id, LAUNCH_SETTLE_WINDOW)
                .failure_summary(&node.name)
            {
                let message = match repository.transition_node_status(
                    &node.id,
                    NodeStatus::Starting,
                    claim_pid,
                    NodeStatus::Error,
                    None,
                ) {
                    Ok(_) => reason,
                    Err(error) => format!(
                        "{reason}; the workspace could not record that the failed start is over ({error:#}), so the row may still say it is starting"
                    ),
                };
                return NodeLaunchOutcome::Failed { message };
            }
            let persisted = repository.transition_node_status(
                &node.id,
                NodeStatus::Starting,
                claim_pid,
                NodeStatus::Running,
                Some(pid),
            );
            if !matches!(persisted, Ok(true)) {
                let cleanup =
                    cleanup_uncommitted_start(repository, supervisor, node, claim_pid, pid);
                let persistence = match persisted {
                    Ok(false) => "runtime state changed concurrently".to_string(),
                    Err(error) => error.to_string(),
                    Ok(true) => unreachable!(),
                };
                return NodeLaunchOutcome::Failed {
                    message: format!(
                        "failed to persist {} as running: {persistence}; {cleanup}",
                        node.name
                    ),
                };
            }
            // Committing the row can block on another writer. Recheck the
            // child after that wait and only correct the row for this PID.
            if let Some(reason) = supervisor
                .confirm_startup(&node.id, std::time::Duration::ZERO)
                .failure_summary(&node.name)
            {
                let message = match repository.transition_node_status(
                    &node.id,
                    NodeStatus::Running,
                    Some(pid),
                    NodeStatus::Error,
                    None,
                ) {
                    Ok(_) => reason,
                    Err(error) => format!(
                        "{reason}; the workspace could not record that the process is gone ({error:#}), so the row may still say it is running with pid {pid}"
                    ),
                };
                return NodeLaunchOutcome::Failed { message };
            }
            NodeLaunchOutcome::Started {
                pid,
                log_path,
                replaced_unmanaged,
            }
        }
        Err(error) => {
            // Do not overwrite a concurrent Stop. When a managed restart failed
            // while stopping its old child, retain the old pid so the operator
            // still has a durable handle for a retry.
            let retained_pid = supervisor
                .is_managing(&node.id)
                .then_some(node.pid)
                .flatten();
            let message = match repository.transition_node_status(
                &node.id,
                NodeStatus::Starting,
                claim_pid,
                NodeStatus::Error,
                retained_pid,
            ) {
                Ok(_) => error.to_string(),
                Err(write_error) => format!(
                    "{error}; the workspace could not record the failed start ({write_error:#}), so the row may still say it is starting"
                ),
            };
            NodeLaunchOutcome::Failed { message }
        }
    }
}

pub fn quiesce_before_restart(
    supervisor: &mut ProcessSupervisor,
    node: &NodeConfig,
    log_path: impl AsRef<Path>,
) -> Result<bool> {
    if supervisor.is_managing(&node.id) {
        // `restart` will stop and replace it through the handle it owns.
        return Ok(false);
    }
    if node.pid.is_none() {
        return Ok(false);
    }
    match supervisor.stop_recorded_pid(node, log_path) {
        PidStop::Stopped(_) => Ok(true),
        PidStop::AlreadyGone => Ok(false),
        PidStop::PidReused => anyhow::bail!(
            "pid {} belongs to another process; refusing to restart {} on top of it",
            node.pid.unwrap_or_default(),
            node.name
        ),
        PidStop::Failed { message, .. } => {
            anyhow::bail!("could not quiesce {} before restart: {message}", node.name)
        }
    }
}

/// Persist a stop request before touching the process, keep its pid as the
/// recovery handle while termination is in flight, and clear that pid only
/// after the process is confirmed gone. CLI and Web both use this protocol so
/// the watchdog observes the same durable stop intent.
pub fn stop_node_runtime(
    repository: &Repository,
    supervisor: &mut ProcessSupervisor,
    node: &NodeConfig,
    log_path: impl AsRef<Path>,
) -> Result<PidStop> {
    let target = claim_stop_intent(repository, &node.id)?;
    let outcome = match supervisor.stop(&target.id) {
        Ok(Some(stop)) => PidStop::Stopped(stop),
        Ok(None) => supervisor.stop_recorded_pid(&target, log_path),
        Err(error) => {
            restore_after_failed_stop(repository, &target)?;
            return Err(error).context("failed to stop the supervised process");
        }
    };

    match outcome {
        PidStop::Stopped(_) | PidStop::AlreadyGone => {
            settle_stopped_node(repository, &target)?;
        }
        PidStop::PidReused | PidStop::Failed { .. } => {
            restore_after_failed_stop(repository, &target)?;
        }
    }
    Ok(outcome)
}

/// Reserve exactly the process that passed staging. On a timeout keep the
/// child handle for the normal reaper and leave the original binding intact.
pub(crate) fn stop_for_upgrade(
    repository: &Repository,
    supervisor: &mut ProcessSupervisor,
    node: &NodeConfig,
) -> Result<crate::supervisor::ProcessStop> {
    anyhow::ensure!(
        node.status.is_running()
            && node.pid.is_some()
            && load_node(repository, &node.id)? == *node
            && repository.transition_node_status(
                &node.id,
                node.status,
                node.pid,
                NodeStatus::Stopped,
                node.pid
            )?,
        "Node changed before maintenance."
    );
    let exit = match supervisor.stop_for_upgrade(node) {
        Ok(exit) => exit,
        Err(error) => {
            restore_after_failed_stop(repository, node)?;
            return Err(error);
        }
    };
    settle_stopped_node(repository, node)?;
    Ok(exit)
}

fn claim_stop_intent(repository: &Repository, node_id: &str) -> Result<NodeConfig> {
    for _ in 0..3 {
        let current = load_node(repository, node_id)?;
        if repository.transition_node_status(
            node_id,
            current.status,
            current.pid,
            NodeStatus::Stopped,
            current.pid,
        )? {
            return Ok(current);
        }
    }
    anyhow::bail!("node {node_id} runtime state kept changing; stop was not attempted")
}

fn settle_stopped_node(repository: &Repository, node: &NodeConfig) -> Result<()> {
    if repository.transition_node_status(
        &node.id,
        NodeStatus::Stopped,
        node.pid,
        NodeStatus::Stopped,
        None,
    )? {
        return Ok(());
    }
    let current = load_node(repository, &node.id)?;
    if current.status == NodeStatus::Stopped && current.pid.is_none() {
        return Ok(());
    }
    anyhow::bail!(
        "{} stopped, but its runtime state changed before the pid could be settled",
        node.name
    )
}

fn restore_after_failed_stop(repository: &Repository, node: &NodeConfig) -> Result<()> {
    if repository.transition_node_status(
        &node.id,
        NodeStatus::Stopped,
        node.pid,
        node.status,
        node.pid,
    )? {
        return Ok(());
    }
    anyhow::bail!(
        "stop of {} failed and its concurrently changed runtime state was left untouched",
        node.name
    )
}

fn load_node(repository: &Repository, node_id: &str) -> Result<NodeConfig> {
    repository
        .list_nodes()?
        .into_iter()
        .find(|node| node.id == node_id)
        .with_context(|| format!("node {node_id} was not found"))
}

fn cleanup_uncommitted_start(
    repository: &Repository,
    supervisor: &mut ProcessSupervisor,
    node: &NodeConfig,
    claim_pid: Option<u32>,
    pid: u32,
) -> String {
    match supervisor.stop(&node.id) {
        Ok(Some(_)) => match repository.transition_node_status(
            &node.id,
            NodeStatus::Starting,
            claim_pid,
            NodeStatus::Error,
            None,
        ) {
            Ok(_) => "已停止此次启动的进程。".to_string(),
            Err(error) => format!(
                "已停止此次启动的进程，但未能把状态记录为错误（{error:#}），该节点可能仍显示启动中。"
            ),
        },
        Ok(None) => {
            let note = preserve_unsettled_pid(repository, node, claim_pid, pid);
            format!("no process handle remained for pid {pid}{note}")
        }
        Err(error) => {
            let note = preserve_unsettled_pid(repository, node, claim_pid, pid);
            format!("cleanup of pid {pid} failed: {error}{note}")
        }
    }
}

fn preserve_unsettled_pid(
    repository: &Repository,
    node: &NodeConfig,
    claim_pid: Option<u32>,
    pid: u32,
) -> String {
    // A concurrent Stop may have won between spawn and persistence. Never
    // overwrite that durable intent; the retained supervisor handle is still
    // reachable by the waiting Web stop (or by this supervisor's Drop in CLI).
    match repository.transition_node_status(
        &node.id,
        NodeStatus::Starting,
        claim_pid,
        NodeStatus::Error,
        Some(pid),
    ) {
        Ok(_) => String::new(),
        Err(error) => format!(
            "; the workspace could not record the failed start ({error:#}), so the row may still say it is starting with pid {pid}"
        ),
    }
}

/// Put the row back the way it was before the claim, or say that the write
/// failed: a launch that gives up while the row still says `Starting` leaves
/// an operator with a lease nothing will release.
fn restore_launch_claim(
    repository: &Repository,
    node: &NodeConfig,
    claim_pid: Option<u32>,
) -> String {
    match repository.transition_node_status(
        &node.id,
        NodeStatus::Starting,
        claim_pid,
        node.status,
        node.pid,
    ) {
        Ok(_) => String::new(),
        Err(error) => format!(
            "; the workspace could not restore the previous status ({error:#}), so the row may still say it is starting"
        ),
    }
}

/// The managed config to write before launching, with the plugins needed to
/// render it. Passed as a struct so the export step and its inputs stay together
/// at the call site.
#[derive(Debug, Clone, Copy)]
pub struct ManagedConfig<'a> {
    pub path: &'a Path,
    pub plugins: &'a [PluginState],
}

#[cfg(test)]
#[path = "../tests/unit/node_lifecycle/tests.rs"]
mod tests;
