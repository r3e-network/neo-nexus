use super::types::WorkspaceBackupValidation;

impl WorkspaceBackupValidation {
    pub fn to_cli_text(&self) -> String {
        let mut lines = vec![
            "backup-validation: ok".to_string(),
            format!("schema-version: {}", self.schema_version),
            format!("application-version: {}", self.application_version),
            format!("exported-at-unix: {}", self.exported_at_unix),
            format!("nodes: {}", self.node_count),
            format!("grouped-labels: {}", self.label_count),
            format!("restart-holds: {}", self.restart_hold_count),
            format!("pinned-versions: {}", self.runtime_pin_count),
            format!("inspection-sources: {}", self.inspection_source_count),
            format!("identity-witnesses: {}", self.identity_witness_count),
            format!("identity-watches: {}", self.identity_watch_count),
            format!("plugin-states: {}", self.plugin_state_count),
            format!("plugin-installations: {}", self.plugin_installation_count),
            format!("signer-bindings: {}", self.signer_binding_count),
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
                "agent-procedures-this-build-cannot-run: {}",
                self.skill_demoted_count
            ),
            format!(
                "healing-grants-recorded: {}",
                self.healing_grant_withheld_count
            ),
        ];
        if let Some(path) = &self.source_path {
            lines.insert(1, format!("source: {}", path.display()));
        }
        lines.push(String::new());
        lines.join("\n")
    }
}
