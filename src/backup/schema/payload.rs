use serde::{Deserialize, Serialize};

use super::{
    EventBackup, FastSyncSnapshotBackup, N3CacheSourceBackup, NeoFsMonitorBackup,
    NeoWalletProfileBackup, NodeBackup, RemoteServerProfileBackup, RuntimeCatalogProfileBackup,
    RuntimeInstallationBackup, RuntimeSignerProfileBackup, WorkspaceSettingBackup,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceBackup {
    pub schema_version: u16,
    pub application: String,
    pub application_version: String,
    pub exported_at_unix: u64,
    #[serde(default)]
    pub workspace_settings: Vec<WorkspaceSettingBackup>,
    #[serde(default)]
    pub remote_servers: Vec<RemoteServerProfileBackup>,
    #[serde(default)]
    pub runtime_catalog_profiles: Vec<RuntimeCatalogProfileBackup>,
    /// Installed runtime package records. `default` keeps archives written
    /// before this field readable.
    #[serde(default)]
    pub runtime_installations: Vec<RuntimeInstallationBackup>,
    #[serde(default)]
    pub runtime_signer_profiles: Vec<RuntimeSignerProfileBackup>,
    #[serde(default)]
    pub neo_wallet_profiles: Vec<NeoWalletProfileBackup>,
    #[serde(default)]
    pub fast_sync_snapshots: Vec<FastSyncSnapshotBackup>,
    /// Registered NeoFS monitoring endpoints. `default` keeps archives written
    /// before this field readable.
    #[serde(default)]
    pub neofs_monitors: Vec<NeoFsMonitorBackup>,
    /// Automatic N3 block-cache sources per network magic. `default` keeps
    /// archives written before this field readable.
    #[serde(default)]
    pub n3_cache_sources: Vec<N3CacheSourceBackup>,
    pub nodes: Vec<NodeBackup>,
    pub events: Vec<EventBackup>,
}
