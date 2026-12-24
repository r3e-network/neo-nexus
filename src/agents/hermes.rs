//! Hermes Agent association, telemetry, and scoped MCP configuration.
//!
//! Provides Nous Research Hermes Agent integration for autonomous node copilot
//! supervision, real-time metrics, and self-healing.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HermesAgentAssociation {
    pub node_id: String,
    pub enabled: bool,
    pub autonomous_healing: bool,
    pub last_heartbeat_unix: Option<i64>,
    /// The version the agent itself reported in a heartbeat, or empty when it
    /// has never reported one.
    ///
    /// Never filled in from a default. The console cannot see what is deployed
    /// on the agent host, so a version it invented is a measurement it never
    /// took — and an operator reads this to decide whether the copilot they are
    /// talking to is current.
    pub agent_version: String,
    /// Whether the workspace actually holds this association.
    ///
    /// `false` only on the stand-in [`Self::unenrolled`] builds for an instance
    /// with no association at all, so a renderer can tell "this instance has no
    /// agent" from "this instance's agent has not reported yet". Derived from
    /// the row's existence; never persisted.
    #[serde(default)]
    pub recorded: bool,
}

impl HermesAgentAssociation {
    /// The enrolment every path that turns an agent on creates: the copilot may
    /// read, probe and report, and may not restart or stop the node.
    ///
    /// Autonomous healing is a separate grant the instance page makes on its
    /// own. This constructor used to set it, so the editor's pre-checked box
    /// handed a machine the authority to restart a validator at the moment a
    /// node was created — while provisioning a token on a node with no
    /// association built the same record and then switched healing off, so one
    /// enrolment granted different authority depending on which surface
    /// performed it.
    pub fn enrolled(node_id: &str) -> Self {
        Self {
            node_id: node_id.to_string(),
            enabled: true,
            autonomous_healing: false,
            last_heartbeat_unix: None,
            agent_version: String::new(),
            recorded: true,
        }
    }

    /// What an instance with no agent association looks like: no copilot, and
    /// no standing permission to restart itself.
    pub fn unenrolled(node_id: &str) -> Self {
        Self {
            node_id: node_id.to_string(),
            enabled: false,
            autonomous_healing: false,
            last_heartbeat_unix: None,
            agent_version: String::new(),
            recorded: false,
        }
    }

    /// Whether the workspace holds an association for this instance, as opposed
    /// to the stand-in used when rendering one that does not.
    pub fn is_enrolled(&self) -> bool {
        self.recorded
    }

    /// A timestamp outside the elapsed Unix interval is not a recent ping.
    pub(crate) fn heartbeat_age_seconds(&self, current_unix: i64) -> Option<u64> {
        let last = u64::try_from(self.last_heartbeat_unix?).ok()?;
        u64::try_from(current_unix).ok()?.checked_sub(last)
    }

    pub fn is_alive(&self, current_unix: i64) -> bool {
        self.enabled
            && self
                .heartbeat_age_seconds(current_unix)
                .is_some_and(|age| age < 120)
    }

    /// The enrolment and heartbeat as inventories publish it.
    ///
    /// Shared by `/api/fleet` and the copilot workspace node tool so the two
    /// surfaces cannot describe the same association differently.
    pub fn summary(&self, current_unix: i64) -> HermesAgentSummary {
        HermesAgentSummary {
            enabled: self.enabled,
            autonomous_healing: self.autonomous_healing,
            last_heartbeat_unix: self.last_heartbeat_unix,
            agent_version: (!self.agent_version.is_empty()).then(|| self.agent_version.clone()),
            is_alive: self.is_alive(current_unix),
        }
    }
}

/// A node agent's enrolment and heartbeat reduced for inventories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HermesAgentSummary {
    pub enabled: bool,
    pub autonomous_healing: bool,
    pub last_heartbeat_unix: Option<i64>,
    pub agent_version: Option<String>,
    pub is_alive: bool,
}

/// Generates a ready-to-use Nous Research Hermes config.yaml snippet with scoped MCP transport.
pub fn generate_hermes_config_snippet(node_id: &str, node_name: &str, mcp_url: &str) -> String {
    let safe_name: String = node_name
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let mut safe_id: String = node_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if safe_id.is_empty() || !safe_id.chars().any(|c| c != '_') {
        safe_id = "node".to_string();
    }
    let quoted_url = serde_json::to_string(mcp_url).unwrap_or_else(|_| "\"\"".to_string());
    let safe_url_comment: String = node_id
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .collect();
    format!(
        r#"# Hermes Agent MCP Configuration for Node: {safe_name}
# Add this to your Hermes profile config.yaml:
mcp_servers:
  neonexus_{safe_id}:
    transport: http
    url: {quoted_url}
    headers:
      Authorization: "Bearer ${{NEONEXUS_AGENT_TOKEN}}"
    connect_timeout: 10
    tool_timeout: 30

# Capabilities granted to this agent. Scope of the credential is stated at the
# bottom of this file — read it before reusing an existing token.
# Reading this node:
# - get_node_status (process, chain-health verdict, restart hold, ports, signer
#   lease, RPC health and the block height the probe returned; peer count and
#   sync progress are not measured here — use get_peer_health and diagnose_node)
# - get_node_config (declarative specification, role, ports, storage engine, chain data directory, grouping labels)
# - get_node_logs (this instance's observation tail)
# - get_runtime_events (this instance's journal, including this agent's actions)
# - get_workspace_events, get_monitoring_health (workspace journal entries that
#   belong to no node, and which monitoring reads work right now; redacted)
# - diagnose_node (correlated evidence and next actions; changes nothing)
# - get_peer_health, get_mempool_status, query_node_rpc (live local JSON-RPC
#   probes and one curated read-only console method, journalled as an agent
#   console command)
# - get_alert_status, get_consensus_monitor, inspect_node_identity,
#   inspect_consensus_witnesses (alerting and chain-identity evidence)
# - check_config_drift, get_node_iac (managed config and launch manifests)
# - get_plugin_state (the plugin switches this workspace records for the node;
#   read from the workspace, so it does not prove a running instance loaded them)
# - get_role_capabilities (this node's recorded duty and every role's
#   availability for this client, read only)
# - get_upgrade_review, get_runtime_history, plan_runtime_change (this node's
#   version state; read only, nothing is executed)
# Acting on this node (all need the autonomous-healing grant):
# - restart_node, start_node (refused while an operator holds automatic
#   restarts of this node)
# - stop_node (graceful stop; releases ports)
# - smoke_test_node (bounded --version/--help probes on the installed binary, at
#   most 10 per hour; the running instance and its RPC are not tested)
# Managing its own skills (no grant needed):
# - list_skills, propose_skill, record_skill_outcome
# A skill is a stored procedure: an ordered list of tool calls this agent can
# already make. It grants nothing, and a proposal does nothing until an
# operator enables it on the instance page.
#
# The three lifecycle tools share a budget of 5 actions per hour, counted from
# this node's journal, so an operator's own restarts count towards it as well.
#
# Deliberately NOT granted: take_snapshot writes a whole-workspace backup
# covering every other instance, so it stays an operator action, and the MCP
# endpoint withholds every whole-workspace tool from a credential that is not an
# operator session.
#
# Scope of the token above: a token holding ONLY this instance's agent grant is
# refused on every route outside /api/nodes/{safe_url_comment}/, including other
# instances' logs and the fleet-wide endpoints. A token that ALSO holds a
# fleet-wide read grant is not confined — it can read /api/fleet and other
# instances' log tails — so mint a dedicated instance token rather than reusing
# one that was granted more.
"#
    )
}
