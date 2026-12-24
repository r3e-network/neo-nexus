use anyhow::{Context, Result};

use crate::{
    agents::hermes_skill::HermesSkill,
    catalog::PluginState,
    plugins::PluginInstallation,
    repository::Repository,
    types::{NodeConfig, NodeStatus},
};

use super::super::schema::{
    HermesAgentBackup, HermesSkillBackup, NodeBackup, NodeIdentitySourceBackup,
    NodeIdentityWatchBackup, NodeLabelsBackup, NodePeerBackup, NodeRestartHoldBackup,
    NodeRuntimePinBackup, NodeSignerKeyBackup, PluginBackup, PluginInstallationBackup,
};

pub(in crate::backup) fn node_backup(
    repository: &Repository,
    node: NodeConfig,
) -> Result<NodeBackup> {
    let retained_runtime = repository.quarantined_runtime_spec(&node.id)?;
    let plugins = repository
        .list_plugin_states(&node.id)?
        .into_iter()
        .map(plugin_backup)
        .collect();
    let plugin_installations = repository
        .list_plugin_installations(&node.id)?
        .into_iter()
        .map(plugin_installation_backup)
        .collect();

    // Duty and wallet binding travel with the node: regenerating a config
    // without them turns a consensus node back into a relay.
    let role = repository
        .load_node_role(&node.id)?
        .map(|role| role.persist_key().to_string());
    let wallet_profile_id = repository.load_node_wallet(&node.id)?;
    let signer_key = repository
        .load_node_signer_key(&node.id)?
        .map(|key| NodeSignerKeyBackup {
            backend_id: key.backend_id,
            key_id: key.key_id,
        });

    // The agent and the procedures it may follow travel with the node: an
    // archive that dropped them would restore an instance whose copilot is
    // un-enrolled and has forgotten everything it was taught.
    let agent = repository
        .load_hermes_agent(&node.id)?
        .map(|association| HermesAgentBackup {
            enabled: association.enabled,
            autonomous_healing: association.autonomous_healing,
            last_heartbeat_unix: association.last_heartbeat_unix,
            agent_version: association.agent_version,
        });
    let skills = repository
        .list_hermes_skills(&node.id)?
        .into_iter()
        .map(skill_backup)
        .collect::<Result<Vec<_>>>()?;

    let labels = repository.load_node_labels(&node.id)?;
    let peers = repository
        .load_node_peers(&node.id)?
        .into_iter()
        .map(|peer| NodePeerBackup {
            kind: peer.kind.as_str().to_string(),
            address: peer.address,
            note: peer.note,
        })
        .collect();
    let restart_hold = repository
        .node_restart_hold(&node.id)?
        .map(|(held_at_unix, reason)| NodeRestartHoldBackup {
            held_at_unix,
            reason,
        });
    let runtime_pin = repository
        .runtime_pin(&node.id)?
        .map(|pin| NodeRuntimePinBackup {
            reason: pin.reason,
            at_unix: pin.at_unix,
        });
    let inspection_source = repository
        .inspection_source(&node.id)?
        .map(identity_source_backup);
    let identity_witness = repository
        .identity_witness(&node.id)?
        .map(identity_source_backup);
    let identity_watches = repository
        .identity_watches(&node.id)?
        .into_iter()
        .map(|watch| NodeIdentityWatchBackup {
            duty: watch.duty.slug().to_string(),
            fingerprint: watch.fingerprint,
        })
        .collect();

    let (binary_path, args) = retained_runtime
        .map(|runtime| (runtime.binary_path, runtime.args))
        .unwrap_or_else(|| (node.binary_path.clone(), node.args.clone()));

    Ok(NodeBackup {
        id: node.id,
        name: node.name,
        node_type: node.node_type.to_string(),
        network: node.network.to_string(),
        binary_path: binary_path.display().to_string(),
        args,
        runtime_version: node.runtime_version,
        storage_engine: node.storage_engine.to_string(),
        rpc_port: node.rpc_port,
        p2p_port: node.p2p_port,
        ws_port: node.ws_port,
        status: backup_status(node.status),
        pid: node.pid,
        plugins,
        plugin_installations,
        role,
        wallet_profile_id,
        agent,
        skills,
        signer_key,
        labels: NodeLabelsBackup {
            environment: labels.environment,
            owner: labels.owner,
            tags: labels.tags,
        },
        peers,
        restart_hold,
        runtime_pin,
        inspection_source,
        identity_witness,
        identity_watches,
    })
}

fn identity_source_backup(source: crate::core::inspection::Source) -> NodeIdentitySourceBackup {
    NodeIdentitySourceBackup {
        source_id: source.id,
        magic: source.magic,
        genesis: source.genesis,
        generation: source.generation,
    }
}

fn plugin_backup(plugin: PluginState) -> PluginBackup {
    PluginBackup {
        plugin_id: plugin.plugin_id.to_string(),
        enabled: plugin.enabled,
    }
}

fn plugin_installation_backup(installation: PluginInstallation) -> PluginInstallationBackup {
    PluginInstallationBackup {
        plugin_id: installation.plugin_id.to_string(),
        installed_path: installation.installed_path.display().to_string(),
        manifest_path: installation.manifest_path.display().to_string(),
        source_path: installation.source_path.display().to_string(),
        sha256: installation.sha256,
        package_bytes: installation.package_bytes,
        installed_files: installation.installed_files,
        expanded_bytes: installation.expanded_bytes,
        installed_at_unix: installation.installed_at_unix,
    }
}

fn skill_backup(skill: HermesSkill) -> Result<HermesSkillBackup> {
    Ok(HermesSkillBackup {
        id: skill.id,
        name: skill.name,
        description: skill.description,
        steps: serde_json::to_string(&skill.steps)
            .context("failed to encode the steps of a skill")?,
        origin: skill.origin.as_str().to_string(),
        state: skill.state.as_str().to_string(),
        rationale: skill.rationale,
        created_at_unix: skill.created_at_unix,
        updated_at_unix: skill.updated_at_unix,
        use_count: skill.use_count,
        helped_count: skill.helped_count,
        last_used_at_unix: skill.last_used_at_unix,
    })
}

fn backup_status(status: NodeStatus) -> String {
    status.to_string()
}
