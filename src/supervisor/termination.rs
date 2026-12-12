use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    process::{Child, ExitStatus},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

use crate::types::NodeConfig;

use super::{model::unix_timestamp, ProcessStop};

const STOP_POLL_INTERVAL: Duration = Duration::from_millis(25);

pub(super) fn stop_child(
    process_id: &str,
    child: &mut Child,
    log_path: PathBuf,
    grace_period: Duration,
    allow_force: bool,
) -> Result<ProcessStop> {
    let pid = child.id();
    #[cfg(windows)]
    let graceful_requested =
        !grace_period.is_zero() && super::windows_console::interrupt_child(child).is_ok();
    #[cfg(not(windows))]
    let graceful_requested = request_graceful_termination(pid).is_ok();
    // Waiting for an exit nobody requested just makes the operator watch a
    // timeout, and guarantees the "forced" label. Graceful shutdown is only
    // worth waiting for where a signal was actually delivered.
    let deadline = Instant::now() + grace_period;
    let exited = graceful_requested
        .then(|| wait_until_exit(child, deadline))
        .transpose()?
        .flatten();
    let (forced, status) = match exited {
        Some(status) => (false, status),
        None if !allow_force => anyhow::bail!(
            "No graceful exit confirmed. Upgrade cancelled without forcing termination."
        ),
        None => {
            child
                .kill()
                .with_context(|| format!("failed to force stop process {process_id}"))?;
            (
                true,
                child
                    .wait()
                    .with_context(|| format!("failed to wait for forced stop of {process_id}"))?,
            )
        }
    };

    let stop = ProcessStop {
        process_id: process_id.to_string(),
        pid,
        log_path,
        graceful: graceful_requested && !forced,
        forced,
        exit_code: status.code(),
    };
    append_stop_log(&stop, grace_period);
    Ok(stop)
}

fn wait_until_exit(child: &mut Child, deadline: Instant) -> Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child
            .try_wait()
            .context("failed to inspect stopping process")?
        {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(STOP_POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())));
    }
}

/// Coarser than the handle-based poll: each check consults the process table
/// rather than a handle we already own.
const UNMANAGED_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// What reaching a pid without a handle actually accomplished.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PidStop {
    /// The recorded process was signalled and is gone.
    Stopped(ProcessStop),
    /// Nothing runs under that pid; the recorded status is simply stale.
    AlreadyGone,
    /// Some other process owns the pid now. Nothing was signalled.
    PidReused,
    /// The recorded process was still ours, but termination could not be
    /// requested or its exit could not be confirmed before the deadline.
    Failed { pid: u32, message: String },
}

/// Stop a process this supervisor holds no handle for.
///
/// A node started by an earlier `--node-start`, or one still running after a
/// server restart, is recorded with a pid but has no `Child` anywhere in this
/// process. Marking such a row `Stopped` without killing anything would leave
/// the node running while the workbench said it was not.
///
/// The pid is only trusted after the process behind it is checked against the
/// binary the workspace recorded. Pids are reused, and signalling whatever
/// happens to hold the number now is far worse than refusing to act.
pub(super) fn stop_by_pid(node: &NodeConfig, log_path: PathBuf, grace_period: Duration) -> PidStop {
    let Some(pid) = node.pid else {
        return PidStop::AlreadyGone;
    };
    let mut system = sysinfo::System::new();
    let started_at = identify_recorded_process(&mut system, node).map(sysinfo::Process::start_time);
    let Some(started_at) = started_at else {
        if live_process(&mut system, pid).is_none() {
            return PidStop::AlreadyGone;
        }
        // Something answers to that pid, but it is not our node.
        return PidStop::PidReused;
    };

    let graceful_requested = request_graceful_termination(pid).is_ok();
    // As in `stop_child`: no signal sent means nothing to wait for.
    let deadline = Instant::now() + grace_period;
    while graceful_requested && original_process_is_live(&mut system, node, started_at) {
        if Instant::now() >= deadline {
            break;
        }
        thread::sleep(UNMANAGED_POLL_INTERVAL);
    }

    let forced = original_process_is_live(&mut system, node, started_at);
    if forced {
        let requested = identify_original_process(&mut system, node, started_at)
            .is_some_and(sysinfo::Process::kill);
        if !requested && original_process_is_live(&mut system, node, started_at) {
            return PidStop::Failed {
                pid,
                message: format!("the operating system refused to force stop pid {pid}"),
            };
        }
        // No handle to wait on, so the exit code is genuinely unknowable rather
        // than absent by accident; `append_stop_log` records it as a signal.
        let kill_deadline = Instant::now() + grace_period;
        while original_process_is_live(&mut system, node, started_at)
            && Instant::now() < kill_deadline
        {
            thread::sleep(UNMANAGED_POLL_INTERVAL);
        }
        if original_process_is_live(&mut system, node, started_at) {
            return PidStop::Failed {
                pid,
                message: format!(
                    "pid {pid} remained alive after a {} ms force-stop deadline",
                    grace_period.as_millis()
                ),
            };
        }
    }

    let stop = ProcessStop {
        process_id: node.id.clone(),
        pid,
        log_path,
        graceful: graceful_requested && !forced,
        forced,
        exit_code: None,
    };
    append_stop_log(&stop, grace_period);
    PidStop::Stopped(stop)
}

