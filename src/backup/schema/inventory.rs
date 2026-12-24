use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeBackup {
    pub id: String,
    pub name: String,
    pub node_type: String,
    pub network: String,
    pub binary_path: String,
    pub args: Vec<String>,
    pub runtime_version: String,
    pub storage_engine: String,
    pub rpc_port: u16,
    pub p2p_port: u16,
    pub ws_port: Option<u16>,
    pub status: String,
    pub pid: Option<u32>,
    pub plugins: Vec<PluginBackup>,
    #[serde(default)]
    pub plugin_installations: Vec<PluginInstallationBackup>,
    /// The duty this node performs, if any.
    ///
    /// A backup that omitted it restored a fleet whose configs regenerate as
    /// plain relays, while the import summary reported the nodes as fully
    /// restored — silent, because no counter existed to come back zero.
    /// `default` keeps backups taken before this field readable.
    #[serde(default)]
    pub role: Option<String>,
    /// The wallet profile this node's signing services use, by profile id. The
    /// password is never in the workspace, so it is not in the backup either.
    #[serde(default)]
    pub wallet_profile_id: Option<String>,
    /// Complete node-specific application signer route. Keeping backend and
    /// key together prevents restore from reintroducing a profile default.
    #[serde(default)]
    pub signer_key: Option<NodeSignerKeyBackup>,
    /// The guest agent this node had, if any.
    #[serde(default)]
    pub agent: Option<HermesAgentBackup>,
    /// The procedures stored for this node's agent.
    #[serde(default)]
    pub skills: Vec<HermesSkillBackup>,
    /// Operator-assigned grouping labels (environment, owner, tags).
    ///
    /// Labels live in their own table and are not part of the node row, so an
    /// archive that did not carry them restored a fleet with every label gone
    /// while the summary reported the nodes as fully restored. `default` keeps
    /// archives written before this field readable; such an archive has no
    /// labels and restores none, exactly as it has no duty.
    #[serde(default)]
    pub labels: NodeLabelsBackup,
    /// Operator-configured peers and oracle RPC endpoints for this node.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<NodePeerBackup>,
    /// The operator's per-node exemption from automatic restart, if it was
    /// held when the archive was taken.
    ///
    /// A hold restricts automation rather than granting it, so restoring it
    /// keeps the operator's decision: a node held while it was being inspected
    /// must not come back eligible for the watchdog to relaunch. An archive
    /// that carries none clears any hold the overwritten node had, matching
    /// how the archive replaces the node's other settings.
    #[serde(default)]
    pub restart_hold: Option<NodeRestartHoldBackup>,
    /// The operator's runtime pin, if the node was excluded from scheduled
    /// upgrades when the archive was taken.
    ///
    /// A pin is an operator decision to keep scheduled upgrades off this node.
    /// An archive that omitted it restored a pinned node eligible for the next
    /// upgrade wave while the summary reported the node fully restored.
    #[serde(default)]
    pub runtime_pin: Option<NodeRuntimePinBackup>,
    /// The independent N3 node this node reads identity and consensus evidence
    /// from, if one was selected.
    #[serde(default)]
    pub inspection_source: Option<NodeIdentitySourceBackup>,
    /// The second independent N3 node that must agree before identity checks
    /// pass, if one was selected.
    #[serde(default)]
    pub identity_witness: Option<NodeIdentitySourceBackup>,
    /// Identities this node watches for membership changes.
    #[serde(default)]
    pub identity_watches: Vec<NodeIdentityWatchBackup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeIdentityWatchBackup {
    pub duty: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeIdentitySourceBackup {
    pub source_id: String,
    pub magic: u32,
    pub genesis: String,
    pub generation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeRuntimePinBackup {
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeRestartHoldBackup {
    #[serde(default)]
    pub held_at_unix: u64,
    #[serde(default)]
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeLabelsBackup {
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodePeerBackup {
    pub kind: String,
    pub address: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeSignerKeyBackup {
    pub backend_id: String,
    pub key_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginBackup {
    pub plugin_id: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInstallationBackup {
    pub plugin_id: String,
    pub installed_path: String,
    pub manifest_path: String,
    pub source_path: String,
    pub sha256: String,
    pub package_bytes: u64,
    pub installed_files: usize,
    pub expanded_bytes: u64,
    pub installed_at_unix: u64,
}

/// The guest agent a node had, if it had one.
///
/// An archive that omitted it restored an instance whose copilot was
/// silently un-enrolled, while the import summary reported the node as
/// fully restored — a loss nothing in the file revealed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HermesAgentBackup {
    pub enabled: bool,
    /// The autonomous-healing grant the agent held.
    ///
    /// Recorded so an archive says what the workspace had, and never
    /// restored: handing a machine the authority to restart a validator
    /// back is a decision an operator makes on the restored workspace, not
    /// one an archive makes for them.
    pub autonomous_healing: bool,
    /// The last heartbeat the source workspace recorded, and the version that
    /// came with it.
    ///
    /// Carried because an archive should say what the workspace had, and never
    /// restored: a heartbeat is a report from an agent, and the restored
    /// workspace has heard from none.
    pub last_heartbeat_unix: Option<i64>,
    pub agent_version: String,
}

/// One procedure stored for a node's agent.
///
/// The steps travel as the JSON array the workspace stores them as, so the
/// archive keeps the exact bytes a reviewed procedure was made of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HermesSkillBackup {
    pub id: String,
    pub name: String,
    pub description: String,
    pub steps: String,
    pub origin: String,
    pub state: String,
    pub rationale: String,
    pub created_at_unix: i64,
    pub updated_at_unix: i64,
    pub use_count: i64,
    pub helped_count: i64,
    pub last_used_at_unix: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventBackup {
    pub id: i64,
    pub occurred_at_unix: u64,
    pub node_id: Option<String>,
    pub node_name: Option<String>,
    pub kind: String,
    pub severity: String,
    pub message: String,
}
