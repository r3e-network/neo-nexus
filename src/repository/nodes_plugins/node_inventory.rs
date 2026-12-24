//! One connection reads every per-node fact a fleet inventory needs.
//!
//! Opening SQLite runs connection setup every time, so a fleet endpoint that
//! called ten list helpers separately paid ten opens for one answer. Each table
//! is read through the same helper its standalone method uses, keeping one
//! parsing path while sharing the connection.

use std::collections::{BTreeMap, HashMap};

use anyhow::Context;

use super::*;
use crate::agents::HermesAgentAssociation;
use crate::observe::NodeHealth;
use crate::roles::NodeRole;
use crate::rpc_health::RpcHealthRecord;
use crate::signing::SignerKeyRef;
use crate::types::{NodeConfig, NodeLabels, NodePeer};

/// Every per-node fact the fleet API and the copilot node inventory publish.
#[derive(Debug)]
pub struct WorkspaceNodeInventory {
    pub nodes: Vec<NodeConfig>,
    pub roles: HashMap<String, NodeRole>,
    pub labels: HashMap<String, NodeLabels>,
    pub peers: HashMap<String, Vec<NodePeer>>,
    pub node_wallets: BTreeMap<String, String>,
    pub signer_bindings: BTreeMap<String, SignerKeyRef>,
    pub hermes_agents: BTreeMap<String, HermesAgentAssociation>,
    pub health: BTreeMap<String, NodeHealth>,
    pub restart_holds: BTreeMap<String, (u64, String)>,
    pub runtime_pins: BTreeMap<String, (String, u64)>,
    pub lab_groups: HashMap<String, u32>,
    pub latest_rpc_health: BTreeMap<String, RpcHealthRecord>,
}

/// The Nodes page reads health together with its sample window.
pub(crate) struct NodeListInventory {
    pub nodes: Vec<NodeConfig>,
    pub roles: HashMap<String, NodeRole>,
    pub labels: HashMap<String, NodeLabels>,
    pub signer_bindings: BTreeMap<String, SignerKeyRef>,
    pub hermes_agents: BTreeMap<String, HermesAgentAssociation>,
    pub restart_holds: BTreeMap<String, (u64, String)>,
}

/// The workspace tool also reports profile associations, verdicts and pins.
/// Peer settings and prior RPC probes belong to the full fleet API only.
pub(crate) struct AgentNodeInventory {
    pub instances: NodeListInventory,
    pub node_wallets: BTreeMap<String, String>,
    pub health: BTreeMap<String, NodeHealth>,
    pub runtime_pins: BTreeMap<String, (String, u64)>,
    pub lab_groups: HashMap<String, u32>,
}

impl Repository {
    pub(crate) fn node_list_inventory(&self) -> Result<NodeListInventory> {
        Self::node_list_inventory_on(&self.connection()?)
    }

    fn node_list_inventory_on(connection: &Connection) -> Result<NodeListInventory> {
        let nodes =
            Self::query_nodes_on(connection, None).context("the node list could not be read")?;
        let roles = Self::list_node_roles_on(connection)
            .context("the instance duties could not be read")?;
        let labels = Self::list_node_labels_on(connection)
            .context("the grouping labels could not be read")?;
        let signer_bindings: BTreeMap<String, SignerKeyRef> =
            Self::list_all_signer_bindings_on(connection)
                .context("the signer leases could not be read")?
                .into_iter()
                .collect();
        let hermes_agents: BTreeMap<String, HermesAgentAssociation> =
            Self::list_hermes_agents_on(connection)
                .context("the guest agent associations could not be read")?
                .into_iter()
                .map(|agent| (agent.node_id.clone(), agent))
                .collect();
        let restart_holds = Self::list_node_restart_holds_on(connection)
            .context("the restart holds could not be read")?;
        Ok(NodeListInventory {
            nodes,
            roles,
            labels,
            signer_bindings,
            hermes_agents,
            restart_holds,
        })
    }

    pub(crate) fn agent_node_inventory(&self) -> Result<AgentNodeInventory> {
        let connection = self.connection()?;
        let instances = Self::node_list_inventory_on(&connection)?;
        Self::agent_node_inventory_on(&connection, instances)
    }

    fn agent_node_inventory_on(
        connection: &Connection,
        instances: NodeListInventory,
    ) -> Result<AgentNodeInventory> {
        let node_wallets: BTreeMap<String, String> = Self::list_all_node_wallets_on(connection)
            .context("the wallet leases could not be read")?
            .into_iter()
            .collect();

        let health: BTreeMap<String, NodeHealth> = Self::list_node_health_on(connection)
            .context("the chain health verdicts could not be read")?
            .into_iter()
            .map(|row| (row.node_id.clone(), row))
            .collect();
        Ok(AgentNodeInventory {
            instances,
            node_wallets,
            health,
            runtime_pins: Self::list_runtime_pins_on(connection)
                .context("the runtime pins could not be read")?,
            lab_groups: Self::lab_groups_on(connection)
                .context("the private lab membership could not be read")?,
        })
    }

    /// Read the whole per-node inventory on one connection.
    ///
    /// Each read names what failed, so a caller that renders a page can still
    /// say which table was unreadable while paying one connection for all of
    /// them.
    pub fn workspace_node_inventory(&self) -> Result<WorkspaceNodeInventory> {
        let connection = self.connection()?;
        let instances = Self::node_list_inventory_on(&connection)?;
        let peers = Self::list_node_peers_on(&connection)
            .context("the configured node peers could not be read")?;
        let details = Self::agent_node_inventory_on(&connection, instances)?;
        let NodeListInventory {
            nodes,
            roles,
            labels,
            signer_bindings,
            hermes_agents,
            restart_holds,
        } = details.instances;
        Ok(WorkspaceNodeInventory {
            nodes,
            roles,
            labels,
            peers,
            node_wallets: details.node_wallets,
            signer_bindings,
            hermes_agents,
            health: details.health,
            restart_holds,
            runtime_pins: details.runtime_pins,
            lab_groups: details.lab_groups,
            latest_rpc_health: Self::list_latest_rpc_health_on(&connection)
                .context("the RPC health probes could not be read")?,
        })
    }
}