/// The live process behind the node's recorded pid, but only if it is the
/// binary the workspace says it should be.
fn identify_recorded_process<'a>(
    system: &'a mut sysinfo::System,
    node: &NodeConfig,
) -> Option<&'a sysinfo::Process> {
    let pid = node.pid?;
    let process = live_process(system, pid)?;
    process_matches_binary(process, &node.binary_path).then_some(process)
}

fn identify_original_process<'a>(
    system: &'a mut sysinfo::System,
    node: &NodeConfig,
    started_at: u64,
) -> Option<&'a sysinfo::Process> {
    identify_recorded_process(system, node).filter(|process| process.start_time() == started_at)
}

fn original_process_is_live(
    system: &mut sysinfo::System,
    node: &NodeConfig,
    started_at: u64,
) -> bool {
    identify_original_process(system, node, started_at).is_some()
}

/// Whether the process holding a node's pid is that node's runtime.
///
/// Known limitation: a runtime that is a `#!` script is launched by the kernel
/// through its interpreter, so the OS reports the interpreter as the executable
/// and this returns `false` — such a node reads as a recycled pid and cannot be
/// stopped by pid. Resolving it needs the process argv, which macOS does not
/// hand out here (`sysinfo::Process::cmd` comes back empty), so there is no
/// portable check to make. Point a node at the real binary, not at a wrapper.
fn process_matches_binary(process: &sysinfo::Process, binary_path: &Path) -> bool {
    if let Some(actual_path) = process.exe() {
        if let Some(matches) = executable_paths_match(actual_path, binary_path) {
            return matches;
        }
    }
    name_matches_binary(&process.name().to_string_lossy(), binary_path)
}

/// Compare executable paths whenever the operating system provides them. A
/// basename remains a compatibility fallback only when a full path cannot be
/// resolved; two known paths with the same basename are never treated as the
/// same process.
fn executable_paths_match(actual: &Path, expected: &Path) -> Option<bool> {
    if actual.as_os_str().is_empty() || expected.as_os_str().is_empty() {
        return None;
    }
    let actual_clean = strip_deleted_suffix(actual);
    match (
        std::fs::canonicalize(actual_clean.as_ref()),
        std::fs::canonicalize(expected),
    ) {
        (Ok(actual), Ok(expected)) => Some(paths_equal(&actual, &expected)),
        _ if actual_clean.is_absolute() && expected.is_absolute() => {
            Some(paths_equal(actual_clean.as_ref(), expected))
        }
        _ => None,
    }
}

fn strip_deleted_suffix(path: &Path) -> std::borrow::Cow<'_, Path> {
    if let Some(raw) = path.to_str() {
        if let Some(stripped) = raw.strip_suffix(" (deleted)") {
            return std::borrow::Cow::Owned(PathBuf::from(stripped));
        }
    }
    std::borrow::Cow::Borrowed(path)
}

#[cfg(windows)]
fn paths_equal(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .replace('/', "\\")
        .eq_ignore_ascii_case(&right.to_string_lossy().replace('/', "\\"))
}

#[cfg(not(windows))]
fn paths_equal(left: &Path, right: &Path) -> bool {
    left == right
}

