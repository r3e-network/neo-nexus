use super::{writer::WrittenBackup, WorkspaceBackup, WorkspaceBackupExport};

pub(super) fn backup_export_summary(
    backup: WorkspaceBackup,
    written: WrittenBackup,
) -> WorkspaceBackupExport {
    WorkspaceBackupExport {
        path: written.path,
        schema_version: backup.schema_version,
        application_version: backup.application_version,
        exported_at_unix: backup.exported_at_unix,
        bytes_written: written.bytes_written,
        node_count: backup.nodes.len(),
        plugin_state_count: backup.nodes.iter().map(|node| node.plugins.len()).sum(),
        plugin_installation_count: backup
            .nodes
            .iter()
            .map(|node| node.plugin_installations.len())
            .sum(),
        signer_binding_count: backup
            .nodes
            .iter()
            .filter(|node| node.signer_key.is_some())
            .count(),
        workspace_setting_count: backup.workspace_settings.len(),
        remote_server_count: backup.remote_servers.len(),
        runtime_catalog_profile_count: backup.runtime_catalog_profiles.len(),
        runtime_installation_count: backup.runtime_installations.len(),
        runtime_signer_profile_count: backup.runtime_signer_profiles.len(),
        neo_wallet_profile_count: backup.neo_wallet_profiles.len(),
        fast_sync_snapshot_count: backup.fast_sync_snapshots.len(),
        neofs_monitor_count: backup.neofs_monitors.len(),
        n3_cache_source_count: backup.n3_cache_sources.len(),
        event_count: backup.events.len(),
        agent_count: backup
            .nodes
            .iter()
            .filter(|node| node.agent.is_some())
            .count(),
        healing_grant_withheld_count: backup
            .nodes
            .iter()
            .filter(|node| {
                node.agent
                    .as_ref()
                    .is_some_and(|agent| agent.autonomous_healing)
            })
            .count(),
        skill_count: backup.nodes.iter().map(|node| node.skills.len()).sum(),
        label_count: backup
            .nodes
            .iter()
            .filter(|node| {
                !node.labels.environment.trim().is_empty()
                    || !node.labels.owner.trim().is_empty()
                    || node.labels.tags.iter().any(|tag| !tag.trim().is_empty())
            })
            .count(),
        restart_hold_count: backup
            .nodes
            .iter()
            .filter(|node| node.restart_hold.is_some())
            .count(),
        runtime_pin_count: backup
            .nodes
            .iter()
            .filter(|node| node.runtime_pin.is_some())
            .count(),
        inspection_source_count: backup
            .nodes
            .iter()
            .filter(|node| node.inspection_source.is_some())
            .count(),
        identity_witness_count: backup
            .nodes
            .iter()
            .filter(|node| node.identity_witness.is_some())
            .count(),
        identity_watch_count: backup
            .nodes
            .iter()
            .map(|node| node.identity_watches.len())
            .sum(),
    }
}
