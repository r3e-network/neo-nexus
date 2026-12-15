use anyhow::Result;

use crate::repository::{Repository, WorkspaceBackupRestore};

mod events;
mod nodes;
mod profiles;
mod settings;

use super::super::schema::{WorkspaceBackup, WorkspaceBackupImport};
use super::summary::validate_backup_summary;

use events::prepare_events;
use nodes::prepare_nodes;
use profiles::prepare_profiles;
use settings::prepare_workspace_settings;

pub(in crate::backup) fn import_backup(
    repository: &Repository,
    backup: &WorkspaceBackup,
) -> Result<WorkspaceBackupImport> {
    let validation = validate_backup_summary(backup)?;
    let workspace_settings = prepare_workspace_settings(backup)?;
    let profiles = prepare_profiles(backup)?;
    let nodes = prepare_nodes(backup)?;
    let events = prepare_events(backup)?;

    let counts = repository.restore_workspace_backup(&WorkspaceBackupRestore {
        workspace_settings,
        remote_servers: profiles.remote_servers,
        runtime_catalog_profiles: profiles.runtime_catalog_profiles,
        runtime_installations: profiles.runtime_installations,
        runtime_signer_profiles: profiles.runtime_signer_profiles,
        neo_wallet_profiles: profiles.neo_wallet_profiles,
        fast_sync_snapshots: profiles.fast_sync_snapshots,
        neofs_monitors: profiles.neofs_monitors,
        n3_cache_sources: profiles.n3_cache_sources,
        nodes,
        events,
    })?;

    Ok(WorkspaceBackupImport {
        source_path: None,
        created_nodes: counts.created_nodes,
        role_count: counts.role_count,
        wallet_binding_count: counts.wallet_binding_count,
        signer_binding_count: counts.signer_binding_count,
        updated_nodes: counts.updated_nodes,
        plugin_state_count: counts.plugin_state_count,
        plugin_installation_count: counts.plugin_installation_count,
        workspace_setting_count: counts.workspace_setting_count,
        remote_server_count: counts.remote_server_count,
        runtime_catalog_profile_count: counts.runtime_catalog_profile_count,
        runtime_installation_count: counts.runtime_installation_count,
        runtime_signer_profile_count: counts.runtime_signer_profile_count,
        neo_wallet_profile_count: counts.neo_wallet_profile_count,
        fast_sync_snapshot_count: counts.fast_sync_snapshot_count,
        neofs_monitor_count: counts.neofs_monitor_count,
        n3_cache_source_count: counts.n3_cache_source_count,
        event_count: counts.event_count,
        agent_count: counts.agent_count,
        healing_grant_withheld_count: counts.healing_grant_withheld_count,
        skill_count: counts.skill_count,
        skill_demoted_count: counts.skill_demoted_count,
        label_count: counts.label_count,
        restart_hold_count: counts.restart_hold_count,
        runtime_pin_count: counts.runtime_pin_count,
        inspection_source_count: counts.inspection_source_count,
        identity_witness_count: counts.identity_witness_count,
        identity_watch_count: counts.identity_watch_count,
        schema_version: validation.schema_version,
        exported_at_unix: validation.exported_at_unix,
    })
}
