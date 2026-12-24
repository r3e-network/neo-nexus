use rusqlite::{params, TransactionBehavior};

use super::*;
use crate::{roles::NodeRole, signing::SignerKeyRef};

/// The agent association a restored node carries.
///
/// Only the switch is restored. The autonomous-healing grant is deliberately
/// absent: a restore writes the association without it, and an operator
/// grants it again on the restored workspace.
///
/// So is everything the association says it measured. A heartbeat and the
/// version that came with it are reports from an agent this workspace has
/// never heard from, and the instance page reads both as measurements it
/// took: a restored row would show a last ping that never happened on this
/// host and a version no agent here ever sent. The restored association
/// therefore holds no heartbeat and no version, which is exactly what a
/// freshly enrolled one holds.
pub struct RestoredHermesAgent {
    pub enabled: bool,
    /// The archive recorded a grant this restore does not hand back.
    pub healing_grant_withheld: bool,
}

/// An independent-nodes identity binding restored with its node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredIdentityBinding {
    pub source_id: String,
    pub magic: u32,
    pub genesis: String,
    pub generation: String,
}

/// One identity watch entry restored with its node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredIdentityWatch {
    pub duty: String,
    pub fingerprint: String,
}

/// One network's automatic N3 block-cache source restored from an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredN3CacheSource {
    pub magic: u32,
    pub node_id: String,
    pub max_mib: u32,
}

/// A registered NeoFS monitoring endpoint restored from an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredNeoFsMonitor {
    pub name: String,
    pub service: String,
    pub port: u16,
}

pub struct RestoredNodeBundle {
    pub node: NodeConfig,
    pub plugins: Vec<PluginState>,
    pub plugin_installations: Vec<PluginInstallation>,
    pub role: Option<NodeRole>,
    pub wallet_profile_id: Option<String>,
    pub signer_key: Option<SignerKeyRef>,
    pub agent: Option<RestoredHermesAgent>,
    pub skills: Vec<crate::agents::hermes_skill::HermesSkill>,
    /// Procedures the archive held enabled that this build cannot run, and
    /// that are therefore restored proposed.
    pub demoted_skill_count: usize,
    /// Grouping labels the archive recorded for this node; an empty set clears
    /// any labels the overwritten node carried.
    pub labels: crate::types::NodeLabels,
    /// Configured peer and oracle endpoints the archive recorded for this node.
    pub peers: Vec<crate::types::NodePeer>,
    /// The restart hold the archive recorded, as `(held_at_unix, reason)`; a
    /// missing hold releases the one the overwritten node carried.
    pub restart_hold: Option<(u64, String)>,
    /// The runtime pin the archive recorded, as `(reason, at_unix)`; a missing
    /// pin clears the one the overwritten node carried.
    pub runtime_pin: Option<(String, u64)>,
    /// The independent node this node reads identity evidence from; a missing
    /// binding clears the one the overwritten node carried.
    pub inspection_source: Option<RestoredIdentityBinding>,
    /// The second independent node required to agree on identity; a missing
    /// binding clears the one the overwritten node carried.
    pub identity_witness: Option<RestoredIdentityBinding>,
    /// Identities this node watches; an empty list clears the watches the
    /// overwritten node carried.
    pub identity_watches: Vec<RestoredIdentityWatch>,
}

pub struct WorkspaceBackupRestore {
    pub workspace_settings: Vec<WorkspaceSetting>,
    pub remote_servers: Vec<RemoteServerProfile>,
    pub runtime_catalog_profiles: Vec<RuntimeCatalogProfile>,
    pub runtime_installations: Vec<crate::runtime::RuntimeInstallation>,
    pub runtime_signer_profiles: Vec<RuntimeSignerProfile>,
    pub neo_wallet_profiles: Vec<NeoWalletProfile>,
    pub fast_sync_snapshots: Vec<NewFastSyncSnapshot>,
    pub neofs_monitors: Vec<RestoredNeoFsMonitor>,
    pub n3_cache_sources: Vec<RestoredN3CacheSource>,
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
    pub runtime_installation_count: usize,
    pub runtime_signer_profile_count: usize,
    pub neo_wallet_profile_count: usize,
    pub fast_sync_snapshot_count: usize,
    pub neofs_monitor_count: usize,
    pub n3_cache_source_count: usize,
    pub event_count: usize,
    /// Agent associations restored, so a restore that dropped them cannot
    /// look identical to one that had none to restore.
    pub agent_count: usize,
    /// How many of those held an autonomous-healing grant in the archive
    /// and were restored without it.
    pub healing_grant_withheld_count: usize,
    /// Stored procedures restored.
    pub skill_count: usize,
    /// Of those, how many the archive held enabled and this build cannot run,
    /// and which are therefore restored proposed.
    pub skill_demoted_count: usize,
    /// Nodes restored with grouping labels.
    pub label_count: usize,
    /// Nodes restored with automatic restart held.
    pub restart_hold_count: usize,
    /// Nodes restored pinned to their runtime version.
    pub runtime_pin_count: usize,
    /// Nodes restored with an inspection source.
    pub inspection_source_count: usize,
    /// Nodes restored with an identity witness.
    pub identity_witness_count: usize,
    /// Identity watch entries restored across all nodes.
    pub identity_watch_count: usize,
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

