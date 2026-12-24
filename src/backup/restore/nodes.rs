use std::{path::PathBuf, str::FromStr};

use anyhow::{Context, Result};

use crate::{
    agents::hermes_skill::{HermesSkill, HermesSkillOrigin, HermesSkillState, HermesSkillStep},
    catalog::{PluginId, PluginState},
    plugins::PluginInstallation,
    repository::{
        validate_node_config, RestoredHermesAgent, RestoredIdentityBinding, RestoredIdentityWatch,
    },
    roles::NodeRole,
    signing::SignerKeyRef,
    types::{
        validate_node_id, validate_node_peers, Network, NodeConfig, NodeLabels, NodePeer,
        NodePeerKind, NodeStatus, NodeType, StorageEngine,
    },
};

use super::super::schema::{HermesSkillBackup, NodeBackup, PluginInstallationBackup};

/// The agent and the procedures a node had, restored alongside it.
pub(in crate::backup) struct RestoredNodeHermes {
    pub(in crate::backup) agent: Option<RestoredHermesAgent>,
    pub(in crate::backup) skills: Vec<HermesSkill>,
    /// Procedures the archive held enabled that this build cannot run, and
    /// that are therefore restored proposed.
    pub(in crate::backup) demoted_skill_count: usize,
}

/// A node's duty and wallet binding, restored alongside it.
///
/// An absent or empty role restores as no duty, but a non-empty role this build
/// cannot name fails the import with the node and value named. Folding it into
/// `None` restored a validator as a plain relay and cleared whatever duty the
/// target held, silently.
pub(in crate::backup) struct RestoredNodeBindings {
    pub(in crate::backup) role: Option<NodeRole>,
    pub(in crate::backup) wallet_profile_id: Option<String>,
    pub(in crate::backup) signer_key: Option<SignerKeyRef>,
    pub(in crate::backup) inspection_source: Option<RestoredIdentityBinding>,
    pub(in crate::backup) identity_witness: Option<RestoredIdentityBinding>,
    pub(in crate::backup) identity_watches: Vec<RestoredIdentityWatch>,
}

/// Everything one archive node restores into: the node itself, its plugin
/// switches and installed packages, its bindings, and the agent with the
/// procedures stored for it.
///
/// A struct rather than a tuple, because what a node brings back grows every
/// time a table stops being lost, and a tuple that grows by one field breaks
/// every caller that reads it.
pub(in crate::backup) struct RestoredNode {
    pub(in crate::backup) node: NodeConfig,
    pub(in crate::backup) plugins: Vec<PluginState>,
    pub(in crate::backup) plugin_installations: Vec<PluginInstallation>,
    pub(in crate::backup) bindings: RestoredNodeBindings,
    pub(in crate::backup) hermes: RestoredNodeHermes,
    pub(in crate::backup) labels: NodeLabels,
    pub(in crate::backup) peers: Vec<NodePeer>,
    /// The per-node restart hold, as `(held_at_unix, reason)`.
    pub(in crate::backup) restart_hold: Option<(u64, String)>,
    /// The operator's runtime pin, as `(reason, at_unix)`.
    pub(in crate::backup) runtime_pin: Option<(String, u64)>,
}

