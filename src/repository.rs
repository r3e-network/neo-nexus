use std::{
    fs,
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use crate::{
    alerts::{
        normalized_webhook_url, AlertDelivery, AlertDeliveryReport, AlertProvider,
        AlertRoutingPolicy,
    },
    catalog::{PluginId, PluginState},
    events::{EventSeverity, NewRuntimeEvent, RuntimeEvent, RuntimeEventFilter},
    federation::{
        normalized_remote_input, validate_remote_server_profile, NewRemoteServerProfile,
        RemoteFederationMonitorPolicy, RemoteServerProbeRecord, RemoteServerProbeReport,
        RemoteServerProfile,
    },
    plugins::PluginInstallation,
    rpc_health::{ObservationBudget, RpcHealthMonitorPolicy, RpcHealthRecord, RpcHealthReport},
    runtime::{
        validate_runtime_catalog_profile, validate_runtime_signer_profile,
        validate_runtime_upgrade_policy, RuntimeCatalogLoad, RuntimeCatalogProfile,
        RuntimeInstallation, RuntimeSignerProfile, RuntimeUpgradePolicy,
    },
    snapshots::{
        normalize_sha256, validate_snapshot_input, FastSyncSnapshot, NewFastSyncSnapshot,
        SnapshotCache, SnapshotVerification,
    },
    types::{
        validate_node_peers, Network, NewNode, NodeConfig, NodeLabels, NodePeer, NodePeerKind,
        NodeStatus, NodeType, StorageEngine,
    },
    wallet::{validate_neo_wallet_profile, NeoWalletProfile},
    watchdog::{default_restart_policy, RestartPolicy},
};

mod api_tokens;
mod backup_restore;
mod cache_backfill;
pub(crate) mod cache_conflicts;
mod cache_sources;
mod chain_audits;
mod events_health;
mod helpers;
mod identity;
mod model;
mod neofs;
mod nodes_plugins;
mod policies;
mod remote_servers;
mod rows;
mod runtime_assets;
mod schema;
mod settings_keys;

pub use self::api_tokens::ApiTokenRotation;
pub use self::backup_restore::{
    RestoredHermesAgent, RestoredIdentityBinding, RestoredIdentityWatch, RestoredN3CacheSource,
    RestoredNeoFsMonitor, RestoredNodeBundle, WorkspaceBackupRestore, WorkspaceBackupRestoreCounts,
};
pub(crate) use self::events_health::observation::{
    ObservationWrite, ObservationWriter, StoredObservation,
};
pub(crate) use self::events_health::outbox;
pub(crate) use self::events_health::{
    HealthReader, SAMPLES_KEPT_PER_NODE, TRANSITIONS_KEPT_PER_NODE,
};
use self::helpers::*;
pub(crate) use self::helpers::{validate_backup_setting, validate_node_config};
pub use self::model::QuarantinedRuntimeSpec;
pub use self::model::{
    RestoreNodeOutcome, RestoredRuntimeEvent, WorkspaceSetting, WorkspaceWriteFence,
};
pub use self::nodes_plugins::WorkspaceNodeInventory;
pub(crate) use self::nodes_plugins::{AgentNodeInventory, NodeListInventory};
use self::rows::*;
pub(crate) use self::schema::create_schema;

/// The workspace schema version this build creates and is willing to open.
///
/// A workspace stamped with a higher version is refused by [`Repository::open`],
/// so a diagnostic that ignores this reports the one database the operator
/// cannot use as intact.
pub(crate) fn supported_schema_version() -> u32 {
    schema::SCHEMA_VERSION
}
use self::settings_keys::*;

/// A receipt is tied to one live process window and its primary and optional
/// witness registrations. Private nodes may legitimately have no lab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReceiptMark {
    pub(crate) event: i64,
    pub(crate) labs: [Option<u32>; 2],
}

/// A named chat read records the exact route members and their process
/// boundaries in the same snapshot, before reading any account data.
pub(crate) struct BoundRoute {
    pub(crate) route: crate::core::chain_comparison::ReadRoute,
    pub(crate) primary: NodeConfig,
    pub(crate) witness: Option<NodeConfig>,
    pub(crate) mark: ReceiptMark,
}

/// A live read publishes only while its initial grant and source still match.
#[derive(Clone, Copy)]
pub(crate) enum AgentCheck {
    Changed,
    Disabled,
    Granted { lab_magic: Option<u32> },
}

/// A missing instance, an unenrolled instance and an unreadable grant
/// have different HTTP contracts, all decided from the same read snapshot.
pub(crate) struct AgentSnapshot {
    pub(crate) node: NodeConfig,
    pub(crate) association: Result<Option<crate::agents::HermesAgentAssociation>>,
    pub(crate) recheck: Option<AgentReadCheck>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AgentReadFailure {
    Enrolment,
    Configuration,
}

/// A local read may finish after an agent was disabled. Retain its original
/// connection, without a transaction, for one fresh indexed grant lookup.
pub(crate) struct AgentReadCheck {
    db: Connection,
    id: String,
    configuration: Option<Box<NodeConfig>>,
}

/// All stored inputs to get_node_config, without live clients or credentials.
pub(crate) struct AgentNodeSettings {
    pub role: Option<crate::roles::NodeRole>,
    pub signer: Option<crate::signing::SignerKeyRef>,
    pub wallet_binding: Option<String>,
    pub assoc: Option<crate::agents::HermesAgentAssociation>,
    pub labels: crate::types::NodeLabels,
    pub peers: Vec<NodePeer>,
    pub restart_hold: Option<(u64, String)>,
    pub version_pin: Option<crate::core::runtime_change::Pin>,
    pub inspection_source: Option<crate::core::inspection::Source>,
    pub identity_witness: Option<crate::core::inspection::Source>,
    pub identity_watches: Vec<crate::core::identity::Watch>,
}

#[derive(Debug, Clone)]
pub struct Repository {
    db_path: PathBuf,
    /// Shared registry source installed by a console serving this workspace, so
    /// background engine snapshots read the reloaded signer registry.
    signer_registry_source:
        std::sync::Arc<std::sync::RwLock<Option<crate::signing::SignerRegistrySource>>>,
}

impl Repository {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let db_path = path.as_ref().to_path_buf();
        if let Some(parent) = db_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create data directory {}", parent.display()))?;
        }

        let repository = Self {
            db_path,
            signer_registry_source: std::sync::Arc::new(std::sync::RwLock::new(None)),
        };
        repository.initialize()?;
        Ok(repository)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Install the registry source a serving console reloads, shared by every
    /// clone of this repository.
    pub(crate) fn share_signer_registry_source(
        &self,
        source: crate::signing::SignerRegistrySource,
    ) {
        *self
            .signer_registry_source
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(source);
    }

    pub(crate) fn signer_registry_source(&self) -> Option<crate::signing::SignerRegistrySource> {
        self.signer_registry_source
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}
