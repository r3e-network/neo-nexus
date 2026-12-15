use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;

use super::{counts::BackupValidationCounts, uniqueness::insert_unique_value};
use crate::{
    backup::{
        restore::{restored_node, RestoredNode, RestoredNodeHermes},
        schema::{NodeBackup, WorkspaceBackup},
    },
    catalog::PluginState,
    plugins::PluginInstallation,
    types::NodeConfig,
};

pub(super) fn validate_backup_nodes(backup: &WorkspaceBackup) -> Result<BackupValidationCounts> {
    let mut node_ids = BTreeSet::new();
    let mut ports = BTreeMap::new();
    let mut wallet_profiles = BTreeMap::new();
    let mut signer_keys = BTreeMap::new();
    let mut skill_ids = BTreeSet::new();
    let mut counts = BackupValidationCounts::default();

    for node_backup in &backup.nodes {
        validate_backup_node(
            node_backup,
            &mut node_ids,
            &mut ports,
            &mut wallet_profiles,
            &mut signer_keys,
            &mut skill_ids,
            &mut counts,
        )?;
    }

    Ok(counts)
}

fn validate_backup_node(
    node_backup: &NodeBackup,
    node_ids: &mut BTreeSet<String>,
    ports: &mut BTreeMap<u16, (String, &'static str)>,
    wallet_profiles: &mut BTreeMap<String, String>,
    signer_keys: &mut BTreeMap<(String, String), String>,
    skill_ids: &mut BTreeSet<String>,
    counts: &mut BackupValidationCounts,
) -> Result<()> {
    insert_unique_value(node_ids, "node id", node_backup.id.trim())?;
    let RestoredNode {
        node,
        plugins,
        plugin_installations,
        bindings,
        hermes,
        labels,
        restart_hold,
        runtime_pin,
    } = restored_node(node_backup)?;
    validate_node_plugin_inventory(&node, &plugins, &plugin_installations)?;
    validate_node_hermes(&node, &hermes, skill_ids)?;
    validate_node_ports_are_unique(&node, ports)?;
    if let Some(wallet_id) = bindings.wallet_profile_id {
        if let Some(existing_node) = wallet_profiles.insert(wallet_id.clone(), node.name.clone()) {
            anyhow::bail!(
                "duplicate backup wallet profile {wallet_id}: assigned to both {existing_node} and {}",
                node.name
            );
        }
    }
    if let Some(signer_key) = bindings.signer_key {
        let key = (signer_key.backend_id.clone(), signer_key.key_id.clone());
        if let Some(existing_node) = signer_keys.insert(key, node.name.clone()) {
            anyhow::bail!(
                "duplicate backup signer key {}/{}: assigned to both {existing_node} and {}",
                signer_key.backend_id,
                signer_key.key_id,
                node.name
            );
        }
    }
    counts.plugin_state_count += plugins.len();
    counts.plugin_installation_count += plugin_installations.len();
    if hermes.agent.is_some() {
        counts.agent_count += 1;
    }
    if hermes
        .agent
        .as_ref()
        .is_some_and(|agent| agent.healing_grant_withheld)
    {
        counts.healing_grant_withheld_count += 1;
    }
    counts.skill_count += hermes.skills.len();
    counts.skill_demoted_count += hermes.demoted_skill_count;
    if !labels.is_empty() {
        counts.label_count += 1;
    }
    if restart_hold.is_some() {
        counts.restart_hold_count += 1;
    }
    if runtime_pin.is_some() {
        counts.runtime_pin_count += 1;
    }
    Ok(())
}

/// What an archive's agent and procedures must satisfy before it is applied.
///
/// `hermes_skills.id` is the primary key of the whole table, so two nodes
/// carrying one id would fail halfway through the restore on a constraint
/// error naming nothing an operator can act on. The name index is per node
/// and compared without regard to case, so a second procedure whose name
/// differs only in case would shadow the first in the list an agent chooses
/// from. Both are refused here, where the message can say which archive row
/// is at fault.
fn validate_node_hermes(
    node: &NodeConfig,
    hermes: &RestoredNodeHermes,
    skill_ids: &mut BTreeSet<String>,
) -> Result<()> {
    let mut names = BTreeSet::new();
    for skill in &hermes.skills {
        insert_unique_value(skill_ids, "skill id", skill.id.trim())?;
        if !names.insert(skill.name.trim().to_ascii_lowercase()) {
            anyhow::bail!(
                "backup node {} has duplicate skill name {}",
                node.name,
                skill.name.trim()
            );
        }
    }
    Ok(())
}

fn validate_node_plugin_inventory(
    node: &NodeConfig,
    plugins: &[PluginState],
    plugin_installations: &[PluginInstallation],
) -> Result<()> {
    let mut plugin_ids = BTreeSet::new();
    for plugin in plugins {
        let plugin_id = plugin.plugin_id.to_string();
        if !plugin_ids.insert(plugin_id.clone()) {
            anyhow::bail!(
                "backup node {} has duplicate plugin state {}",
                node.name,
                plugin_id
            );
        }
    }

    let mut installation_ids = BTreeSet::new();
    for installation in plugin_installations {
        if installation.node_id != node.id {
            anyhow::bail!(
                "backup node {} has plugin installation for another node {}",
                node.name,
                installation.node_id
            );
        }
        let plugin_id = installation.plugin_id.to_string();
        if !installation_ids.insert(plugin_id.clone()) {
            anyhow::bail!(
                "backup node {} has duplicate plugin installation {}",
                node.name,
                plugin_id
            );
        }
    }

    Ok(())
}

fn validate_node_ports_are_unique(
    node: &NodeConfig,
    ports: &mut BTreeMap<u16, (String, &'static str)>,
) -> Result<()> {
    for (label, port) in backup_node_ports(node) {
        if let Some((existing_node, existing_label)) =
            ports.insert(port, (node.name.clone(), label))
        {
            anyhow::bail!(
                "duplicate backup node port {port}: {existing_node} {existing_label} conflicts with {} {label}",
                node.name
            );
        }
    }
    Ok(())
}

fn backup_node_ports(node: &NodeConfig) -> Vec<(&'static str, u16)> {
    let mut ports = vec![("RPC", node.rpc_port), ("P2P", node.p2p_port)];
    if let Some(port) = node.ws_port {
        ports.push(("WS", port));
    }
    // Zero is the sentinel a node stores when RPC is disabled, not a port it
    // binds. Two nodes with RPC off both carry zero and do not collide;
    // treating it as a port rejected the archive the workspace itself had
    // just written. A zero P2P or WebSocket port is still refused by
    // `validate_node_config` before this list is read.
    ports.retain(|(_, port)| *port != 0);
    ports
}
