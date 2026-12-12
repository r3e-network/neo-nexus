//! The neo-rs TOML config shape.
//!
//! Section and field names are taken from `NodeConfig` in
//! `neo-node/src/node/config.rs` on r3e-network/neo-rs, cross-checked against
//! the configs it ships in `config/`.
//!
//! Newer daemons use serde's deny_unknown_fields. Check generated files with
//! neo-node --check-config. The indexer duty enables two native services.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsConfig {
    pub(super) network: NeoRsNetworkConfig,
    pub(super) storage: NeoRsStorageConfig,
    pub(super) p2p: NeoRsP2pConfig,
    pub(super) rpc: NeoRsRpcConfig,
    pub(super) consensus: NeoRsConsensusConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) signer_service: Option<serde_json::Value>,
    pub(super) state_service: NeoRsStateServiceConfig,
    pub(super) application_logs: NeoRsApplicationLogsConfig,
    pub(super) tokens_tracker: NeoRsTokensTrackerConfig,
    pub(super) blockchain: NeoRsBlockchainConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsNetworkConfig {
    pub(super) network_type: String,
    pub(super) network_magic: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsStorageConfig {
    pub(super) backend: String,
    pub(super) data_dir: String,
    pub(super) read_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsP2pConfig {
    pub(super) port: u16,
    pub(super) max_connections: i64,
    pub(super) min_desired_connections: usize,
    pub(super) max_connections_per_address: usize,
    pub(super) max_known_hashes: usize,
    pub(super) seed_nodes: Vec<String>,
    pub(super) enable_compression: bool,
    pub(super) broadcast_history_limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsRpcConfig {
    pub(super) enabled: bool,
    pub(super) port: u16,
    pub(super) bind_address: String,
}

/// The daemon sources committee keys from the network preset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsConsensusConfig {
    pub(super) enabled: bool,
    pub(super) auto_start: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsBlockchainConfig {
    pub(super) block_time: u32,
    pub(super) max_transactions_per_block: u32,
}

/// Read-only state tracking and the separate state-root signing duty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsStateServiceConfig {
    pub(super) enabled: bool,
    pub(super) full_state: bool,
    pub(super) auto_verify: bool,
    pub(super) path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsApplicationLogsConfig {
    pub(super) enabled: bool,
    pub(super) path: String,
    pub(super) max_stack_size: u32,
    pub(super) debug: bool,
    pub(super) unhandled_exception_policy: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct NeoRsTokensTrackerConfig {
    pub(super) enabled: bool,
    pub(super) db_path: String,
    pub(super) track_history: bool,
    pub(super) max_results: u32,
    pub(super) enabled_trackers: Vec<String>,
    pub(super) unhandled_exception_policy: String,
}
