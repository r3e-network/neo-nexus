//! One connection reads every per-node fact a fleet inventory needs.
//!
//! Opening SQLite runs connection setup every time, so a fleet endpoint that
//! called ten list helpers separately paid ten opens for one answer. Each table
//! is read through the same helper its standalone method uses, keeping one
//! parsing path while sharing the connection.

use std::collections::{BTreeMap, HashMap};

use super::*;
use crate::agents::HermesAgentAssociation;
use crate::observe::NodeHealth;
use crate::roles::NodeRole;
use crate::rpc_health::RpcHealthRecord;
use crate::signing::SignerKeyRef;
use crate::types::{NodeConfig, NodeLabels};

/// Every per-node fact the fleet API and the copilot node inventory publish.
pub struct WorkspaceNodeInventory {
    pub nodes: Vec<NodeConfig>,
    pub roles: HashMap<String, NodeRole>,
    pub labels: HashMap<String, NodeLabels>,
    pub node_wallets: BTreeMap<String, String>,
    pub signer_bindings: BTreeMap<String, SignerKeyRef>,
    pub hermes_agents: BTreeMap<String, HermesAgentAssociation>,
    pub health: BTreeMap<String, NodeHealth>,
    pub restart_holds: BTreeMap<String, (u64, String)>,
    pub runtime_pins: BTreeMap<String, (String, u64)>,
    pub lab_groups: HashMap<String, u32>,
    pub latest_rpc_health: BTreeMap<String, RpcHealthRecord>,
}

impl Repository {
    /// Read the whole per-node inventory on one connection.
    pub fn workspace_node_inventory(&self) -> Result<WorkspaceNodeInventory> {
        let connection = self.connection()?;
        let node_wallets: BTreeMap<String, String> = Self::list_all_node_wallets_on(&connection)?
            .into_iter()
            .collect();
        let signer_bindings: BTreeMap<String, SignerKeyRef> =
            Self::list_all_signer_bindings_on(&connection)?
                .into_iter()
                .collect();
        let hermes_agents: BTreeMap<String, HermesAgentAssociation> =
            Self::list_hermes_agents_on(&connection)?
                .into_iter()
                .map(|agent| (agent.node_id.clone(), agent))
                .collect();
        let health: BTreeMap<String, NodeHealth> = Self::list_node_health_on(&connection)?
            .into_iter()
            .map(|row| (row.node_id.clone(), row))
            .collect();
        Ok(WorkspaceNodeInventory {
            nodes: Self::query_nodes_on(&connection, None)?,
            roles: Self::list_node_roles_on(&connection)?,
            labels: Self::list_node_labels_on(&connection)?,
            node_wallets,
            signer_bindings,
            hermes_agents,
            health,
            restart_holds: Self::list_node_restart_holds_on(&connection)?,
            runtime_pins: Self::list_runtime_pins_on(&connection)?,
            lab_groups: Self::lab_groups_on(&connection)?,
            latest_rpc_health: Self::list_latest_rpc_health_on(&connection)?,
        })
    }
}
