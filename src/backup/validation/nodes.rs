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
    repository::RestoredIdentityBinding,
    types::{ChainFamily, NodeConfig, NodeType},
};

#[derive(Default)]
struct ValidationIndex {
    node_ids: BTreeSet<String>,
    ports: BTreeMap<u16, (String, &'static str)>,
    wallet_profiles: BTreeMap<String, String>,
    signer_keys: BTreeMap<(String, String), String>,
    skill_ids: BTreeSet<String>,
    nodes: BTreeMap<String, (NodeType, u16)>,
}

pub(super) fn validate_backup_nodes(backup: &WorkspaceBackup) -> Result<BackupValidationCounts> {
    let mut index = ValidationIndex::default();
    let mut counts = BackupValidationCounts::default();
    let known_node_ids: BTreeSet<String> = backup
        .nodes
        .iter()
        .map(|node| node.id.trim().to_string())
        .collect();

    for node_backup in &backup.nodes {
        validate_backup_node(node_backup, &known_node_ids, &mut index, &mut counts)?;
    }
    validate_n3_cache_sources(backup, &index.nodes)?;
    counts.n3_cache_source_count = backup.n3_cache_sources.len();

    Ok(counts)
}

fn validate_n3_cache_sources(
    backup: &WorkspaceBackup,
    nodes: &BTreeMap<String, (NodeType, u16)>,
) -> Result<()> {
    let mut magics = BTreeSet::new();
    let mut node_ids = BTreeSet::new();
    for source in &backup.n3_cache_sources {
        let restored = crate::backup::restore::restored_n3_cache_source(source)?;
        anyhow::ensure!(
            magics.insert(restored.magic),
            "backup has duplicate automatic cache source network {}",
            restored.magic
        );
        anyhow::ensure!(
            node_ids.insert(restored.node_id.clone()),
            "backup uses node {} as the automatic cache source for two networks",
            restored.node_id
        );
        let Some((node_type, rpc_port)) = nodes.get(&restored.node_id) else {
            anyhow::bail!(
                "backup automatic cache source {} is not a node in this archive",
                restored.node_id
            );
        };
        anyhow::ensure!(
            node_type.family() == ChainFamily::NeoN3,
            "backup automatic cache source {} is not a Neo N3 node",
            restored.node_id
        );
        anyhow::ensure!(
            *rpc_port > 0,
            "backup automatic cache source {} has RPC disabled",
            restored.node_id
        );
    }
    Ok(())
}

fn validate_backup_node(
    node_backup: &NodeBackup,
    known_node_ids: &BTreeSet<String>,
    index: &mut ValidationIndex,
    counts: &mut BackupValidationCounts,
) -> Result<()> {
    insert_unique_value(&mut index.node_ids, "node id", node_backup.id.trim())?;
    let RestoredNode {
        node,
        plugins,
        plugin_installations,
        bindings,
        hermes,
        labels,
        peers: _,
        restart_hold,
        runtime_pin,
    } = restored_node(node_backup)?;
    index
        .nodes
        .insert(node.id.clone(), (node.node_type, node.rpc_port));
    validate_node_plugin_inventory(&node, &plugins, &plugin_installations)?;
    validate_node_hermes(&node, &hermes, &mut index.skill_ids)?;
    validate_node_ports_are_unique(&node, &mut index.ports)?;
    if let Some(wallet_id) = bindings.wallet_profile_id {
        if let Some(existing_node) = index
            .wallet_profiles
            .insert(wallet_id.clone(), node.name.clone())
        {
            anyhow::bail!(
                "duplicate backup wallet profile {wallet_id}: assigned to both {existing_node} and {}",
                node.name
            );
        }
    }
    if let Some(signer_key) = bindings.signer_key {
        let key = (signer_key.backend_id.clone(), signer_key.key_id.clone());
        if let Some(existing_node) = index.signer_keys.insert(key, node.name.clone()) {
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
    if let Some(binding) = &bindings.inspection_source {
        validate_identity_source_reference(&node, binding, known_node_ids, "inspection source")?;
        counts.inspection_source_count += 1;
    }
    if let Some(binding) = &bindings.identity_witness {
        validate_identity_source_reference(&node, binding, known_node_ids, "identity witness")?;
        counts.identity_witness_count += 1;
    }
    anyhow::ensure!(
        bindings.identity_watches.len() <= 32,
        "backup node {} has more than 32 identity watches",
        node.name
    );
    let mut watches = BTreeSet::new();
    for watch in &bindings.identity_watches {
        anyhow::ensure!(
            watches.insert((watch.duty.clone(), watch.fingerprint.clone())),
            "backup node {} has a duplicate identity watch {}/{}",
            node.name,
            watch.duty,
            watch.fingerprint
        );
    }
    counts.identity_watch_count += bindings.identity_watches.len();
    if let (Some(inspection), Some(witness)) =
        (&bindings.inspection_source, &bindings.identity_witness)
    {
        anyhow::ensure!(
            inspection.source_id != witness.source_id,
            "backup node {} uses the same node {} as both inspection source and identity witness",
            node.name,
            inspection.source_id
        );
        anyhow::ensure!(
            inspection.magic == witness.magic && inspection.genesis == witness.genesis,
            "backup node {} inspection source and identity witness disagree on chain identity",
            node.name
        );
    }
    Ok(())
}

fn validate_identity_source_reference(
    node: &NodeConfig,
    binding: &RestoredIdentityBinding,
    known_node_ids: &BTreeSet<String>,
    role: &str,
) -> Result<()> {
    anyhow::ensure!(
        known_node_ids.contains(binding.source_id.trim()),
        "backup node {} {role} {} is not a node in this archive",
        node.name,
        binding.source_id
    );
    anyhow::ensure!(
        binding.source_id.trim() != node.id,
        "backup node {} names itself as its {role}",
        node.name
    );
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