pub(in crate::backup) fn restored_node(backup: &NodeBackup) -> Result<RestoredNode> {
    validate_node_id(&backup.id)
        .with_context(|| format!("backup node {} has an unsafe id", backup.name))?;

    let _backup_status = NodeStatus::from_str(&backup.status)
        .with_context(|| format!("backup node {} has invalid status", backup.id))?;
    let plugins = backup
        .plugins
        .iter()
        .map(restored_plugin_state)
        .collect::<Result<Vec<_>>>()?;
    let plugin_installations = backup
        .plugin_installations
        .iter()
        .map(|installation| restored_plugin_installation(&backup.id, installation))
        .collect::<Result<Vec<_>>>()?;

    let node = NodeConfig {
        id: backup.id.clone(),
        name: backup.name.clone(),
        node_type: NodeType::from_str(&backup.node_type)
            .with_context(|| format!("backup node {} has invalid runtime", backup.id))?,
        network: Network::from_str(&backup.network)
            .with_context(|| format!("backup node {} has invalid network", backup.id))?,
        binary_path: PathBuf::from(&backup.binary_path),
        args: backup.args.clone(),
        runtime_version: backup.runtime_version.clone(),
        storage_engine: StorageEngine::from_str(&backup.storage_engine)
            .with_context(|| format!("backup node {} has invalid storage", backup.id))?,
        rpc_port: backup.rpc_port,
        p2p_port: backup.p2p_port,
        ws_port: backup.ws_port,
        status: NodeStatus::Stopped,
        pid: None,
    };
    validate_node_config(&node)?;

    let hermes = restored_hermes(backup)?;

    let bindings = RestoredNodeBindings {
        role: restored_role(&backup.id, backup.role.as_deref())?,
        wallet_profile_id: backup
            .wallet_profile_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(ToString::to_string),
        signer_key: backup
            .signer_key
            .as_ref()
            .map(|key| SignerKeyRef::new(&key.backend_id, &key.key_id))
            .transpose()
            .with_context(|| format!("backup node {} has an invalid signer binding", backup.id))?,
        inspection_source: restored_identity_binding(
            &backup.id,
            backup.inspection_source.as_ref(),
        )?,
        identity_witness: restored_identity_binding(&backup.id, backup.identity_witness.as_ref())?,
        identity_watches: backup
            .identity_watches
            .iter()
            .map(|watch| restored_identity_watch(&backup.id, watch))
            .collect::<Result<Vec<_>>>()?,
    };

    // Labels are stored as values an operator can also type in the form, so an
    // archive carrying a label the form would refuse is refused here with the
    // node named rather than written past the limits.
    let labels = NodeLabels::from_parts(
        &backup.labels.environment,
        &backup.labels.owner,
        &backup.labels.tags,
    )
    .with_context(|| format!("backup node {} has invalid grouping labels", backup.id))?;
    let raw_peers = backup
        .peers
        .iter()
        .map(|peer| {
            let kind = NodePeerKind::from_str(&peer.kind).with_context(|| {
                format!(
                    "backup node {} has an unsupported peer kind {:?}",
                    backup.id, peer.kind
                )
            })?;
            Ok(NodePeer {
                kind,
                address: peer.address.clone(),
                note: peer.note.clone(),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let peers = validate_node_peers(&raw_peers, Some(node.node_type))
        .with_context(|| format!("backup node {} has invalid configured peers", backup.id))?;
    let restart_hold = backup
        .restart_hold
        .as_ref()
        .map(|hold| (hold.held_at_unix, hold.reason.clone()));
    let runtime_pin = backup
        .runtime_pin
        .as_ref()
        .map(|pin| (pin.reason.clone(), pin.at_unix));

    Ok(RestoredNode {
        node,
        plugins,
        plugin_installations,
        bindings,
        hermes,
        labels,
        peers,
        restart_hold,
        runtime_pin,
    })
}

fn restored_role(node_id: &str, raw: Option<&str>) -> Result<Option<NodeRole>> {
    let Some(role) = raw.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    NodeRole::from_persist_key(role)
        .map(Some)
        .with_context(|| format!("backup node {node_id} has an unsupported duty {role:?}"))
}

fn restored_identity_watch(
    node_id: &str,
    watch: &super::super::schema::NodeIdentityWatchBackup,
) -> Result<RestoredIdentityWatch> {
    let duty = crate::core::identity::Duty::parse(&watch.duty).with_context(|| {
        format!(
            "backup node {node_id} has an invalid identity watch duty {}",
            watch.duty
        )
    })?;
    anyhow::ensure!(
        watch.fingerprint.len() == 32
            && watch
                .fingerprint
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit()),
        "backup node {node_id} has an invalid identity watch fingerprint"
    );
    Ok(RestoredIdentityWatch {
        duty: duty.slug().to_string(),
        fingerprint: watch.fingerprint.clone(),
    })
}

fn restored_identity_binding(
    node_id: &str,
    binding: Option<&super::super::schema::NodeIdentitySourceBackup>,
) -> Result<Option<RestoredIdentityBinding>> {
    let Some(binding) = binding else {
        return Ok(None);
    };
    validate_node_id(&binding.source_id)
        .with_context(|| format!("backup node {node_id} names an unsafe identity source id"))?;
    Ok(Some(RestoredIdentityBinding {
        source_id: binding.source_id.clone(),
        magic: binding.magic,
        genesis: binding.genesis.clone(),
        generation: binding.generation.clone(),
    }))
}

/// Read a node's agent and procedures out of the archive.
///
/// An origin or state this build does not know, steps that are not the JSON
/// the workspace stores, or a procedure that no longer fits the shape this
/// build accepts, all fail the import rather than restoring half of it: the
/// restore is one transaction, and a procedure that cannot be read back is
/// not one an agent may be offered.
fn restored_hermes(backup: &NodeBackup) -> Result<RestoredNodeHermes> {
    // The heartbeat and the version the archive recorded are not restored:
    // see `RestoredHermesAgent`. They stay in the archive, which is a record
    // of what the source workspace had.
    let agent = backup.agent.as_ref().map(|agent| RestoredHermesAgent {
        enabled: agent.enabled,
        healing_grant_withheld: agent.autonomous_healing,
    });
    // The same catalogue the enable path checks against, so a procedure an
    // operator could not switch on here is not restored switched on.
    let catalogue = crate::web::api::hermes_tools::catalogue(true);
    let mut demoted_skill_count = 0;
    let mut skills = Vec::with_capacity(backup.skills.len());
    for stored in &backup.skills {
        let mut skill = restored_skill(&backup.id, stored)?;
        if skill.state == HermesSkillState::Enabled
            && crate::web::api::hermes_skills::validate_steps(&catalogue, &skill.steps).is_err()
        {
            skill.state = HermesSkillState::Proposed;
            demoted_skill_count += 1;
        }
        skills.push(skill);
    }
    Ok(RestoredNodeHermes {
        agent,
        skills,
        demoted_skill_count,
    })
}

fn restored_skill(node_id: &str, backup: &HermesSkillBackup) -> Result<HermesSkill> {
    let id = backup.id.trim();
    anyhow::ensure!(
        !id.is_empty(),
        "backup node {node_id} has a skill with no id"
    );
    let steps: Vec<HermesSkillStep> = serde_json::from_str(&backup.steps).with_context(|| {
        format!("backup node {node_id} has skill {id} whose steps cannot be read")
    })?;
    let origin = HermesSkillOrigin::from_str(&backup.origin).with_context(|| {
        format!("backup node {node_id} has skill {id} with an unsupported origin")
    })?;
    let state = HermesSkillState::from_str(&backup.state).with_context(|| {
        format!("backup node {node_id} has skill {id} with an unsupported state")
    })?;
    let skill = HermesSkill {
        id: id.to_string(),
        node_id: node_id.to_string(),
        name: backup.name.trim().to_string(),
        description: backup.description.trim().to_string(),
        steps,
        origin,
        state,
        rationale: backup.rationale.clone(),
        created_at_unix: backup.created_at_unix,
        updated_at_unix: backup.updated_at_unix,
        use_count: backup.use_count,
        helped_count: backup.helped_count,
        last_used_at_unix: backup.last_used_at_unix,
    };
    skill
        .check_shape()
        .with_context(|| format!("backup node {node_id} has skill {id} this build cannot hold"))?;
    Ok(skill)
}

fn restored_plugin_state(backup: &super::super::schema::PluginBackup) -> Result<PluginState> {
    Ok(PluginState {
        plugin_id: PluginId::from_str(&backup.plugin_id)?,
        enabled: backup.enabled,
    })
}

fn restored_plugin_installation(
    node_id: &str,
    backup: &PluginInstallationBackup,
) -> Result<PluginInstallation> {
    let installation = PluginInstallation {
        node_id: node_id.to_string(),
        plugin_id: PluginId::from_str(&backup.plugin_id)?,
        installed_path: PathBuf::from(&backup.installed_path),
        manifest_path: PathBuf::from(&backup.manifest_path),
        source_path: PathBuf::from(&backup.source_path),
        sha256: backup.sha256.clone(),
        package_bytes: backup.package_bytes,
        installed_files: backup.installed_files,
        expanded_bytes: backup.expanded_bytes,
        installed_at_unix: backup.installed_at_unix,
    };
    validate_plugin_installation_backup(&installation)?;
    Ok(installation)
}

fn validate_plugin_installation_backup(installation: &PluginInstallation) -> Result<()> {
    if installation.node_id.trim().is_empty() {
        anyhow::bail!("backup plugin installation node id is required");
    }
    if installation.installed_path.as_os_str().is_empty() {
        anyhow::bail!("backup plugin installation installed path is required");
    }
    if installation.manifest_path.as_os_str().is_empty() {
        anyhow::bail!("backup plugin installation manifest path is required");
    }
    if installation.source_path.as_os_str().is_empty() {
        anyhow::bail!("backup plugin installation source path is required");
    }
    if !is_sha256_hex(&installation.sha256) {
        anyhow::bail!(
            "backup plugin installation {} has invalid SHA-256",
            installation.plugin_id
        );
    }
    if installation.package_bytes == 0 {
        anyhow::bail!(
            "backup plugin installation {} package bytes must be greater than 0",
            installation.plugin_id
        );
    }
    if installation.installed_files == 0 {
        anyhow::bail!(
            "backup plugin installation {} file count must be greater than 0",
            installation.plugin_id
        );
    }
    Ok(())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}