        Self::ensure_restored_ports_are_free_tx(&transaction, &data.nodes)?;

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
            // The identity-source triggers refuse a node update whose network or
            // runtime changes while a source row still points at it. Every row
            // owned by a restored node is about to be replaced from the archive.
            Self::clear_node_identity_bindings_tx(&transaction, &bundle.node.id)?;
        }

        for profile in &data.remote_servers {
            Self::upsert_remote_server_profile_on(&transaction, profile)?;
        }
        for profile in &data.runtime_catalog_profiles {
            Self::upsert_runtime_catalog_profile_on(&transaction, profile)?;
        }
        for installation in &data.runtime_installations {
            Self::upsert_runtime_installation_tx(&transaction, installation)?;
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
        Self::replace_neofs_monitors_tx(&transaction, &data.neofs_monitors)?;

        let mut created_nodes = 0;
        let mut updated_nodes = 0;
        let mut role_count = 0;
        let mut wallet_binding_count = 0;
        let mut signer_binding_count = 0;
        let mut plugin_state_count = 0;
        let mut plugin_installation_count = 0;
        let mut agent_count = 0;
        let mut healing_grant_withheld_count = 0;
        let mut skill_count = 0;
        let mut skill_demoted_count = 0;
        let mut label_count = 0;
        let mut restart_hold_count = 0;
        let mut runtime_pin_count = 0;
        let mut inspection_source_count = 0;
        let mut identity_witness_count = 0;
        let mut identity_watch_count = 0;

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
            Self::replace_node_labels_tx(&transaction, &bundle.node.id, &bundle.labels)?;
            if !bundle.labels.is_empty() {
                label_count += 1;
            }
            Self::replace_node_peers_tx(
                &transaction,
                &bundle.node.id,
                bundle.node.node_type,
                &bundle.peers,
            )?;
            Self::replace_node_restart_hold_tx(
                &transaction,
                &bundle.node.id,
                bundle.restart_hold.as_ref(),
            )?;
            if bundle.restart_hold.is_some() {
                restart_hold_count += 1;
            }
            Self::replace_runtime_pin_tx(
                &transaction,
                &bundle.node.id,
                bundle.runtime_pin.as_ref(),
            )?;
            if bundle.runtime_pin.is_some() {
                runtime_pin_count += 1;
            }
            Self::set_node_role_tx(&transaction, &bundle.node.id, bundle.role)?;
            Self::restore_node_hermes_tx(
                &transaction,
                &bundle.node.id,
                bundle.agent.as_ref(),
                &bundle.skills,
            )?;
            if bundle.agent.is_some() {
                agent_count += 1;
            }
            if bundle
                .agent
                .as_ref()
                .is_some_and(|agent| agent.healing_grant_withheld)
            {
                healing_grant_withheld_count += 1;
            }
            skill_count += bundle.skills.len();
            skill_demoted_count += bundle.demoted_skill_count;
            if bundle.role.is_some() {
                role_count += 1;
            }
        }

        // Cache sources name restored nodes, so they are written after every
        // node row exists and before the per-node bindings are assigned.
        Self::replace_n3_cache_sources_tx(&transaction, &data.n3_cache_sources)?;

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
            Self::replace_node_identity_bindings_tx(
                &transaction,
                &bundle.node.id,
                bundle.inspection_source.as_ref(),
                bundle.identity_witness.as_ref(),
            )?;
            Self::replace_node_identity_watches_tx(
                &transaction,
                &bundle.node.id,
                &bundle.identity_watches,
            )?;
            identity_watch_count += bundle.identity_watches.len();
            if bundle.inspection_source.is_some() {
                inspection_source_count += 1;
            }
            if bundle.identity_witness.is_some() {
                identity_witness_count += 1;
            }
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
            runtime_installation_count: data.runtime_installations.len(),
            runtime_signer_profile_count: data.runtime_signer_profiles.len(),
            neo_wallet_profile_count: data.neo_wallet_profiles.len(),
            fast_sync_snapshot_count: data.fast_sync_snapshots.len(),
            neofs_monitor_count: data.neofs_monitors.len(),
            n3_cache_source_count: data.n3_cache_sources.len(),
            event_count,
            agent_count,
            healing_grant_withheld_count,
            skill_count,
            skill_demoted_count,
            label_count,
            restart_hold_count,
            runtime_pin_count,
            inspection_source_count,
            identity_witness_count,
            identity_watch_count,
        })
    }

    /// Refuse an archive that would give one port to two nodes.
    ///
    /// The archive validates uniqueness among its own nodes, but a restore
    /// keeps the nodes the archive does not name, and both the node editor and
    /// the network update path require ports to be unique across the whole
    /// workspace. Restoring over such a target used to insert a second node on
    /// a port an untouched node still holds. A port held by a node the archive
    /// does replace does not count: that node is about to be rewritten, so two
    /// restored nodes may swap ports.
    fn ensure_restored_ports_are_free_tx(
        transaction: &rusqlite::Transaction<'_>,
        restored: &[RestoredNodeBundle],
    ) -> Result<()> {
        let restored_ids: std::collections::BTreeSet<&str> = restored
            .iter()
            .map(|bundle| bundle.node.id.as_str())
            .collect();
        let mut statement =
            transaction.prepare("SELECT id, name, rpc_port, p2p_port, ws_port FROM nodes")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u16>(2)?,
                row.get::<_, u16>(3)?,
                row.get::<_, Option<u16>>(4)?,
            ))
        })?;
        let mut claims: std::collections::BTreeMap<u16, (String, &'static str)> =
            std::collections::BTreeMap::new();
        for row in rows {
            let (id, name, rpc_port, p2p_port, ws_port) = row?;
            if restored_ids.contains(id.as_str()) {
                continue;
            }
            for (label, port) in non_zero_node_ports(rpc_port, p2p_port, ws_port) {
                // An untouched pair that already collides is not made worse by
                // this restore; only a port a restored node would take matters.
                claims.entry(port).or_insert((name.clone(), label));
            }
        }
        for bundle in restored {
            let node = &bundle.node;
            for (label, port) in non_zero_node_ports(node.rpc_port, node.p2p_port, node.ws_port) {
                if let Some((holder, holder_label)) =
                    claims.insert(port, (node.name.clone(), label))
                {
                    anyhow::bail!(
                        "cannot restore node {}: {label} port {port} is already reserved by {holder} ({holder_label}); a workspace has to keep ports unique across its nodes",
                        node.name
                    );
                }
            }
        }
        Ok(())
    }

    /// Replace a node's agent association and stored procedures.
    ///
    /// Whatever the target held for this node goes first, so a restore that
    /// carries no agent leaves none behind rather than keeping a grant the
    /// archive does not describe. The association is written with the
    /// healing grant off whatever the archive recorded, and with no heartbeat
    /// and no version: the restored workspace has heard from no agent, and a
    /// row that says otherwise is a measurement it never took. The procedures
    /// keep the review state they were stored with: the restored workspace
    /// holds no agent credential, so nothing can follow one until an
    /// operator issues one.
    fn restore_node_hermes_tx(
        transaction: &rusqlite::Transaction<'_>,
        node_id: &str,
        agent: Option<&RestoredHermesAgent>,
        skills: &[crate::agents::hermes_skill::HermesSkill],
    ) -> Result<()> {
        transaction.execute(
            "DELETE FROM node_hermes_agents WHERE node_id = ?1",
            params![node_id],
        )?;
        transaction.execute(
            "DELETE FROM hermes_skills WHERE node_id = ?1",
            params![node_id],
        )?;
        if let Some(agent) = agent {
            transaction
                .execute(
                    "INSERT INTO node_hermes_agents (node_id, enabled, autonomous_healing, last_heartbeat, agent_version)
                     VALUES (?1, ?2, 0, NULL, '')",
                    params![node_id, i32::from(agent.enabled)],
                )
                .with_context(|| {
                    format!("failed to restore the agent registration of node {node_id}")
                })?;
        }
        for skill in skills {
            let steps = serde_json::to_string(&skill.steps)
                .with_context(|| format!("failed to encode the steps of procedure {}", skill.id))?;
            // A procedure id is the primary key of the whole table, so an id the
            // target already holds under another node fails here. The restore is
            // one transaction, so nothing is half-written; the context names the
            // row an operator has to look at.
            transaction
                .execute(
                    "INSERT INTO hermes_skills (id, node_id, name, description, steps, origin, state, rationale, created_at_unix, updated_at_unix, use_count, helped_count, last_used_at_unix)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                    params![
                        &skill.id,
                        node_id,
                        skill.name.trim(),
                        skill.description.trim(),
                        steps,
                        skill.origin.as_str(),
                        skill.state.as_str(),
                        &skill.rationale,
                        skill.created_at_unix,
                        skill.updated_at_unix,
                        skill.use_count,
                        skill.helped_count,
                        skill.last_used_at_unix,
                    ],
                )
                .with_context(|| {
                    format!("failed to restore procedure {} for node {node_id}", skill.id)
                })?;
        }
        Ok(())
    }
}

/// The ports a node binds, minus the zero sentinel an RPC-disabled node stores.
fn non_zero_node_ports(
    rpc_port: u16,
    p2p_port: u16,
    ws_port: Option<u16>,
) -> Vec<(&'static str, u16)> {
    let mut ports = vec![("RPC", rpc_port), ("P2P", p2p_port)];
    if let Some(port) = ws_port {
        ports.push(("WebSocket", port));
    }
    ports.retain(|(_, port)| *port != 0);
    ports
}
