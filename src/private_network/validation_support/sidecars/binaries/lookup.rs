use std::{
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};

pub(super) fn find_signer_binary_on_path(binary: &str) -> Result<Option<PathBuf>> {
    let Some(paths) = env::var_os("PATH") else {
        return Ok(None);
    };
    let candidate_names = signer_path_candidate_names(Path::new(binary));
    for directory in env::split_paths(&paths) {
        for candidate_name in &candidate_names {
            let candidate = directory.join(candidate_name);
            let metadata = fs::metadata(&candidate);
            if candidate_on_path(&candidate, metadata)? {
                return Ok(Some(candidate));
            }
        }
    }
    Ok(None)
}

/// Whether a PATH candidate is a regular file; only NotFound is a miss.
///
/// A metadata failure other than absence is returned so a permission refusal
/// or malformed entry is not reported as a binary that is not on PATH.
pub(super) fn candidate_on_path(
    candidate: &Path,
    metadata: std::io::Result<fs::Metadata>,
) -> Result<bool> {
    match metadata {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| {
            format!(
                "sidecar binary candidate {} could not be inspected",
                candidate.display()
            )
        }),
    }
}

#[cfg(windows)]
fn signer_path_candidate_names(path: &Path) -> Vec<PathBuf> {
    let pathext = env::var_os("PATHEXT").unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".into());
    signer_path_candidate_names_from_pathext(path, &pathext.to_string_lossy())
}

#[cfg(not(windows))]
fn signer_path_candidate_names(path: &Path) -> Vec<PathBuf> {
    vec![path.to_path_buf()]
}

#[cfg(any(windows, test))]
pub(super) fn signer_path_candidate_names_from_pathext(path: &Path, pathext: &str) -> Vec<PathBuf> {
    let raw = path.as_os_str().to_string_lossy();
    if path.extension().is_some() {
        return vec![PathBuf::from(raw.as_ref())];
    }

    let mut names = vec![PathBuf::from(raw.as_ref())];
    for extension in pathext.split(';').map(str::trim) {
        if !extension.is_empty() {
            names.push(PathBuf::from(format!("{raw}{extension}")));
        }
    }
    names
}
