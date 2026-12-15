use std::path::Path;

use super::types::WorkspaceBackupImport;

impl WorkspaceBackupImport {
    pub fn to_cli_text(&self) -> String {
        self.to_cli_text_with_target(None)
    }

    pub fn to_cli_text_with_target(&self, target_database: Option<&Path>) -> String {
        let mut lines = vec!["backup-import: ok".to_string()];
        if let Some(path) = &self.source_path {
            lines.push(format!("source: {}", path.display()));
        }
        if let Some(path) = target_database {
            lines.push(format!("target-database: {}", path.display()));
        }
        lines.extend([
            format!("schema-version: {}", self.schema_version),
            format!("exported-at-unix: {}", self.exported_at_unix),
            format!("created-nodes: {}", self.created_nodes),
            format!("updated-nodes: {}", self.updated_nodes),
            format!("roles: {}", self.role_count),
            format!("grouped-labels: {}", self.label_count),
            format!("restart-holds: {}", self.restart_hold_count),
            format!("pinned-versions: {}", self.runtime_pin_count),
            format!("inspection-sources: {}", self.inspection_source_count),
            format!("identity-witnesses: {}", self.identity_witness_count),
            format!("identity-watches: {}", self.identity_watch_count),
            format!("wallet-bindings: {}", self.wallet_binding_count),
            format!("signer-bindings: {}", self.signer_binding_count),
            format!("plugin-states: {}", self.plugin_state_count),
            format!("plugin-installations: {}", self.plugin_installation_count),
            format!("workspace-settings: {}", self.workspace_setting_count),
            format!("remote-servers: {}", self.remote_server_count),
            format!(
                "runtime-catalog-profiles: {}",
                self.runtime_catalog_profile_count
            ),
            format!("runtime-installations: {}", self.runtime_installation_count),
            format!(
                "runtime-signer-profiles: {}",
                self.runtime_signer_profile_count
            ),
            format!("neo-wallet-profiles: {}", self.neo_wallet_profile_count),
            format!("fast-sync-snapshots: {}", self.fast_sync_snapshot_count),
            format!("neofs-monitors: {}", self.neofs_monitor_count),
            format!("auto-cache-sources: {}", self.n3_cache_source_count),
            format!("events: {}", self.event_count),
            format!("agent-associations: {}", self.agent_count),
            format!("agent-procedures: {}", self.skill_count),
            format!(
                "agent-procedures-restored-proposed: {}",
                self.skill_demoted_count
            ),
            format!(
                "healing-grants-withheld: {}",
                self.healing_grant_withheld_count
            ),
            String::new(),
        ]);
        lines.join("\n")
    }
}
