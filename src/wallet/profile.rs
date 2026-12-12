use std::path::Path;

use anyhow::Result;

mod import;
mod primary;
mod validate;

use super::{NeoWalletProfile, NeoWalletValidationReport};

pub use validate::validate_neo_wallet_profile;

pub(super) fn profile_from_path(
    path: impl AsRef<Path>,
    id: impl Into<String>,
    label: impl Into<String>,
    validated_at_unix: u64,
) -> Result<NeoWalletProfile> {
    import::profile_from_path(path, id, label, validated_at_unix)
}

pub(super) fn profile_with_report_from_path(
    path: impl AsRef<Path>,
    id: impl Into<String>,
    label: impl Into<String>,
    validated_at_unix: u64,
) -> Result<(NeoWalletProfile, NeoWalletValidationReport)> {
    import::profile_with_report_from_path(path, id, label, validated_at_unix)
}
