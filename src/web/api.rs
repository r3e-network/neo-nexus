//! JSON API for the polling script and scripted operators. Read endpoints
//! mirror the pages; control endpoints are intentionally page-only (form posts
//! with session cookies), so curl users keep the headless `--node-start`-style
//! CLI commands.

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use log::error;
use serde::Serialize;

use super::{fleet::Fleet, WebState};

pub(crate) mod diagnosis;
pub mod hermes_mcp;
pub(crate) mod hermes_skills;
pub(crate) mod hermes_tools;
pub mod iac;
pub mod jobs;
pub mod readiness;

pub use iac::{fleet_iac, node_iac};

use self::jobs as api_jobs;

/// Collect Prometheus-formatted metrics from all nodes.
/// Shared by both authenticated (/api/metrics-prometheus) and public (/public-metrics) routes.
pub fn collect_metrics_snapshot(state: &crate::web::WebState) -> anyhow::Result<String> {
    let snapshot = crate::web::pages::metrics_page::collect_snapshot(state)?;
    Ok(crate::metrics::exposition(
        &snapshot,
        &chain_metric_rows(state)?,
    ))
}

/// Each node's chain state, flattened for the exposition.
///
/// Every optional field stays optional all the way out: an unread peer count
/// emits no series rather than a zero, because Prometheus has no null and a
/// zero here would put a node whose client cannot answer permanently into
/// whatever alert watches for isolation.
pub fn chain_metric_rows(
    state: &crate::web::WebState,
) -> anyhow::Result<Vec<crate::metrics::ChainMetricRow>> {
    let nodes = state.workspace.list_nodes()?;
    let now = crate::web::time::now_unix();
    let views = state.workspace.fleet_chain_view(&nodes, now)?;
    Ok(nodes
        .iter()
        .map(|node| {
            let view = views.iter().find(|view| view.node_id == node.id);
            let latest = view.and_then(|view| view.latest.as_ref());
            crate::metrics::ChainMetricRow {
                node_id: node.id.clone(),
                node_name: node.name.clone(),
                client: node.node_type.to_string(),
                network: node.network.to_string(),
                health_state: view
                    .and_then(|view| view.health.as_ref())
                    .map(|health| health.state.persist_key().to_string()),
                health_judged_at_unix: view
                    .and_then(|view| view.health.as_ref())
                    .map(|health| health.evaluated_at_unix),
                process_running: node.status.is_running(),
                block_height: latest.and_then(|latest| latest.block_height.value().copied()),
                header_height: latest.and_then(|latest| latest.header_height.value().copied()),
                peers_connected: view.and_then(|view| {
                    view.derived
                        .peers_connected
                        .or_else(|| latest.and_then(|l| l.peers_connected.value().copied()))
                }),
                rpc_latency_ms: latest.and_then(|latest| latest.head_latency_ms),
                head_lag_blocks: view.and_then(|view| view.derived.head_lag),
                seconds_since_height_changed: view
                    .and_then(|view| view.derived.height_unchanged_seconds),
                seconds_since_head_block: view.and_then(|view| view.derived.chain_lag_seconds),
                observed_magic: view.and_then(|view| {
                    view.derived
                        .observed_magic
                        .or_else(|| latest.and_then(|l| l.observed_magic.value().copied()))
                }),
                sampled_at_unix: latest.map(|latest| latest.sampled_at_unix),
            }
        })
        .collect())
}

/// Grouping labels stored for one node, with absent values left null.
#[derive(Serialize)]
pub struct FleetLabels {
    pub environment: Option<String>,
    pub owner: Option<String>,
    pub tags: Vec<String>,
}

impl From<crate::types::NodeLabels> for FleetLabels {
    fn from(labels: crate::types::NodeLabels) -> Self {
        Self {
            environment: (!labels.environment.is_empty()).then_some(labels.environment),
            owner: (!labels.owner.is_empty()).then_some(labels.owner),
            tags: labels.tags,
        }
    }
}

#[derive(Serialize)]
pub struct FleetRestartHold {
    pub held_at_unix: u64,
    pub reason: String,
}

#[derive(Serialize)]
pub struct FleetVersionPin {
    pub reason: String,
    pub at_unix: u64,
}

#[derive(Serialize)]
pub struct FleetNode {
    pub id: String,
    pub name: String,
    pub role: String,
    pub flavor: String,
    pub client: String,
    pub runtime_version: String,
    pub storage_engine: String,
    pub status: String,
    pub network: String,
    pub p2p_port: u16,
    pub rpc_port: u16,
    pub rpc_health: String,
    pub wallet_binding: Option<String>,
    pub signer_binding: Option<String>,
    pub signer_backend_loaded: Option<bool>,
    pub signer_backend_ready: Option<bool>,
    pub signer_backend_label: Option<String>,
    pub signer_backend_kind: Option<&'static str>,
    pub hermes_connected: bool,
    pub hermes_agent: Option<crate::agents::HermesAgentSummary>,
    pub labels: FleetLabels,
    pub restart_hold: Option<FleetRestartHold>,
    pub version_pin: Option<FleetVersionPin>,
}

