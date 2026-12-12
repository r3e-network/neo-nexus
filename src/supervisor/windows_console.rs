//! A Ctrl+C event targets the entire attached console on Windows. Only the
//! short-lived helper joins a managed child's private console. The workbench
//! keeps its original console, handlers, standard handles and other workers.
use anyhow::{ensure, Context, Result};
use std::{
    os::windows::process::CommandExt,
    path::PathBuf,
    process::{self, Child, Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{
    Console::{
        AttachConsole, FreeConsole, GenerateConsoleCtrlEvent, GetConsoleProcessList,
        SetConsoleCtrlHandler, CTRL_C_EVENT,
    },
    Threading::CREATE_NO_WINDOW,
};

static HELPER: OnceLock<PathBuf> = OnceLock::new();
const MODE: &str = "--internal-node-console-interrupt";
const TARGET: &str = "NEONEXUS_CONSOLE_CHILD";

/// The CLI registers its own executable. Embedders without a registered
/// helper keep the previous stop behavior.
pub fn configure_console_shutdown(exe: PathBuf) {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(MODE)) {
        let ok = std::env::var(TARGET)
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .is_some_and(signal_sibling);
        process::exit(if ok { 0 } else { 1 });
    }
    let _ = HELPER.set(exe);
}

fn signal_sibling(target: u32) -> bool {
    let me = process::id();
    if target == 0 || target == u32::MAX || target == me {
        return false;
    }
    let pids = [sysinfo::Pid::from_u32(me), sysinfo::Pid::from_u32(target)];
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&pids),
        true,
        sysinfo::ProcessRefreshKind::nothing(),
    );
    let parent = |pid| system.process(pid).and_then(|p| p.parent());
    if parent(pids[0]).is_none() || parent(pids[0]) != parent(pids[1]) {
        return false;
    }
    let mut members = [0u32; 2];
    // SAFETY: this single-use process exits immediately. The caller holds
    // the original Child handle throughout. No pointer outlives the call,
    // and the membership buffer has exactly the advertised capacity.
    unsafe {
        FreeConsole();
        if AttachConsole(target) == 0 || SetConsoleCtrlHandler(None, 1) == 0 {
            return false;
        }
        GetConsoleProcessList(members.as_mut_ptr(), members.len() as u32) == 2
            && members.contains(&me)
            && members.contains(&target)
            && GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0) != 0
    }
}

pub(super) fn interrupt_child(child: &mut Child) -> Result<()> {
    let exe = HELPER.get().context("no console helper configured")?;
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    let mut command = Command::new(exe);
    crate::child_environment::scrub_control_plane_environment(&mut command);
    let mut helper = command
        .arg(MODE)
        .env(TARGET, child.id().to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(status) = helper.try_wait()? {
            ensure!(status.success(), "private node console unavailable");
            return Ok(());
        }
        if Instant::now() >= until {
            let _ = helper.kill();
            let _ = helper.wait();
            anyhow::bail!("console helper timed out");
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}