/// Whether a name the OS reports is the executable at `binary_path`.
///
/// Comparison is by file stem, case-insensitively, tolerating the `.exe` the
/// Windows process list appends and the extension a recorded path may lack.
/// A path with no usable stem is refused: guessing at identity is exactly what
/// this check exists to avoid.
pub fn name_matches_binary(reported: &str, binary_path: &Path) -> bool {
    let Some(stem) = binary_path.file_stem().and_then(|stem| stem.to_str()) else {
        return false;
    };
    let reported = reported.trim().to_ascii_lowercase();
    let expected = stem.to_ascii_lowercase();
    reported == expected || reported == format!("{expected}.exe")
}

/// Whether the process recorded for `node` is still alive **and still ours**.
///
/// Three answers, because the difference matters to a caller deciding whether a
/// node is running: nothing at that pid, something at that pid that is a
/// different program (the pid was recycled), or the node itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedProcess {
    /// Nothing answers to the recorded pid.
    Gone,
    /// A process answers, but it is not the recorded binary.
    Reused,
    /// The recorded binary is alive.
    Alive,
}

/// Classify the pid recorded for `node` without assuming it is still ours.
pub fn recorded_process(node: &NodeConfig) -> RecordedProcess {
    let Some(pid) = node.pid else {
        return RecordedProcess::Gone;
    };
    let mut system = sysinfo::System::new();
    let Some(process) = live_process(&mut system, pid) else {
        return RecordedProcess::Gone;
    };
    if process_matches_binary(process, &node.binary_path) {
        RecordedProcess::Alive
    } else {
        RecordedProcess::Reused
    }
}

// sysinfo consumes the refreshed flag per requested PID when removing stale
// entries. A repeated PID can otherwise remove a live process on Windows.
#[cfg(windows)]
fn refresh_distinct_pids(system: &mut sysinfo::System, pids: impl Iterator<Item = u32>) {
    let mut targets = pids
        .filter(|&p| p != 0)
        .map(sysinfo::Pid::from_u32)
        .collect::<Vec<_>>();
    targets.sort_unstable();
    targets.dedup();
    if !targets.is_empty() {
        system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&targets), true);
    }
}

/// Classify all nodes with a recorded pid using a single process-table refresh.
pub fn recorded_processes(
    nodes: &[NodeConfig],
) -> std::collections::BTreeMap<String, RecordedProcess> {
    let mut verdicts = std::collections::BTreeMap::new();
    if !nodes.iter().any(|node| node.pid.is_some()) {
        return verdicts;
    }
    let mut system = sysinfo::System::new();
    #[cfg(windows)]
    refresh_distinct_pids(&mut system, nodes.iter().filter_map(|n| n.pid));
    #[cfg(not(windows))]
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    for node in nodes {
        let Some(pid) = node.pid.filter(|&pid| pid != 0) else {
            if node.pid == Some(0) {
                verdicts.insert(node.id.clone(), RecordedProcess::Gone);
            }
            continue;
        };
        let target = sysinfo::Pid::from_u32(pid);
        let verdict = match system
            .process(target)
            .filter(|process| process.status() != sysinfo::ProcessStatus::Zombie)
        {
            None => RecordedProcess::Gone,
            Some(process) if process_matches_binary(process, &node.binary_path) => {
                RecordedProcess::Alive
            }
            Some(_) => RecordedProcess::Reused,
        };
        verdicts.insert(node.id.clone(), verdict);
    }
    verdicts
}

#[cfg(unix)]
fn valid_unix_pid(pid: u32) -> Option<libc::pid_t> {
    if pid == 0 || pid > i32::MAX as u32 {
        return None;
    }
    Some(pid as libc::pid_t)
}

