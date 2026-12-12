use std::{fs, path::Path};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::wallet::{
    crypto::sha256_hex, profile::primary::primary_account_address,
    validation::validate_wallet_value, NeoWalletProfile, NeoWalletValidationReport,
    NeoWalletValidationStatus,
};

use super::validate_neo_wallet_profile;

const MAX_WALLET_BYTES: u64 = 2 * 1024 * 1024;

pub(super) fn profile_from_path(
    path: impl AsRef<Path>,
    id: impl Into<String>,
    label: impl Into<String>,
    validated_at_unix: u64,
) -> Result<NeoWalletProfile> {
    profile_with_report_from_path(path, id, label, validated_at_unix).map(|(profile, _)| profile)
}

pub(super) fn profile_with_report_from_path(
    path: impl AsRef<Path>,
    id: impl Into<String>,
    label: impl Into<String>,
    validated_at_unix: u64,
) -> Result<(NeoWalletProfile, NeoWalletValidationReport)> {
    let path = path.as_ref();
    let metadata = fs::metadata(path)
        .with_context(|| format!("failed to inspect Neo wallet {}", path.display()))?;
    if !metadata.is_file() {
        anyhow::bail!("Neo wallet {} is not a regular file", path.display());
    }
    if metadata.len() > MAX_WALLET_BYTES {
        anyhow::bail!(
            "Neo wallet {} exceeds the {MAX_WALLET_BYTES}-byte limit",
            path.display()
        );
    }
    let bytes =
        fs::read(path).with_context(|| format!("failed to read Neo wallet {}", path.display()))?;
    let value: Value = serde_json::from_slice(&bytes)
        .with_context(|| format!("failed to parse Neo wallet {}", path.display()))?;
    let source_path = path.display().to_string();
    let report = validate_wallet_value(&value, &source_path);
    if !report.is_success() {
        let failures: Vec<String> = report
            .checks
            .iter()
            .filter(|check| check.status == NeoWalletValidationStatus::Fail)
            .map(|check| format!("{}: {}", check.label, check.message))
            .collect();
        let detail = if failures.is_empty() {
            String::new()
        } else {
            format!(" ({})", failures.join("; "))
        };
        anyhow::bail!(
            "Neo wallet profile import requires a valid encrypted wallet; {} validation check(s) failed{detail}",
            report.failed_count
        );
    }
    let primary_address = primary_account_address(&value)
        .context("Neo wallet profile import could not determine primary account address")?;
    let wallet_sha256 = sha256_hex(&bytes);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_id = id.into();
    let trimmed_id = raw_id.trim();
    let resolved_id = if trimmed_id.is_empty() {
        derive_profile_id(stem, &wallet_sha256)
    } else {
        trimmed_id.to_string()
    };
    let raw_label = label.into();
    let trimmed_label = raw_label.trim();
    let resolved_label = if trimmed_label.is_empty() {
        stem.map(str::to_string)
            .unwrap_or_else(|| primary_address.clone())
    } else {
        trimmed_label.to_string()
    };
    let profile = NeoWalletProfile {
        id: resolved_id,
        label: resolved_label,
        source_path,
        wallet_version: report.wallet_version.clone(),
        primary_address,
        contract_public_keys: report.contract_public_keys.clone(),
        wallet_sha256,
        account_count: report.account_count,
        encrypted_account_count: report.encrypted_account_count,
        default_account_count: report.default_account_count,
        watch_only_account_count: report.watch_only_account_count,
        validated_at_unix,
        last_used_at_unix: None,
    };
    validate_neo_wallet_profile(&profile)?;
    Ok((profile, report))
}

fn derive_profile_id(stem: Option<&str>, wallet_sha256: &str) -> String {
    let mut slug: String = stem
        .unwrap_or("")
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        format!("wallet-{}", &wallet_sha256[..8.min(wallet_sha256.len())])
    } else {
        trimmed.chars().take(96).collect()
    }
}
