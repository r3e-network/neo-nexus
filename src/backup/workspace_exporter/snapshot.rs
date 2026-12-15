use anyhow::Result;

use crate::repository::Repository;

use super::super::{
    export::{
        event_backup, fast_sync_snapshot_backup, neo_wallet_profile_backup, neofs_monitor_backup,
        node_backup, remote_server_profile_backup, runtime_catalog_profile_backup,
        runtime_installation_backup, runtime_signer_profile_backup, workspace_setting_backup,
    },
    schema::WorkspaceBackup,
};

/// How many times a snapshot is re-read when a writer committed underneath
/// it.
///
/// The last attempt is different: it holds a read transaction, so a writer
/// waits behind the read instead of racing it. Before that, nothing is blocked
/// at all — a workspace that is merely busy produces its archive on a retry.
const SNAPSHOT_ATTEMPTS: usize = 5;

pub(super) fn workspace_backup_snapshot(
    repository: &Repository,
    application_version: &str,
    exported_at_unix: u64,
) -> Result<WorkspaceBackup> {
    let mut attempt = 0;
    loop {
        attempt += 1;
        // Taken before the first read and checked after the last one, so a
        // commit anywhere inside the window is caught. These attempts block
        // nobody: the fence holds no lock and no transaction, so the supervisor
        // keeps writing exactly as before.
        let fence = repository.write_fence()?;
        if attempt >= SNAPSHOT_ATTEMPTS {
            // Last resort, and only after every unblocking attempt was
            // overtaken. Refusing here would mean a workspace that is written
            // to faster than it can be read can never be backed up at all.
            fence.block_writers()?;
            let backup = read_workspace(repository, application_version, exported_at_unix);
            // Released even when the read failed: a held read transaction is
            // the one thing here that would keep a writer waiting.
            fence.release()?;
            return backup;
        }
        let backup = read_workspace(repository, application_version, exported_at_unix)?;
        if !fence.has_seen_writes()? {
            return Ok(backup);
        }
    }
}

/// Every read the archive is built from.
///
/// Each of these opens its own connection, which is why the caller brackets
/// the whole set with a fence rather than trusting any single read to still be
/// true by the time the next one runs. A node recorded with a wallet the
/// archive does not carry, or an event naming a node the archive does not
/// hold, is an archive that refuses to restore.
fn read_workspace(
    repository: &Repository,
    application_version: &str,
    exported_at_unix: u64,
) -> Result<WorkspaceBackup> {
    let nodes = repository
        .list_nodes()?
        .into_iter()
        .map(|node| node_backup(repository, node))
        .collect::<Result<Vec<_>>>()?;
    // The whole journal, not the newest page of it: a backup that silently
    // drops older entries is a loss of record that nothing in the file reveals.
    let events = repository
        .list_all_events()?
        .into_iter()
        .map(event_backup)
        .collect();
    let workspace_settings = repository
        .list_workspace_settings_for_backup()?
        .into_iter()
        .map(workspace_setting_backup)
        .collect();
    let runtime_catalog_profiles = repository
        .list_runtime_catalog_profiles()?
        .into_iter()
        .map(runtime_catalog_profile_backup)
        .collect();
    let remote_servers = repository
        .list_remote_servers()?
        .into_iter()
        .map(remote_server_profile_backup)
        .collect();
    let runtime_installations = repository
        .list_runtime_installations()?
        .into_iter()
        .map(runtime_installation_backup)
        .collect();
    let runtime_signer_profiles = repository
        .list_runtime_signer_profiles()?
        .into_iter()
        .map(runtime_signer_profile_backup)
        .collect();
    let neo_wallet_profiles = repository
        .list_neo_wallet_profiles()?
        .into_iter()
        .map(neo_wallet_profile_backup)
        .collect();
    let fast_sync_snapshots = repository
        .list_fast_sync_snapshots()?
        .into_iter()
        .map(fast_sync_snapshot_backup)
        .collect();
    let neofs_monitors = repository
        .neofs_monitors()?
        .into_iter()
        .map(neofs_monitor_backup)
        .collect();
    let n3_cache_sources = repository
        .cache_sources()?
        .into_iter()
        .map(|policy| super::super::schema::N3CacheSourceBackup {
            magic: policy.magic,
            node_id: policy.node_id,
            max_mib: policy.max_mib,
        })
        .collect();

    Ok(WorkspaceBackup {
        schema_version: 8,
        application: "NeoNexus".to_string(),
        application_version: application_version.to_string(),
        exported_at_unix,
        workspace_settings,
        remote_servers,
        runtime_catalog_profiles,
        runtime_installations,
        runtime_signer_profiles,
        neo_wallet_profiles,
        fast_sync_snapshots,
        neofs_monitors,
        n3_cache_sources,
        nodes,
        events,
    })
}
