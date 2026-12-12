use std::{
    io::{Read, Seek, SeekFrom},
    path::Path,
    time::{Duration, Instant},
};

use crate::{core::node_signer::NeoRsUnlock, roles::NodeRole};
use anyhow::{Context, Result};

use crate::{launch::LaunchPlan, types::NodeConfig};

use super::{reap::reap_finished_children, spawn::spawn_managed_child, ProcessSupervisor};
use crate::supervisor::{
    termination::{stop_by_pid, stop_child},
    LaunchConfirmation, ManagedProcessSpec, PidStop, ProcessExit, ProcessStart, ProcessStop,
};

/// How long a freshly spawned process is watched before its launch counts as
/// successful.
///
/// This is not a readiness or health window — a Neo node takes minutes to sync
/// and must not be waited on here. It is only long enough to catch a process
/// that dies of its own arguments: a rejected flag, an unparseable config, a
/// port already bound. Those all fail within a few tens of milliseconds, and
/// the cost of looking is one barely perceptible pause on the launch button.
pub const LAUNCH_SETTLE_WINDOW: Duration = Duration::from_millis(600);

/// How often the window is sampled. `try_wait` is a `waitpid(WNOHANG)`, so this
/// is cheap enough to ask often and still return the instant a child dies.
const LAUNCH_SETTLE_POLL: Duration = Duration::from_millis(25);

/// How much of the child's own output a failure report quotes.
const STARTUP_OUTPUT_BUDGET: usize = 8 * 1024;

/// How many of its last lines are worth showing.
const STARTUP_OUTPUT_LINES: usize = 6;

impl ProcessSupervisor {
    /// Watch a just-started process for [`LAUNCH_SETTLE_WINDOW`] and report
    /// whether it survived its own startup.
    ///
    /// Returns as soon as the child exits, so a healthy launch pays the full
    /// window and a broken one is reported immediately.
    ///
    /// A process this supervisor holds no handle for — one started by another
    /// process, or already reaped — cannot be judged here and is reported as
    /// surviving. Inventing a failure for a node we cannot see would be worse
    /// than the silence it replaces.
    pub fn confirm_startup(&mut self, process_id: &str, window: Duration) -> LaunchConfirmation {
        let deadline = Instant::now() + window;
        loop {
            // A descheduled caller may resume well past the deadline.
            // Never return a liveness result measured before the deadline.
            let finished_window = Instant::now() >= deadline;
            let Some(managed) = self.children.get_mut(process_id) else {
                return LaunchConfirmation::Survived;
            };
            match managed.try_wait(process_id) {
                Ok(Some(status)) => {
                    let output = read_startup_output(
                        managed.log_path(),
                        managed.output_offset(),
                        managed.pid(),
                    );
                    self.children.remove(process_id);
                    return LaunchConfirmation::ExitedDuringStartup {
                        exit_code: status.code(),
                        output,
                    };
                }
                // Still running, or the handle cannot be inspected. Neither is
                // evidence of failure.
                Ok(None) => {}
                Err(_) => return LaunchConfirmation::Survived,
            }
            if finished_window {
                return LaunchConfirmation::Survived;
            }
            std::thread::sleep(
                LAUNCH_SETTLE_POLL.min(deadline.saturating_duration_since(Instant::now())),
            );
        }
    }

    pub fn start(
        &mut self,
        node: &NodeConfig,
        plan: &LaunchPlan,
        log_path: impl AsRef<Path>,
    ) -> Result<ProcessStart> {
        ensure_node_runtime_bound(node)?;
        let spec = ManagedProcessSpec::for_node(node, plan);
        self.start_process(&spec, log_path)
    }

    pub fn start_process(
        &mut self,
        spec: &ManagedProcessSpec,
        log_path: impl AsRef<Path>,
    ) -> Result<ProcessStart> {
        self.start_process_inner(spec, log_path, None)
    }

