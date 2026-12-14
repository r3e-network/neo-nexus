//! Minimal read-only federation API.
//!
//! Only aggregate node state is public. Node identities, runtime versions,
//! host/process metrics and per-node health stay behind the operator session.

use log::error;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Serialize;

use crate::types::{NodeConfig, NodeStatus};

use super::WebState;

#[derive(Serialize)]
struct PublicStatusEnvelope {
    status: PublicStatus,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicStatus {
    total_nodes: usize,
    running_nodes: usize,
    syncing_nodes: usize,
    error_nodes: usize,
    /// Detailed chain height and peer data are intentionally not published.
    total_blocks: Option<u64>,
    total_peers: Option<u64>,
    /// Nodes whose chain state needs someone. Published as a count only — which
    /// node and why is behind the session.
    nodes_needing_attention: usize,
    /// Whether the automatic chain observation is running at all.
    monitoring_enabled: bool,
    /// How old the newest chain-state judgement behind the counts above is, in
    /// seconds. `null` when no node has ever been evaluated.
    ///
    /// `syncingNodes` and `nodesNeedingAttention` are read from stored verdicts,
    /// and a stored verdict stops moving when monitoring is switched off or the
    /// loop is not running. Without this a consumer cannot tell "nobody needs
    /// attention" from "nobody is looking".
    chain_state_age_seconds: Option<u64>,
    /// Whether that judgement is older than the monitoring interval promises.
    chain_state_stale: bool,
    timestamp: u64,
}

pub async fn status(State(state): State<WebState>) -> Response {
    let payload = (|| -> anyhow::Result<PublicStatusEnvelope> {
        let nodes = state.workspace.list_nodes()?;
        // `syncing_nodes` counted `NodeStatus::Starting`, a state a node leaves
        // after a 600 ms launch settle window — under a column that federation
        // renders as "Syncing". It was the one chain word in this product
        // sitting on a process counter, and the fields beside it were honestly
        // `None`. It is a chain question, so it is answered from chain health.
        let health = state.workspace.list_node_health()?;
        let counted = |wanted: crate::observe::HealthState| {
            health.iter().filter(|entry| entry.state == wanted).count()
        };
        let monitor = state
            .workspace
            .load_rpc_health_monitor_policy()?
            .normalized();
        let now_unix = unix_seconds()?;
        let chain_state_age_seconds = health
            .iter()
            .map(|entry| now_unix.saturating_sub(entry.evaluated_at_unix))
            .min();
        // The same number the state machine uses to decide a reading is too old
        // to judge: three monitoring intervals, never less than 45s.
        let stale_after = crate::observe::HealthPolicy::for_block_interval(None)
            .with_monitor_interval(monitor.interval_seconds)
            .stale_sample_seconds;
        Ok(PublicStatusEnvelope {
            status: PublicStatus {
                total_nodes: nodes.len(),
                running_nodes: count_status(&nodes, NodeStatus::Running),
                syncing_nodes: counted(crate::observe::HealthState::Syncing),
                error_nodes: count_status(&nodes, NodeStatus::Error),
                total_blocks: None,
                total_peers: None,
                nodes_needing_attention: health
                    .iter()
                    .filter(|entry| entry.state.needs_attention())
                    .count(),
                monitoring_enabled: monitor.enabled,
                chain_state_age_seconds,
                chain_state_stale: chain_state_age_seconds.is_none_or(|age| age > stale_after),
                timestamp: unix_millis()?,
            },
        })
    })();
    match payload {
        Ok(payload) => Json(payload).into_response(),
        Err(error) => {
            error!("NeoNexus public status failed: {error:#}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "Internal server error" })),
            )
                .into_response()
        }
    }
}

fn count_status(nodes: &[NodeConfig], status: NodeStatus) -> usize {
    nodes.iter().filter(|node| node.status == status).count()
}

fn unix_seconds() -> anyhow::Result<u64> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| anyhow::anyhow!("system clock is before Unix epoch: {error}"))?;
    Ok(duration.as_secs())
}

fn unix_millis() -> anyhow::Result<u64> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| anyhow::anyhow!("system clock is before Unix epoch: {error}"))?;
    Ok(u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
}