#[derive(Serialize)]
pub struct FleetPayload {
    pub nodes: Vec<FleetNode>,
}

pub async fn fleet(State(state): State<WebState>) -> Response {
    // Three reads decide whether a node is reported as having a duty, a signer
    // and a live agent. A failed read is not an absent one: a monitor polling
    // this endpoint through a database stall would otherwise raise "signer
    // lost" and "every agent offline" for the whole fleet at once, for a
    // condition none of its nodes has.
    let all_signers = match state.workspace.list_all_signer_bindings() {
        Ok(bindings) => bindings,
        Err(error) => return error_response(&error),
    };
    let all_hermes = match state.workspace.list_hermes_agents() {
        Ok(agents) => agents,
        Err(error) => return error_response(&error),
    };
    let all_wallets: std::collections::BTreeMap<String, String> =
        match state.workspace.list_all_node_wallets() {
            Ok(pairs) => pairs.into_iter().collect(),
            Err(error) => return error_response(&error),
        };
    let all_roles = match state.workspace.list_node_roles() {
        Ok(roles) => roles,
        Err(error) => return error_response(&error),
    };
    let all_labels = match state.workspace.list_node_labels() {
        Ok(labels) => labels,
        Err(error) => return error_response(&error),
    };
    // The per-node restart hold and runtime pin are guardrails a script must
    // be able to read from the inventory. A failed read is an error, not a
    // fleet where every node is free to restart or upgrade.
    let engine = state.engine_state();
    let all_holds = match engine.repository.list_node_restart_holds() {
        Ok(holds) => holds,
        Err(error) => return error_response(&error),
    };
    let all_pins = match engine.repository.list_runtime_pins() {
        Ok(pins) => pins,
        Err(error) => return error_response(&error),
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let signer_registry = state.custody().registry();
    match Fleet::load(&state.workspace) {
        Ok(fleet) => Json(FleetPayload {
            nodes: fleet
                .rows
                .iter()
                .map(|row| {
                    let role = all_roles
                        .get(&row.node.id)
                        .copied()
                        // `None` is not a duty. It was reported as "standard"
                        // here, "observer" in five IaC generators, "Node" over
                        // MCP and "Observer" on the detail page — four
                        // different inventions of the same absence, one of them
                        // naming a real duty with real plugin effects.
                        .map_or_else(String::new, |role| role.slug().to_string());
                    let flavor = match role.as_str() {
                        "rpc-api" => "8 vCPU · 32 GB RAM · 1 Gbps",
                        "relay" => "2 vCPU · 4 GB RAM · Low Latency",
                        "validator" => "4 vCPU · 16 GB RAM · NVMe · Leased Signer",
                        "auditor" => "Allow disk space for state and execution history",
                        "indexer" => "16 vCPU · 64 GB RAM · 2 TB NVMe",
                        "oracle" => "4 vCPU · 16 GB RAM · HTTPS Outbound",
                        "observer" => "2 vCPU · 8 GB RAM · 500 GB SSD",
                        _ => "General Purpose VM",
                    };
                    let binding = all_signers
                        .iter()
                        .find(|(nid, _)| nid == &row.node.id)
                        .map(|(_, binding)| binding);
                    let signer =
                        binding.map(|binding| format!("{}/{}", binding.backend_id, binding.key_id));
                    let backend = binding
                        .and_then(|binding| signer_registry.backend(&binding.backend_id).ok());
                    let signer_backend_loaded = binding.map(|_| backend.is_some());
                    let signer_backend_ready =
                        binding.map(|_| backend.is_some_and(|backend| backend.signing_ready()));
                    let signer_backend_label =
                        backend.map(|backend| backend.profile().label.clone());
                    let signer_backend_kind = backend.map(|backend| backend.profile().kind.slug());
                    let wallet_binding = all_wallets.get(&row.node.id).cloned();
                    let hermes = all_hermes.iter().find(|h| h.node_id == row.node.id);
                    let hermes_connected = hermes.is_some_and(|h| h.is_alive(now));
                    let hermes_agent = hermes.map(|h| h.summary(now));
                    let labels = all_labels.get(&row.node.id).cloned().unwrap_or_default();
                    let restart_hold = all_holds.get(&row.node.id).map(|(held_at_unix, reason)| {
                        FleetRestartHold {
                            held_at_unix: *held_at_unix,
                            reason: reason.clone(),
                        }
                    });
                    let version_pin =
                        all_pins
                            .get(&row.node.id)
                            .map(|(reason, at_unix)| FleetVersionPin {
                                reason: reason.clone(),
                                at_unix: *at_unix,
                            });
                    FleetNode {
                        id: row.node.id.clone(),
                        name: row.node.name.clone(),
                        role,
                        flavor: flavor.to_string(),
                        client: row.node.node_type.to_string(),
                        runtime_version: row.node.runtime_version.clone(),
                        storage_engine: row.node.storage_engine.to_string(),
                        status: row.node.status.label().to_string(),
                        network: row.node.network.to_string(),
                        p2p_port: row.node.p2p_port,
                        rpc_port: row.node.rpc_port,
                        rpc_health: row.rpc_health.clone(),
                        wallet_binding,
                        signer_binding: signer,
                        signer_backend_loaded,
                        signer_backend_ready,
                        signer_backend_label,
                        signer_backend_kind,
                        hermes_connected,
                        hermes_agent,
                        labels: FleetLabels::from(labels),
                        restart_hold,
                        version_pin,
                    }
                })
                .collect(),
        })
        .into_response(),
        Err(error) => error_response(&error),
    }
}

/// The fleet's current verdict.
///
/// Every readiness surface — the authenticated report, the public probe, the
/// readiness report export — reads the same diagnostics, so they cannot drift
/// into disagreeing about whether a workspace is ready.
pub fn fleet_diagnostics(state: &WebState) -> anyhow::Result<crate::diagnostics::FleetDiagnostics> {
    let repository = &state.workspace;
    let nodes = repository.list_nodes()?;
    let mut plugin_states = repository.list_all_plugin_states()?;
    for node in &nodes {
        plugin_states.entry(node.id.clone()).or_default();
    }
    let roles: std::collections::BTreeMap<_, _> =
        repository.list_node_roles()?.into_iter().collect();
    let nodes_root = state.workspace_child_dir("nodes");
    let engine = state.engine_state();
    let signer_registry = engine.signer_registry();
    let contexts = crate::core::operations::ConfigContextSource::new(
        &engine.repository,
        Some(&signer_registry),
    );
    Ok(crate::core::operations::evaluate_fleet_with_roles(
        &nodes,
        &plugin_states,
        &roles,
        &nodes_root,
        &contexts,
    ))
}

/// The background jobs, newest first, with the progress of the running ones.
///
/// A long install is only observable if a caller can ask what it is doing.
/// The pages render the same list server-side; this is the form a script polls.
pub async fn jobs(State(state): State<WebState>) -> Response {
    let list = api_jobs::JobListPayload::from_jobs(&state.jobs.recent());
    Json(list).into_response()
}

/// The readiness report for a caller that is allowed to see the fleet.
///
/// The findings carry the surface that resolves them, so a scripted operator
/// is told where to go and not only what is wrong.
pub async fn readiness(State(state): State<WebState>) -> Response {
    match fleet_diagnostics(&state) {
        Ok(diagnostics) => Json(readiness::payload(&diagnostics)).into_response(),
        Err(error) => error_response(&error),
    }
}

pub async fn metrics_prometheus(State(state): State<WebState>) -> Response {
    match collect_metrics_snapshot(&state) {
        Ok(snapshot) => (
            [(
                axum::http::header::CONTENT_TYPE,
                "text/plain; version=0.0.4",
            )],
            snapshot,
        )
            .into_response(),
        Err(error) => error_response(&error),
    }
}

fn error_response(error: &anyhow::Error) -> Response {
    error!("Internal API error: {error:#}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "internal server error" })),
    )
        .into_response()
}

// ============================================================================
// Node-Specific Metrics Endpoint
// ============================================================================

#[derive(Serialize, Clone)]
pub struct NodeMetricsResponse {
    pub node_id: String,
    pub node_name: String,
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metrics_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync_progress: Option<SyncProgressResponse>,
}

#[derive(Serialize, Clone)]
pub struct SyncProgressResponse {
    pub current_height: u64,
    pub target_height: u64,
    pub sync_percentage: f32,
    pub peers_connected: u32,
}

pub async fn node_metrics(
    State(state): State<WebState>,
    axum::extract::Path(node_id): axum::extract::Path<String>,
) -> Response {
    match state.workspace.list_nodes() {
        Ok(nodes) => {
            let node = match nodes.iter().find(|n| n.id == node_id) {
                Some(n) => n,
                None => {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(serde_json::json!({
                            "error": format!("Node {} not found", node_id)
                        })),
                    )
                        .into_response()
                }
            };

            let supervisor = state.supervisor();
            let adapters = supervisor.adapters();

            let mut response = NodeMetricsResponse {
                node_id: node.id.clone(),
                node_name: node.name.clone(),
                pid: node.pid,
                metrics_endpoint: None,
                sync_progress: None,
            };

            if let Some(adapter) = adapters.get_metrics_adapter(&node.node_type) {
                if let Some(endpoint) = adapter.metrics_url(node.rpc_port) {
                    response.metrics_endpoint = Some(endpoint);
                }
            }

            // Read sync progress from the same-source observations snapshot the
            // collection worker publishes. This avoids re-reading the log file under
            // lock; an unknown value simply stays absent rather than being invented.
            if let Some(sync) = supervisor.observations().sync_progress(node) {
                response.sync_progress = Some(SyncProgressResponse {
                    current_height: sync.current_height,
                    target_height: sync.target_height,
                    sync_percentage: sync.sync_percentage,
                    peers_connected: sync.peers_connected,
                });
            }

            Json(response).into_response()
        }
        Err(error) => {
            error!("Failed to list nodes for metrics: {error:#}");
            error_response(&error)
        }
    }
}

