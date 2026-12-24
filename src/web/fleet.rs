//! Fleet data assembly shared by the pages and the JSON API: every node plus
//! its most recent RPC health verdict, read through the core facade.

use anyhow::Result;

use crate::core::workspace_queries::WorkspaceQueries;
use crate::rpc_health::{RpcHealthRecord, RpcHealthStatus};
use crate::types::NodeConfig;

pub struct FleetRow {
    pub node: NodeConfig,
    pub rpc_health: String,
}

/// Name an instance the way an operator does.
///
/// A node id is a uuid. Messages that identify an instance by one — "leased to
/// node-9b404bd1-17f2-442b…" — name the offender in the only spelling the
/// operator has never seen, and leave them to go looking for which node that is.
/// Falls back to the id when the fleet does not contain it, which is better than
/// claiming there is no such instance.
pub fn instance_namer(nodes: &[NodeConfig]) -> impl Fn(&str) -> String + '_ {
    move |node_id: &str| {
        nodes
            .iter()
            .find(|node| node.id == node_id)
            .map_or_else(|| node_id.to_string(), |node| node.name.clone())
    }
}

pub struct Fleet {
    pub rows: Vec<FleetRow>,
}

impl Fleet {
    pub fn load(workspace: &WorkspaceQueries) -> Result<Self> {
        let nodes = workspace.list_nodes()?;
        let latest = workspace.latest_node_rpc_health_by_node()?;
        Ok(Self::from_parts(nodes, &latest))
    }

    /// Build the rows from a node list and the latest probes already read.
    pub(crate) fn from_parts(
        nodes: Vec<NodeConfig>,
        latest: &std::collections::BTreeMap<String, RpcHealthRecord>,
    ) -> Self {
        let now = super::time::now_unix();
        let rows = nodes
            .into_iter()
            .map(|node| {
                let rpc_health = if node.rpc_port == 0 {
                    "disabled".to_string()
                } else {
                    latest
                        .get(&node.id)
                        .filter(|record| {
                            record.node_id == node.id
                                && record.checked_at_unix <= now
                                && record.endpoint == crate::rpc_health::node_rpc_endpoint(&node)
                        })
                        .map(rpc_health_label)
                        .unwrap_or_else(|| "no probe yet".to_string())
                };
                FleetRow { node, rpc_health }
            })
            .collect();
        Self { rows }
    }

    pub fn count_by_status(&self) -> FleetCounts {
        let mut counts = FleetCounts::default();
        for row in &self.rows {
            match row.node.status {
                crate::types::NodeStatus::Running => counts.running += 1,
                crate::types::NodeStatus::Starting => counts.starting += 1,
                crate::types::NodeStatus::Error => counts.error += 1,
                crate::types::NodeStatus::Stopped => counts.stopped += 1,
            }
        }
        counts.total = self.rows.len();
        counts
    }
}

#[derive(Default)]
pub struct FleetCounts {
    pub total: usize,
    pub running: usize,
    pub starting: usize,
    pub stopped: usize,
    pub error: usize,
}

fn rpc_health_label(record: &RpcHealthRecord) -> String {
    match record.status {
        RpcHealthStatus::Healthy => {
            format!(
                "healthy{}",
                record
                    .block_count
                    .map(|block| format!(" · block {block}"))
                    .unwrap_or_default()
            )
        }
        RpcHealthStatus::Degraded => "degraded".to_string(),
        RpcHealthStatus::Unreachable => "unreachable".to_string(),
    }
}
