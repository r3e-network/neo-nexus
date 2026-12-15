use anyhow::Result;

use crate::{
    backup::{
        restore::{
            restored_fast_sync_snapshot, restored_n3_cache_source, restored_neo_wallet_profile,
            restored_neofs_monitor, restored_remote_server_profile,
            restored_runtime_catalog_profile, restored_runtime_installation,
            restored_runtime_signer_profile,
        },
        schema::WorkspaceBackup,
    },
    federation::RemoteServerProfile,
    repository::{RestoredN3CacheSource, RestoredNeoFsMonitor},
    runtime::{RuntimeCatalogProfile, RuntimeInstallation, RuntimeSignerProfile},
    snapshots::NewFastSyncSnapshot,
    wallet::NeoWalletProfile,
};

pub(super) struct PreparedProfiles {
    pub(super) remote_servers: Vec<RemoteServerProfile>,
    pub(super) runtime_catalog_profiles: Vec<RuntimeCatalogProfile>,
    pub(super) runtime_installations: Vec<RuntimeInstallation>,
    pub(super) runtime_signer_profiles: Vec<RuntimeSignerProfile>,
    pub(super) neo_wallet_profiles: Vec<NeoWalletProfile>,
    pub(super) fast_sync_snapshots: Vec<NewFastSyncSnapshot>,
    pub(super) neofs_monitors: Vec<RestoredNeoFsMonitor>,
    pub(super) n3_cache_sources: Vec<RestoredN3CacheSource>,
}

pub(super) fn prepare_profiles(backup: &WorkspaceBackup) -> Result<PreparedProfiles> {
    Ok(PreparedProfiles {
        remote_servers: backup
            .remote_servers
            .iter()
            .map(restored_remote_server_profile)
            .collect::<Result<Vec<_>>>()?,
        runtime_catalog_profiles: backup
            .runtime_catalog_profiles
            .iter()
            .map(restored_runtime_catalog_profile)
            .collect::<Result<Vec<_>>>()?,
        runtime_installations: backup
            .runtime_installations
            .iter()
            .map(restored_runtime_installation)
            .collect::<Result<Vec<_>>>()?,
        runtime_signer_profiles: backup
            .runtime_signer_profiles
            .iter()
            .map(restored_runtime_signer_profile)
            .collect::<Result<Vec<_>>>()?,
        neo_wallet_profiles: backup
            .neo_wallet_profiles
            .iter()
            .map(restored_neo_wallet_profile)
            .collect::<Result<Vec<_>>>()?,
        fast_sync_snapshots: backup
            .fast_sync_snapshots
            .iter()
            .map(restored_fast_sync_snapshot)
            .collect::<Result<Vec<_>>>()?,
        neofs_monitors: backup
            .neofs_monitors
            .iter()
            .map(restored_neofs_monitor)
            .collect::<Result<Vec<_>>>()?,
        n3_cache_sources: backup
            .n3_cache_sources
            .iter()
            .map(restored_n3_cache_source)
            .collect::<Result<Vec<_>>>()?,
    })
}