// ============================================================================
// Plugin Inventory Endpoint
// ============================================================================

#[derive(serde::Deserialize)]
pub struct PluginsQuery {
    pub node_type: Option<String>,
}

#[derive(Serialize)]
pub struct PluginItem {
    pub id: String,
    pub name: String,
    pub category: String,
    pub description: String,
    pub compatible_node_types: Vec<String>,
    pub requires_restart: bool,
}

#[derive(Serialize)]
pub struct PluginsPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_type: Option<String>,
    pub plugins: Vec<PluginItem>,
}

pub async fn plugins(axum::extract::Query(query): axum::extract::Query<PluginsQuery>) -> Response {
    let catalog = crate::catalog::PluginCatalog;
    let (node_type_filter, definitions) = match query.node_type.as_deref() {
        Some(type_str) if !type_str.trim().is_empty() => {
            match <crate::types::NodeType as std::str::FromStr>::from_str(type_str.trim()) {
                Ok(nt) => (Some(nt.to_string()), catalog.for_node_type(nt)),
                Err(_) => {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({
                            "error": format!("unsupported node_type filter: {type_str}")
                        })),
                    )
                        .into_response();
                }
            }
        }
        _ => (None, catalog.all().iter().collect()),
    };

    let plugins = definitions
        .into_iter()
        .map(|def| PluginItem {
            id: def.id.to_string(),
            name: def.name.to_string(),
            category: def.category.to_string(),
            description: def.description.to_string(),
            compatible_node_types: def.node_types.iter().map(|nt| nt.to_string()).collect(),
            requires_restart: def.requires_restart,
        })
        .collect();

    Json(PluginsPayload {
        node_type: node_type_filter,
        plugins,
    })
    .into_response()
}

