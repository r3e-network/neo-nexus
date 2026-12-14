use rusqlite::{params, TransactionBehavior};

use super::*;
use crate::{roles::NodeRole, signing::SignerKeyRef};

pub struct RestoredNodeBundle {
    pub node: NodeConfig,
    pub plugins: Vec<PluginState>,
    pub plugin_installations: Vec<PluginInstallation>,
    pub role: Option<NodeRole>,
    pub wallet_profile_id: Option<String>,
    pub signer_key: Option<SignerKeyRef>,
}

pub struct WorkspaceBackupRestore {
    pub workspace_settings: Vec<WorkspaceSetting>,
    pub remote_servers: Vec<RemoteServerProfile>,
    pub runtime_catalog_profiles: Vec<RuntimeCatalogProfile>,
    pub runtime_signer_profiles: Vec<RuntimeSignerProfile>,
    pub neo_wallet_profiles: Vec<NeoWalletProfile>,
    pub fast_sync_snapshots: Vec<NewFastSyncSnapshot>,
    pub nodes: Vec<RestoredNodeBundle>,
    pub events: Vec<RestoredRuntimeEvent>,
}

#[derive(Debug)]
pub struct WorkspaceBackupRestoreCounts {
    pub created_nodes: usize,
    pub updated_nodes: usize,
    pub role_count: usize,
    pub wallet_binding_count: usize,
    pub signer_binding_count: usize,
    pub plugin_state_count: usize,
    pub plugin_installation_count: usize,
    pub workspace_setting_count: usize,
    pub remote_server_count: usize,
    pub runtime_catalog_profile_count: usize,
    pub runtime_signer_profile_count: usize,
    pub neo_wallet_profile_count: usize,
    pub fast_sync_snapshot_count: usize,
    pub event_count: usize,
}

impl Repository {
    /// Atomically applies a validated workspace backup inside a single SQLite
    /// `IMMEDIATE` transaction so any failure leaves the target workspace intact.
    pub fn restore_workspace_backup(
        &self,
        data: &WorkspaceBackupRestore,
    ) -> Result<WorkspaceBackupRestoreCounts> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let workspace_setting_count =
            Self::restore_workspace_settings_tx(&transaction, &data.workspace_settings)?;

        // Release old leases held by the nodes being restored before any profile
        // is written and before restored leases are assigned, so swaps between
        // restored nodes do not collide while non-restored nodes' exclusivity
        // remains enforced.
        //
        // The order also decides whether a wallet profile's identity can be
        // restored at all. `upsert_neo_wallet_profile_on` will not change a
        // profile's digest, address or path while a node holds it: its `WHERE`
        // matches no row, the statement reports zero changes, and the call fails
        // — taking the whole restore with it, because the restore is one
        // transaction. Writing the profiles first therefore refused any archive
        // that changed the identity of a wallet its own nodes held, even though
        // the archive was about to replace exactly those nodes. Releasing their
        // leases first makes the same archive apply.
        //
        // A profile held by a node this archive does not replace is still
        // protected, and the restore still fails rather than quietly keeping the
        // target's identity; the refusal now names the holding node.
        for bundle in &data.nodes {
            transaction.execute(
                "DELETE FROM node_wallets WHERE node_id = ?1",
                params![&bundle.node.id],
            )?;
            transaction.execute(
                "DELETE FROM node_signer_bindings WHERE node_id = ?1",
                params![&bundle.node.id],
            )?;
        }

        for profile in &data.remote_servers {
            Self::upsert_remote_server_profile_on(&transaction, profile)?;
        }
        for profile in &data.runtime_catalog_profiles {
            Self::upsert_runtime_catalog_profile_on(&transaction, profile)?;
        }
        for profile in &data.runtime_signer_profiles {
            Self::upsert_runtime_signer_profile_on(&transaction, profile)?;
        }
        for profile in &data.neo_wallet_profiles {
            Self::upsert_neo_wallet_profile_on(&transaction, profile)?;
        }
        for snapshot in &data.fast_sync_snapshots {
            Self::upsert_fast_sync_snapshot_on(&transaction, snapshot)?;
        }

        let mut created_nodes = 0;
        let mut updated_nodes = 0;
        let mut role_count = 0;
        let mut wallet_binding_count = 0;
        let mut signer_binding_count = 0;
        let mut plugin_state_count = 0;
        let mut plugin_installation_count = 0;

        for bundle in &data.nodes {
            plugin_state_count += bundle.plugins.len();
            plugin_installation_count += bundle.plugin_installations.len();
            match Self::restore_node_with_plugins_tx(&transaction, &bundle.node, &bundle.plugins)? {
                RestoreNodeOutcome::Created => created_nodes += 1,
                RestoreNodeOutcome::Updated => updated_nodes += 1,
            }
            Self::replace_plugin_installations_tx(
                &transaction,
                &bundle.node.id,
                &bundle.plugin_installations,
            )?;
            Self::set_node_role_tx(&transaction, &bundle.node.id, bundle.role)?;
            if bundle.role.is_some() {
                role_count += 1;
            }
        }

        for bundle in &data.nodes {
            Self::set_node_wallet_tx(
                &transaction,
                &bundle.node.id,
                bundle.wallet_profile_id.as_deref(),
            )?;
            if bundle.wallet_profile_id.is_some() {
                wallet_binding_count += 1;
            }
            Self::set_node_signer_key_tx(
                &transaction,
                &bundle.node.id,
                bundle.signer_key.as_ref(),
            )?;
            if bundle.signer_key.is_some() {
                signer_binding_count += 1;
            }
        }

        let event_count = Self::restore_runtime_events_tx(&transaction, &data.events)?;
        transaction.commit()?;

        Ok(WorkspaceBackupRestoreCounts {
            created_nodes,
            updated_nodes,
            role_count,
            wallet_binding_count,
            signer_binding_count,
            plugin_state_count,
            plugin_installation_count,
            workspace_setting_count,
            remote_server_count: data.remote_servers.len(),
            runtime_catalog_profile_count: data.runtime_catalog_profiles.len(),
            runtime_signer_profile_count: data.runtime_signer_profiles.len(),
            neo_wallet_profile_count: data.neo_wallet_profiles.len(),
            fast_sync_snapshot_count: data.fast_sync_snapshots.len(),
            event_count,
        })
    }
}