/// Whether any process currently answers to this pid.
///
/// `kill(pid, 0)` is the portable-by-convention probe on Unix: it performs the
/// permission and existence checks without delivering anything. `EPERM` still
/// means the process exists, just not for us to signal.
#[cfg(unix)]
pub fn process_is_live(pid: u32) -> bool {
    let Some(raw_pid) = valid_unix_pid(pid) else {
        return false;
    };
    let probe = unsafe { libc::kill(raw_pid, 0) };
    if probe == 0 {
        // `kill(pid, 0)` also succeeds for a zombie. A terminated, unreaped
        // child cannot serve the node and must count as gone to lifecycle
        // callers; sysinfo supplies that final status distinction.
        let mut system = sysinfo::System::new();
        return live_process(&mut system, pid).is_some();
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Windows has no `kill(2)`; ask the process list instead.
#[cfg(not(unix))]
pub fn process_is_live(pid: u32) -> bool {
    let mut system = sysinfo::System::new();
    live_process(&mut system, pid).is_some()
}

/// Which of `pids` are alive right now.
///
/// Batch process lookups in a single refresh. Windows supports PID filtering
/// even when the initial process cache is empty.
#[cfg(not(unix))]
pub fn live_pids(pids: &[u32]) -> std::collections::BTreeSet<u32> {
    let mut alive = std::collections::BTreeSet::new();
    if pids.is_empty() {
        return alive;
    }
    let mut system = sysinfo::System::new();
    #[cfg(windows)]
    refresh_distinct_pids(&mut system, pids.iter().copied());
    #[cfg(not(windows))]
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    for pid in pids {
        if *pid != 0 && system.process(sysinfo::Pid::from_u32(*pid)).is_some() {
            alive.insert(*pid);
        }
    }
    alive
}

/// Check live pids on Unix with at most one process-table refresh for zombie
/// filtering instead of scanning per pid.
#[cfg(unix)]
pub fn live_pids(pids: &[u32]) -> std::collections::BTreeSet<u32> {
    let mut alive = std::collections::BTreeSet::new();
    let mut needs_zombie_check = Vec::new();
    for &pid in pids {
        let Some(raw_pid) = valid_unix_pid(pid) else {
            continue;
        };
        let probe = unsafe { libc::kill(raw_pid, 0) };
        if probe == 0 {
            needs_zombie_check.push(pid);
        } else if std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) {
            alive.insert(pid);
        }
    }
    if !needs_zombie_check.is_empty() {
        let mut system = sysinfo::System::new();
        system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        for pid in needs_zombie_check {
            if system
                .process(sysinfo::Pid::from_u32(pid))
                .is_some_and(|p| p.status() != sysinfo::ProcessStatus::Zombie)
            {
                alive.insert(pid);
            }
        }
    }
    alive
}

fn live_process(system: &mut sysinfo::System, pid: u32) -> Option<&sysinfo::Process> {
    if pid == 0 {
        return None;
    }
    let target = sysinfo::Pid::from_u32(pid);
    system.refresh_processes(
        #[cfg(windows)]
        sysinfo::ProcessesToUpdate::Some(&[target]),
        // A scoped refresh looks only at processes this (fresh, empty) `System`
        // already knows, which finds nothing on macOS; scan the table.
        #[cfg(not(windows))]
        sysinfo::ProcessesToUpdate::All,
        // Without this, an exited pid would linger as a stale entry and the
        // loop above would wait out its grace period for nothing.
        true,
    );
    system
        .process(target)
        .filter(|process| process.status() != sysinfo::ProcessStatus::Zombie)
}

fn append_stop_log(stop: &ProcessStop, grace_period: Duration) {
    let Ok(mut log_file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&stop.log_path)
    else {
        return;
    };
    let mode = if stop.forced {
        "forced"
    } else if stop.graceful {
        "graceful"
    } else {
        "stopped"
    };
    let exit_code = stop
        .exit_code
        .map_or_else(|| "signal".to_string(), |code| code.to_string());
    let _ = writeln!(log_file, "\n== NeoNexus stop {} ==", unix_timestamp());
    let _ = writeln!(log_file, "process-id: {}", stop.process_id);
    let _ = writeln!(log_file, "pid: {}", stop.pid);
    let _ = writeln!(log_file, "stop-mode: {mode}");
    let _ = writeln!(log_file, "exit-code: {exit_code}");
    let _ = writeln!(log_file, "grace-period-ms: {}", grace_period.as_millis());
}

#[cfg(unix)]
fn request_graceful_termination(pid: u32) -> std::io::Result<()> {
    let Some(raw_pid) = valid_unix_pid(pid) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("refusing to signal invalid pid {pid}"),
        ));
    };
    let result = unsafe { libc::kill(raw_pid, libc::SIGTERM) };
    if result == 0 {
        Ok(())
    } else {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error)
        }
    }
}

#[cfg(not(unix))]
fn request_graceful_termination(_pid: u32) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "graceful process termination is not available on this platform",
    ))
}

#[cfg(test)]
#[path = "../../tests/unit/supervisor/termination/tests.rs"]
mod tests;
