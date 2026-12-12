use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

use anyhow::{Context, Result};

use super::child::ManagedChild;
use crate::{
    child_environment::scrub_control_plane_environment,
    supervisor::{
        logging::{append_pid, open_launch_log},
        ManagedProcessSpec, ProcessStart,
    },
};

pub(super) fn spawn_managed_child(
    spec: &ManagedProcessSpec,
    log_path: PathBuf,
    unlock: Option<&crate::core::node_signer::NeoRsUnlock>,
) -> Result<(ManagedChild, ProcessStart)> {
    let mut log_file = open_launch_log(spec, &log_path)?;
    let stdout_log = log_file
        .try_clone()
        .with_context(|| format!("failed to clone process log {}", log_path.display()))?;
    let stderr_log = log_file
        .try_clone()
        .with_context(|| format!("failed to clone process log {}", log_path.display()))?;
    let mut command = Command::new(&spec.binary_path);
    command
        .args(&spec.args)
        .current_dir(&spec.working_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_log))
        .stderr(Stdio::from(stderr_log));
    scrub_control_plane_environment(&mut command);
    if let Some(unlock) = unlock {
        unlock.configure(&mut command);
    }
    if spec.id.starts_with("neofs:") {
        crate::neofs::scrub_overrides(&mut command);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Separate invisible console so stopping a single node never sends a
        // Ctrl+C event to the workbench or to the other managed nodes.
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    // The boundary between NeoNexus's launch header and the child's own output
    // has to be measured while the child cannot have written yet. Measuring
    // after the spawn loses the race against a child that dies instantly: by
    // the time the length is taken, the child's first line is already in the
    // file, the boundary lands past it, and the failure report would claim a
    // process that did print its reason "wrote nothing to its log".
    let output_offset = log_file.metadata()?.len();
    let mut child = command
        .spawn()
        .with_context(|| format!("failed to start {}", spec.binary_path.display()))?;
    let pid = child.id();
    if let Err(error) = append_pid(&mut log_file, &log_path, pid) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }

    Ok((
        ManagedChild::new(
            child,
            log_path.clone(),
            spec.id.clone(),
            output_offset,
            spawned_at_unix(),
        ),
        ProcessStart { pid, log_path },
    ))
}

/// When a child was spawned, in unix seconds.
///
/// A clock that cannot be read gives 0, which the health layer reads as an
/// implausibly long uptime and therefore as "no startup grace" — the safe
/// direction, since it reports a silent node rather than excusing it.
fn spawned_at_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}
