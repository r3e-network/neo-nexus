use super::super::super::super::*;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

pub(super) fn executable_file_status(
    path: &Path,
    pass_message: String,
) -> (LaunchPackValidationStatus, String) {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (
                LaunchPackValidationStatus::Fail,
                format!("sidecar binary missing: {}", path.display()),
            );
        }
        Err(error) => {
            return (
                LaunchPackValidationStatus::Fail,
                format!(
                    "sidecar binary could not be inspected ({error}): {}",
                    path.display()
                ),
            );
        }
    };
    if !metadata.is_file() {
        return (
            LaunchPackValidationStatus::Fail,
            format!("sidecar binary is not a file: {}", path.display()),
        );
    }
    if !host_can_execute_file(&metadata) {
        return (
            LaunchPackValidationStatus::Fail,
            format!(
                "sidecar binary is not executable on this host: {}",
                path.display()
            ),
        );
    }
    (LaunchPackValidationStatus::Pass, pass_message)
}

#[cfg(unix)]
fn host_can_execute_file(metadata: &fs::Metadata) -> bool {
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn host_can_execute_file(_metadata: &fs::Metadata) -> bool {
    true
}