    pub(crate) fn start_neo_rs(
        &mut self,
        node: &NodeConfig,
        plan: &LaunchPlan,
        log_path: &Path,
        unlock: &NeoRsUnlock,
    ) -> Result<ProcessStart> {
        ensure_node_runtime_bound(node)?;
        self.start_process_inner(
            &ManagedProcessSpec::for_node(node, plan),
            log_path,
            Some(unlock),
        )
    }

    /// A running process alone cannot confirm that the wallet and service opened.
    pub(crate) fn confirm_neo_rs_signing(&mut self, id: &str, role: NodeRole) -> Result<()> {
        let managed = self.children.get_mut(id).context("neo-rs 进程句柄丢失。")?;
        let mut file = std::fs::File::open(managed.log_path())?;
        file.seek(SeekFrom::Start(managed.output_offset()))?;
        let mut output = Vec::new();
        let mut evidence = crate::logs::neo_rs::ServiceEvidence::default();
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            let exited = managed.try_wait(id)?.is_some();
            const LIMIT: usize = 256 * 1024;
            let before = output.len();
            file.by_ref()
                .take((LIMIT - output.len()) as u64)
                .read_to_end(&mut output)?;
            if before != output.len() {
                let log = String::from_utf8_lossy(&output);
                evidence = crate::logs::neo_rs::ServiceEvidence::read(log.lines());
            }
            if let Some(message) = evidence.failure {
                anyhow::bail!("{message}")
            }
            anyhow::ensure!(
                !exited,
                "neo-rs 在确认签名服务前退出，请检查节点日志、钱包和 RocksDB 支持。"
            );
            if evidence.ready(role) {
                return Ok(());
            }
            anyhow::ensure!(
                output.len() < LIMIT && Instant::now() < deadline,
                "未能从本次启动日志确认 neo-rs 钱包与签名服务已就绪，已中止启动。"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn start_process_inner(
        &mut self,
        spec: &ManagedProcessSpec,
        log_path: impl AsRef<Path>,
        unlock: Option<&NeoRsUnlock>,
    ) -> Result<ProcessStart> {
        if let Some(start) = self.reuse_running_child(spec)? {
            anyhow::ensure!(unlock.is_none(), "请先停止已有进程再启动 neo-rs 签名服务。");
            return Ok(start);
        }

        let log_path = log_path.as_ref().to_path_buf();
        let (managed, start) = spawn_managed_child(spec, log_path, unlock)?;
        self.children.insert(spec.id.clone(), managed);
        // A managed (re)launch invalidates any observation carried over from a
        // previous generation of this node, including PID reuse: the collector
        // keeps its byte offset but must not republish a stale sync sample from
        // before this launch. The epoch bump gates that.
        self.observations().invalidate(&spec.id);
        Ok(start)
    }

    pub fn stop(&mut self, node_id: &str) -> Result<Option<ProcessStop>> {
        self.stop_process(node_id)
    }

    pub fn stop_process(&mut self, process_id: &str) -> Result<Option<ProcessStop>> {
        self.stop_with_policy(process_id, true)
    }

    /// Automation must never fall back to a recycled PID or force termination
    /// of a process that may still be flushing chain data.
    pub(crate) fn stop_for_upgrade(&mut self, node: &NodeConfig) -> Result<ProcessStop> {
        let managed = self
            .children
            .get_mut(&node.id)
            .context("Automatic maintenance requires a process owned by this supervisor.")?;
        anyhow::ensure!(
            node.pid == Some(managed.pid()) && managed.is_running(&node.id)?,
            "Running process changed before maintenance."
        );
        anyhow::ensure!(
            !self.stop_grace_period.is_zero(),
            "Automatic maintenance requires a graceful shutdown window."
        );
        self.stop_with_policy(&node.id, false)?
            .context("Managed process is no longer available.")
    }

    fn stop_with_policy(
        &mut self,
        process_id: &str,
        allow_force: bool,
    ) -> Result<Option<ProcessStop>> {
        if let Some(mut managed) = self.children.remove(process_id) {
            let log_path = managed.log_path().clone();
            let stop = stop_child(
                process_id,
                managed.child_mut(),
                log_path,
                self.stop_grace_period,
                allow_force,
            );
            return match stop {
                Ok(stop) => Ok(Some(stop)),
                Err(error) => {
                    // A failed termination is not ownership transfer. Retain
                    // the handle so a retry, reaper, or Drop can still reach
                    // the process instead of silently orphaning it.
                    self.children.insert(process_id.to_string(), managed);
                    Err(error)
                }
            };
        }
        Ok(None)
    }

    /// Stop a node this supervisor never spawned, from the pid the workspace
    /// recorded for it.
    ///
    /// [`Self::stop_process`] correctly reports `None` when there is no handle,
    /// and `None` there means "not mine to stop" — not "stopped". A server
    /// restart or a `--node-start` from another process leaves exactly this
    /// state: a node running with no `Child` anywhere here.
    pub fn stop_recorded_pid(&self, node: &NodeConfig, log_path: impl AsRef<Path>) -> PidStop {
        stop_by_pid(
            node,
            log_path.as_ref().to_path_buf(),
            self.stop_grace_period,
        )
    }

    pub fn restart(
        &mut self,
        node: &NodeConfig,
        plan: &LaunchPlan,
        log_path: impl AsRef<Path>,
    ) -> Result<ProcessStart> {
        ensure_node_runtime_bound(node)?;
        let spec = ManagedProcessSpec::for_node(node, plan);
        self.restart_process(&spec, log_path)
    }

    pub fn restart_process(
        &mut self,
        spec: &ManagedProcessSpec,
        log_path: impl AsRef<Path>,
    ) -> Result<ProcessStart> {
        let _ = self.stop_process(&spec.id)?;
        self.start_process(spec, log_path)
    }

    pub fn reap_finished(&mut self) -> Result<Vec<ProcessExit>> {
        reap_finished_children(&mut self.children)
    }

    fn reuse_running_child(&mut self, spec: &ManagedProcessSpec) -> Result<Option<ProcessStart>> {
        if let Some(managed) = self.children.get_mut(&spec.id) {
            if managed.is_running(&spec.label)? {
                return Ok(Some(managed.to_start()));
            }
            self.children.remove(&spec.id);
        }
        Ok(None)
    }
}

/// Read what the child itself wrote, starting past NeoNexus's launch header.
///
/// Best effort by design: this runs while reporting a failure that has already
/// happened, so an unreadable log degrades to an empty quote rather than
/// replacing the real reason with an IO error.
///
/// The launch header ends before the child exists, but the `pid:` line is
/// appended after the spawn — so it lands inside the quoted region, either
/// ahead of the child's output or behind it depending on who won the race.
/// Only the exact current PID record is NeoNexus bookkeeping and is dropped;
/// other `pid:` lines may be the child's own diagnostic output.
fn read_startup_output(log_path: &Path, offset: u64, child_pid: u32) -> String {
    let Ok(mut file) = std::fs::File::open(log_path) else {
        return String::new();
    };
    // The error usually follows the configuration dump. Read from the end
    // without including a previous launch, and discard a cut first line.
    let end = file.metadata().map_or(offset, |meta| meta.len());
    let start = offset.max(end.saturating_sub(STARTUP_OUTPUT_BUDGET as u64 + 1));
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buffer = Vec::new();
    if file
        .take(STARTUP_OUTPUT_BUDGET as u64 + 1)
        .read_to_end(&mut buffer)
        .is_err()
    {
        return String::new();
    }
    let text = String::from_utf8_lossy(&buffer);
    let launch_pid_line = format!("pid: {child_pid}");
    let lines: Vec<&str> = text
        .lines()
        .skip(usize::from(start > offset))
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty() && *line != launch_pid_line)
        .collect();
    let tail = lines.len().saturating_sub(STARTUP_OUTPUT_LINES);
    crate::redaction::redact_sensitive_text(&lines[tail..].join("; "))
}

fn ensure_node_runtime_bound(node: &NodeConfig) -> Result<()> {
    if node.binary_path.as_os_str().is_empty() {
        anyhow::bail!(
            "node {} has no trusted local runtime; rebind it before launch",
            node.name
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../tests/unit/supervisor/lifecycle/tests.rs"]
mod tests;
