use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{profile, validation, NeoWalletProfile, NeoWalletValidationReport};

pub struct NeoWalletValidator;

/// Why a wallet path could not be resolved.
///
/// `canonicalize` fails for a missing file and for everything else the system
/// refuses — permissions, a name it cannot resolve, a link that loops. Only the
/// first is "not found": telling an operator a file they can see is missing sent
/// them looking for a typo instead of at the path the console could not read.
pub fn wallet_file_unresolved_message(raw_path: &str, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        format!("wallet file not found: {raw_path}")
    } else {
        format!("wallet file could not be read: {raw_path}: {error}")
    }
}

/// Resolve a wallet file path and require that it lives under the workspace
/// directory.
///
/// The console and the CLI import both resolve through this one function, so
/// the same rule holds whichever surface reads a wallet: the stored profile
/// carries a canonical path the console can verify later.
pub fn canonical_wallet_path_under(
    workspace_dir: &Path,
    raw_path: &str,
) -> std::result::Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("Give the path of the wallet file to validate.".to_string());
    }
    let path = Path::new(trimmed);
    // Security check: the resolved wallet path must be under the workspace
    // data directory. Canonicalize both sides so the comparison holds on
    // Windows, where `canonicalize` yields an extended-length prefix.
    let canonical_wallet = path
        .canonicalize()
        .map_err(|error| wallet_file_unresolved_message(raw_path, &error))?;
    let canonical_root = workspace_dir
        .canonicalize()
        .unwrap_or_else(|_| workspace_dir.to_path_buf());
    if !canonical_wallet.starts_with(&canonical_root) {
        return Err(format!(
            "wallet path must be within the workspace directory: {raw_path}"
        ));
    }
    Ok(canonical_wallet)
}

impl NeoWalletValidator {
    pub fn validate_path(path: impl AsRef<Path>) -> Result<NeoWalletValidationReport> {
        validation::validate_path(path)
    }

    pub fn profile_from_path(
        path: impl AsRef<Path>,
        id: impl Into<String>,
        label: impl Into<String>,
        validated_at_unix: u64,
    ) -> Result<NeoWalletProfile> {
        profile::profile_from_path(path, id, label, validated_at_unix)
    }

    pub fn profile_with_report_from_path(
        path: impl AsRef<Path>,
        id: impl Into<String>,
        label: impl Into<String>,
        validated_at_unix: u64,
    ) -> Result<(NeoWalletProfile, NeoWalletValidationReport)> {
        profile::profile_with_report_from_path(path, id, label, validated_at_unix)
    }
}