#[derive(Default, serde::Deserialize)]
pub struct LogsTailQuery {
    #[serde(default)]
    pub lines: Option<usize>,
}

#[derive(Serialize)]
pub struct NodeLogsTailResponse {
    pub node_id: String,
    pub node_name: String,
    pub exists: bool,
    pub total_lines: usize,
    pub truncated: bool,
    pub lines: Vec<String>,
}

/// Return redacted tail log lines for a single node as JSON.
pub async fn node_logs_tail(
    State(state): State<WebState>,
    axum::extract::Path(node_id): axum::extract::Path<String>,
    axum::extract::Query(query): axum::extract::Query<LogsTailQuery>,
) -> Response {
    let nodes = match state.workspace.list_nodes() {
        Ok(nodes) => nodes,
        Err(error) => return error_response(&error),
    };
    let Some(node) = nodes.into_iter().find(|n| n.id == node_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("node {node_id} not found") })),
        )
            .into_response();
    };
    let max_lines = query.lines.unwrap_or(50).clamp(1, 200);
    let log_path = crate::core::runtime::log_path_for(state.workspace_child_dir("logs"), &node);
    const API_LOG_READ_BUDGET_BYTES: usize = 64 * 1024;
    let snapshot =
        match crate::core::runtime::LogReader::snapshot(&log_path, API_LOG_READ_BUDGET_BYTES) {
            Ok(snapshot) => snapshot,
            Err(error) => return error_response(&error),
        };
    let total_lines = snapshot.lines.len();
    let start = total_lines.saturating_sub(max_lines);
    let lines = snapshot.lines[start..]
        .iter()
        .map(|line| crate::redaction::redact_sensitive_text(line))
        .collect();
    Json(NodeLogsTailResponse {
        node_id: node.id,
        node_name: node.name,
        exists: snapshot.exists,
        total_lines,
        truncated: snapshot.truncated || start > 0,
        lines,
    })
    .into_response()
}
