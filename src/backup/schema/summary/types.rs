use std::path::PathBuf;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceBackupExport {
    pub path: PathBuf,
    pub schema_version: u16,
    pub application_version: String,
    pub exported_at_unix: u64,
    pub bytes_written: usize,
    pub node_count: usize,
    pub plugin_state_count: usize,
    pub plugin_installation_count: usize,
    pub signer_binding_count: usize,
    pub workspace_setting_count: usize,
    pub remote_server_count: usize,
    pub runtime_catalog_profile_count: usize,
    pub runtime_installation_count: usize,
    pub runtime_signer_profile_count: usize,
    pub neo_wallet_profile_count: usize,
    pub fast_sync_snapshot_count: usize,
    pub neofs_monitor_count: usize,
    pub n3_cache_source_count: usize,
    pub event_count: usize,
    /// Agent registrations the archive carries.
    pub agent_count: usize,
    /// Registrations that held an autonomous-healing grant a restore will not
    /// hand back.
    pub healing_grant_withheld_count: usize,
    /// Procedures stored for those agents.
    pub skill_count: usize,
    /// Nodes carrying grouping labels (environment, owner or tags).
    pub label_count: usize,
    /// Nodes whose automatic restart is held.
    pub restart_hold_count: usize,
    /// Nodes pinned to their current runtime version.
    pub runtime_pin_count: usize,
    pub inspection_source_count: usize,
    pub identity_witness_count: usize,
    pub identity_watch_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceBackupImport {
    pub source_path: Option<PathBuf>,
    pub created_nodes: usize,
    /// Duties restored. Reported so a restore that silently dropped them cannot
    /// look identical to one that had none to restore.
    pub role_count: usize,
    /// Node-to-wallet bindings restored.
    pub wallet_binding_count: usize,
    /// Complete node-to-signer-key bindings restored.
    pub signer_binding_count: usize,
    pub updated_nodes: usize,
    pub plugin_state_count: usize,
    pub plugin_installation_count: usize,
    pub workspace_setting_count: usize,
    pub remote_server_count: usize,
    pub runtime_catalog_profile_count: usize,
    pub runtime_installation_count: usize,
    pub runtime_signer_profile_count: usize,
    pub neo_wallet_profile_count: usize,
    pub fast_sync_snapshot_count: usize,
    pub neofs_monitor_count: usize,
    pub n3_cache_source_count: usize,
    pub event_count: usize,
    /// Agent registrations restored, without the autonomous-healing grant any
    /// of them held in the archive.
    pub agent_count: usize,
    /// How many of those held a grant this restore did not hand back.
    pub healing_grant_withheld_count: usize,
    /// Stored procedures restored, with the review state they were stored with.
    pub skill_count: usize,
    /// Of those, how many the archive held enabled and this build cannot run,
    /// and which are therefore restored proposed rather than switched on.
    pub skill_demoted_count: usize,
    /// Nodes restored with grouping labels.
    pub label_count: usize,
    /// Nodes restored with automatic restart held.
    pub restart_hold_count: usize,
    /// Nodes restored pinned to their runtime version.
    pub runtime_pin_count: usize,
    pub inspection_source_count: usize,
    pub identity_witness_count: usize,
    pub identity_watch_count: usize,
    pub schema_version: u16,
    pub exported_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkspaceBackupValidation {
    pub source_path: Option<PathBuf>,
    pub schema_version: u16,
    pub application_version: String,
    pub exported_at_unix: u64,
    pub node_count: usize,
    pub plugin_state_count: usize,
    pub plugin_installation_count: usize,
    pub signer_binding_count: usize,
    pub workspace_setting_count: usize,
    pub remote_server_count: usize,
    pub runtime_catalog_profile_count: usize,
    pub runtime_installation_count: usize,
    pub runtime_signer_profile_count: usize,
    pub neo_wallet_profile_count: usize,
    pub fast_sync_snapshot_count: usize,
    pub neofs_monitor_count: usize,
    pub n3_cache_source_count: usize,
    pub event_count: usize,
    /// Agent registrations the archive carries.
    pub agent_count: usize,
    /// Registrations that held an autonomous-healing grant a restore will not
    /// hand back.
    pub healing_grant_withheld_count: usize,
    /// Procedures stored for those agents.
    pub skill_count: usize,
    /// Of those, how many the archive holds enabled and this build cannot
    /// run, so a restore will land them proposed.
    pub skill_demoted_count: usize,
    /// Nodes carrying grouping labels in the archive.
    pub label_count: usize,
    /// Nodes whose automatic restart is held in the archive.
    pub restart_hold_count: usize,
    /// Nodes pinned to their runtime version in the archive.
    pub runtime_pin_count: usize,
    pub inspection_source_count: usize,
    pub identity_witness_count: usize,
    pub identity_watch_count: usize,
}
