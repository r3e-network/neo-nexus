use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};

use crate::{
    argv::format_command,
    child_environment::scrub_control_plane_environment,
    redaction::{redact_sensitive_args, redact_sensitive_text},
};

use super::RuntimeSmokeAttempt;

const OUTPUT_LIMIT_BYTES: u64 = 16 * 1024;

pub(super) fn run_attempt(
    command_path: &Path,
    args: &[String],
    timeout: Duration,
) -> Result<RuntimeSmokeAttempt> {
    run_in(command_path, args, timeout, None)
}

pub(super) fn run_in(
    command_path: &Path,
    args: &[String],
    timeout: Duration,
    working_dir: Option<&Path>,
) -> Result<RuntimeSmokeAttempt> {
    // Anonymous files disappear even on spawn or inspection errors. Keep
    // the capture bounded when reading, without blocking a verbose child.
    let stdout_file = tempfile::tempfile()?;
    let stderr_file = tempfile::tempfile()?;
    let started = Instant::now();
    let mut command = Command::new(command_path);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file.try_clone()?))
        .stderr(Stdio::from(stderr_file.try_clone()?));
    scrub_control_plane_environment(&mut command);
    if let Some(dir) = working_dir {
        command.current_dir(dir);
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("NEO_")
            {
                command.env_remove(name);
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .with_context(|| format!("failed to run {}", command_path.display()))?;

    let mut timed_out = false;
    let exit_code = loop {
        if let Some(status) = child
            .try_wait()
            .with_context(|| format!("failed to inspect {}", command_path.display()))?
        {
            break status.code();
        }

        if started.elapsed() >= timeout {
            timed_out = true;
            let _ = child.kill();
            let status = child
                .wait()
                .with_context(|| format!("failed to collect {}", command_path.display()))?;
            break status.code();
        }

        thread::sleep(Duration::from_millis(20));
    };

    let elapsed_ms = started.elapsed().as_millis();
    let stdout = redact_sensitive_text(&read_limited_text(stdout_file)?);
    let stderr = redact_sensitive_text(&read_limited_text(stderr_file)?);

    Ok(RuntimeSmokeAttempt {
        command_line: format_command(command_path, &redact_sensitive_args(args)),
        exit_code,
        timed_out,
        elapsed_ms,
        stdout,
        stderr,
    })
}

fn read_limited_text(mut file: File) -> Result<String> {
    file.rewind()?;
    let mut buffer = Vec::new();
    file.take(OUTPUT_LIMIT_BYTES).read_to_end(&mut buffer)?;
    Ok(String::from_utf8_lossy(&buffer).trim().to_string())
}
