use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::snapshots::sha256_file;

use super::{RuntimeSmokeBinaryEvidence, RuntimeSmokeBinaryEvidenceStatus};

pub(super) fn runtime_binary_evidence(
    command_path: &Path,
    node_args: &[String],
) -> RuntimeSmokeBinaryEvidence {
    let runtime_path = match runtime_target_path(command_path, node_args) {
        Ok(runtime_path) => runtime_path,
        Err((runtime_path, error)) => {
            let message = format!(
                "Runtime binary path {} could not be inspected ({error})",
                runtime_path.display()
            );
            return RuntimeSmokeBinaryEvidence {
                command_path: command_path.to_path_buf(),
                runtime_path,
                sha256: None,
                bytes: None,
                status: RuntimeSmokeBinaryEvidenceStatus::Unavailable,
                message,
            };
        }
    };
    match sha256_file(&runtime_path) {
        Ok((sha256, bytes)) => RuntimeSmokeBinaryEvidence {
            command_path: command_path.to_path_buf(),
            runtime_path,
            sha256: Some(sha256),
            bytes: Some(bytes),
            status: RuntimeSmokeBinaryEvidenceStatus::Verified,
            message: "Runtime binary hash recorded.".to_string(),
        },
        Err(error) => RuntimeSmokeBinaryEvidence {
            command_path: command_path.to_path_buf(),
            runtime_path,
            sha256: None,
            bytes: None,
            status: RuntimeSmokeBinaryEvidenceStatus::Unavailable,
            message: format!("Runtime binary hash unavailable: {error}"),
        },
    }
}

fn runtime_target_path(
    command_path: &Path,
    node_args: &[String],
) -> Result<PathBuf, (PathBuf, std::io::Error)> {
    if is_runtime_wrapper(command_path) {
        if let Some(target) = wrapped_runtime_target(node_args)? {
            return Ok(target);
        }
    }
    Ok(command_path.to_path_buf())
}

fn wrapped_runtime_target(
    node_args: &[String],
) -> Result<Option<PathBuf>, (PathBuf, std::io::Error)> {
    let mut inspection_failure = None;
    for arg in node_args.iter().filter(|arg| !is_wrapper_control_arg(arg)) {
        let path = PathBuf::from(arg);
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => return Ok(Some(path)),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                inspection_failure.get_or_insert((path, error));
            }
        }
    }
    match inspection_failure {
        Some(failure) => Err(failure),
        None => Ok(None),
    }
}

fn is_wrapper_control_arg(arg: &str) -> bool {
    let normalized = arg.to_ascii_lowercase();
    matches!(
        normalized.as_str(),
        "/c" | "-c" | "-command" | "-file" | "-executionpolicy" | "bypass"
    ) || normalized.starts_with('-')
}

fn is_runtime_wrapper(command_path: &Path) -> bool {
    let command = command_path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        command.as_str(),
        "sh" | "bash" | "dash" | "zsh" | "cmd" | "powershell" | "pwsh" | "dotnet"
    )
}
