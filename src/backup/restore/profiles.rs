use std::{path::PathBuf, str::FromStr};

use anyhow::{Context, Result};

use crate::{
    federation::{validate_remote_server_profile, RemoteServerProfile},
    repository::{RestoredN3CacheSource, RestoredNeoFsMonitor},
    runtime::{
        validate_runtime_catalog_profile, validate_runtime_signer_profile, RuntimeCatalogProfile,
        RuntimeInstallation, RuntimePlatform, RuntimeSignerProfile,
    },
    types::NodeType,
    wallet::{validate_neo_wallet_profile, NeoWalletProfile},
};

use super::super::schema::{
    N3CacheSourceBackup, NeoFsMonitorBackup, NeoWalletProfileBackup, RemoteServerProfileBackup,
    RuntimeCatalogProfileBackup, RuntimeInstallationBackup, RuntimeSignerProfileBackup,
};

pub(in crate::backup) fn restored_n3_cache_source(
    backup: &N3CacheSourceBackup,
) -> Result<RestoredN3CacheSource> {
    crate::types::validate_node_id(&backup.node_id)
        .with_context(|| format!("backup automatic cache source {} is unsafe", backup.node_id))?;
    anyhow::ensure!(
        backup.magic > 0,
        "backup automatic cache source for node {} has an invalid network magic",
        backup.node_id
    );
    anyhow::ensure!(
        (1..=65_536).contains(&backup.max_mib),
        "backup automatic cache source for node {} has a limit outside 1..=65536 MiB",
        backup.node_id
    );
    Ok(RestoredN3CacheSource {
        magic: backup.magic,
        node_id: backup.node_id.clone(),
        max_mib: backup.max_mib,
    })
}

pub(in crate::backup) fn restored_neofs_monitor(
    backup: &NeoFsMonitorBackup,
) -> Result<RestoredNeoFsMonitor> {
    let endpoint = crate::neofs::Endpoint::new(&backup.name, &backup.service, backup.port)
        .with_context(|| format!("backup NeoFS monitor {} is invalid", backup.name))?;
    Ok(RestoredNeoFsMonitor {
        name: endpoint.name,
        service: endpoint.service,
        port: endpoint.port,
    })
}

pub(in crate::backup) fn restored_remote_server_profile(
    backup: &RemoteServerProfileBackup,
) -> Result<RemoteServerProfile> {
    let profile = RemoteServerProfile {
        id: backup.id.clone(),
        name: backup.name.clone(),
        base_url: backup.base_url.clone(),
        description: backup.description.clone(),
        enabled: backup.enabled,
        created_at_unix: backup.created_at_unix,
        updated_at_unix: backup.updated_at_unix,
    };
    validate_remote_server_profile(&profile)?;
    Ok(profile)
}

pub(in crate::backup) fn restored_runtime_installation(
    backup: &RuntimeInstallationBackup,
) -> Result<RuntimeInstallation> {
    let package_id = backup.package_id.trim().to_string();
    anyhow::ensure!(!package_id.is_empty(), "backup runtime package id is empty");
    anyhow::ensure!(
        !backup.label.trim().is_empty(),
        "backup runtime package {package_id} has no label"
    );
    let node_type = NodeType::from_str(&backup.node_type)
        .with_context(|| format!("backup runtime package {package_id} has invalid runtime"))?;
    let version = backup.version.trim().to_string();
    anyhow::ensure!(
        !version.is_empty(),
        "backup runtime package {package_id} has no version"
    );
    anyhow::ensure!(
        !backup.os.trim().is_empty() && !backup.arch.trim().is_empty(),
        "backup runtime package {package_id} has an invalid platform"
    );
    anyhow::ensure!(
        !backup.binary_path.trim().is_empty(),
        "backup runtime package {package_id} has no binary path"
    );
    let sha256 = crate::snapshots::normalize_sha256(&backup.sha256)
        .with_context(|| format!("backup runtime package {package_id} has an invalid checksum"))?;
    Ok(RuntimeInstallation {
        package_id,
        label: backup.label.trim().to_string(),
        node_type,
        version,
        platform: RuntimePlatform {
            os: backup.os.clone(),
            arch: backup.arch.clone(),
        },
        binary_path: PathBuf::from(&backup.binary_path),
        sha256,
        signature_verified: backup.signature_verified,
        signer_public_key: backup.signer_public_key.clone(),
        bytes: backup.bytes,
        installed_at_unix: backup.installed_at_unix,
    })
}

pub(in crate::backup) fn restored_runtime_catalog_profile(
    backup: &RuntimeCatalogProfileBackup,
) -> Result<RuntimeCatalogProfile> {
    let profile = RuntimeCatalogProfile {
        id: backup.id.clone(),
        label: backup.label.clone(),
        source: backup.source.clone(),
        signature_source: backup.signature_source.clone(),
        ed25519_public_key: backup.ed25519_public_key.clone(),
        max_bytes: backup.max_bytes,
        enabled: backup.enabled,
        last_loaded_at_unix: backup.last_loaded_at_unix,
        last_signature_verified: backup.last_signature_verified,
        last_bytes: backup.last_bytes,
    };
    validate_runtime_catalog_profile(&profile)?;
    Ok(profile)
}

pub(in crate::backup) fn restored_runtime_signer_profile(
    backup: &RuntimeSignerProfileBackup,
) -> Result<RuntimeSignerProfile> {
    let profile = RuntimeSignerProfile {
        id: backup.id.clone(),
        label: backup.label.clone(),
        ed25519_public_key: backup.ed25519_public_key.clone(),
        enabled: backup.enabled,
        created_at_unix: backup.created_at_unix,
        last_used_at_unix: backup.last_used_at_unix,
    };
    validate_runtime_signer_profile(&profile)?;
    Ok(profile)
}

pub(in crate::backup) fn restored_neo_wallet_profile(
    backup: &NeoWalletProfileBackup,
) -> Result<NeoWalletProfile> {
    let profile = NeoWalletProfile {
        id: backup.id.clone(),
        label: backup.label.clone(),
        source_path: backup.source_path.clone(),
        wallet_version: backup.wallet_version.clone(),
        primary_address: backup.primary_address.clone(),
        contract_public_keys: backup.contract_public_keys.clone(),
        wallet_sha256: backup.wallet_sha256.clone(),
        account_count: backup.account_count,
        encrypted_account_count: backup.encrypted_account_count,
        default_account_count: backup.default_account_count,
        watch_only_account_count: backup.watch_only_account_count,
        validated_at_unix: backup.validated_at_unix,
        last_used_at_unix: backup.last_used_at_unix,
    };
    validate_neo_wallet_profile(&profile)?;
    Ok(profile)
}
