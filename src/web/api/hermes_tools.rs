//! The MCP tools a node's guest agent can discover and call.
//!
//! Kept apart from the JSON-RPC envelope in `hermes_mcp.rs`: the envelope is
//! about authentication, the agent gate and error codes, while this module is
//! about what each tool does. They change for different reasons, and the
//! catalogue plus the dispatch together were most of that file.

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::agents::HermesAgentAssociation;
use crate::core::node::NodeConfig;
use crate::core::operations::{EventKind, EventSeverity, NewRuntimeEvent};
use crate::web::WebState;

use super::hermes_mcp::McpRequest;

/// `tools/list`: the catalogue, with the argument schema for each tool.
///
/// A credential confined to one instance is not offered the tools that reach
/// outside it, so the answer depends on `confined` rather than on the caller
/// filtering it out afterwards.
pub(super) fn list(req: &McpRequest, confined: bool) -> Response {
    let tools = json!([
        {
            "name":"get_alert_status",
            "description":"Read this node's alert scope, delivery attempts and pending retries. No destination or payload is returned.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"get_consensus_monitor",
            "description":"Read the last automatic N3 validator or public Neo X dBFT check, including stale or unavailable evidence. Omission does not imply downtime.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name":"inspect_consensus_witnesses",
            "description":"Verify N3 witnesses from the configured inspection source or public Neo X dBFT seals. N3 reports key fingerprints, Neo X ECDSA reports addresses and BLS proves only a group signature. Omission does not imply downtime.",
            "inputSchema":{"type":"object","properties":{"count":{"type":"integer","minimum":1,"maximum":16},"end_height":{"type":"integer","minimum":1,"maximum":u32::MAX}},"additionalProperties":false}
        },
        {
            "name":"inspect_node_identity",
            "description":"Check network ID, genesis and height. The configured N3 inspection source may supply public chain data without proving local progress. On Neo N3 compare the bound public key against committee, validators and role designations, including NeoFS Alphabet.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        },
        {
            "name": "diagnose_node",
            "description": "Correlate stored chain health, recent block progress, log findings and validator membership. Returns evidence and next actions without changing the node.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "get_node_status",
            "description": "Inspect real-time health, block height, peer count, and sync status for this node",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_node_config",
            "description": "Inspect declarative configuration, role, ports, network, storage engine, and signer lease for this node",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_node_logs",
            "description": "Fetch recent log observations and tail output from this node",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "lines": { "type": "integer", "default": 50 }
                }
            }
        },
        {
            "name": "restart_node",
            "description": "Perform an autonomous safe restart of the node instance (requires autonomous healing)",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "default": "Hermes autonomous recovery" }
                }
            }
        },
        {
            "name": "stop_node",
            "description": "Gracefully stop this node instance (quiesce process and release ports)",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reason": { "type": "string", "default": "Hermes autonomous shutdown" }
                }
            }
        },
        {
            "name": "start_node",
            "description": "Start this node instance with supervised monitoring",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "smoke_test_node",
            "description": "Execute SRE binary smoke sweep and health diagnostic checks against this node instance",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "get_node_iac",
            "description": "Export cloud launch template and IaC manifests (AWS CloudFormation, Terraform HCL, Kubernetes Pod YAML, Docker run command, or JSON spec)",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "format": {
                        "type": "string",
                        "enum": ["cloudformation", "terraform", "k8s", "docker", "json", "cli"],
                        "default": "k8s"
                    }
                }
            }
        },
        {
            "name": "check_config_drift",
            "description": "Compare the node's on-disk managed configuration (and neo-cli sidecars) against workspace expectations",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_peer_health",
            "description": "Probe live P2P peer connectivity and sample peer addresses via local JSON-RPC",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "get_mempool_status",
            "description": "Probe live mempool depth and transaction congestion via local JSON-RPC",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ]);
    let mut tools = match tools {
        Value::Array(tools) => tools,
        other => vec![other],
    };
    // `take_snapshot` writes a whole-workspace export — every instance's
    // configuration, roles, wallet profiles and signer leases in one
    // file. That is an operator action, not something one instance's
    // copilot may trigger, so a confined credential is not offered it
    // and is refused if it asks anyway.
    if !confined {
        tools.push(json!({
            "name":"verify_route_view",
            "description":"Check an account balance, a public transaction receipt or N3 governance through a guarded route. Supply a public address for balance, a public transaction hash for receipt and no subject for governance. Never send private material.",
            "inputSchema":{"type":"object","properties":{"route":{"type":"string"},"view":{"type":"string","enum":["balance","governance","receipt"]},"subject":{"type":"string","maxLength":66}},"required":["route","view"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"plan_route_handoff",
            "description":"Preview a guarded read route switch from this node to another replica. No live checks, publication, process or signer changes.",
            "inputSchema":{"type":"object","properties":{"route":{"type":"string"},"target":{"type":"string"}},"required":["route","target"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"query_read_route",
            "description":"Read a named workspace route with public JSON-RPC parameters. Check assurance and witness before relying on results. Guarded queries may advance verified checkpoints and journal mismatches.",
            "inputSchema":{"type":"object","properties":{"route":{"type":"string"},"method":{"type":"string"},"params":{"type":"array"}},"required":["route","method"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_route_incidents",
            "description":"List up to 128 unresolved response differences for a workspace route. Excludes RPC input and response payloads.",
            "inputSchema":{"type":"object","properties":{"route":{"type":"string"}},"required":["route"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_upgrade_review",
            "description":"Read the current or latest scheduled upgrade acceptance, witness evidence and any pending upgrade on the same network. Read only.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_runtime_history",
            "description":"Read up to 32 recent changes of the selected node's installed runtime and its prior package registration. Does not execute the binary.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"plan_runtime_change",
            "description":"Check an installed package digest, compatibility and effects. Pass package_id or rollback=true. Read only, no process start or database restore.",
            "inputSchema":{"type":"object","properties":{"package_id":{"type":"string"},"rollback":{"type":"boolean"}},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_replica_report",
            "description":"Compare the saved N3 replica creation receipt with the current cache. This does not verify live state.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"plan_verified_replica",
            "description":"Preview replay of cached N3 blocks into a fresh node. Read only. Does not launch a process, create a node or change routing.",
            "inputSchema":{"type":"object","properties":{"name":{"type":"string"},"package_id":{"type":"string"},"height":{"type":"integer","minimum":1,"maximum":u32::MAX}},"required":["name","package_id"],"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_inspection_source",
            "description":"List the N3 inspection source, optional identity witness, dependent nodes and candidates in the same network. Candidate chain identity is checked only when binding.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_identity_monitor",
            "description":"Read the last N3 membership sample, age and public key watch IDs. This is historical evidence only.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_block_cache_review",
            "description":"Read the last persisted N3 checkpoint review, hold status, expected and observed evidence. A clear sample does not cover every block.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_block_cache",
            "description":"Read the latest saved N3 checkpoint for this network. With verify=true compare this running node against the saved hash and state root at the latest or specified checkpoint. Use backfill=true to read historical verification progress. Use admission=true to inspect the cache witness and last paired batch.",
            "inputSchema":{"type":"object","properties":{"backfill":{"type":"boolean"},"admission":{"type":"boolean"},"verify":{"type":"boolean"},"height":{"type":"integer","minimum":0,"maximum":4294967295u64}},"additionalProperties":false}
        }));
        tools.push(json!({
            "name":"get_consensus_overview",
            "description":"Read the selected managed private lab's validator processes, dBFT threshold and observed height agreement. These do not establish actual signing.",
            "inputSchema":{"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "get_audit_progress",
            "description": "Show persisted cross-client sampling, pending catch-up and unresolved disagreements involving this node, with the monitoring policy. A sample does not verify history before monitoring began.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "list_chain_disputes",
            "description": "Read up to 20 unresolved monitoring records involving this node, including historical evidence and the remaining height interval. Use compare_chain_state to recheck live data.",
            "inputSchema": {"type":"object","properties":{},"additionalProperties":false}
        }));
        tools.push(json!({
            "name": "compare_chain_state",
            "description": "Compare a workspace peer at a single height or supply from_height and height for an inclusive audit of up to 64 blocks. Set tx_offset with one height for eight transaction outputs, or trace=true for up to 64 at the requested height. Check all_transaction_outputs_agree for whole-block coverage. A range audit may consult up to two additional local peers for a mismatch.",
            "inputSchema": { "type":"object","required":["peer_id"],"properties":{
                "peer_id":{"type":"string"},"height":{"type":"integer","minimum":0},
                "from_height":{"type":"integer","minimum":0},"tx_offset":{"type":"integer","minimum":0,"maximum":9999},"trace":{"type":"boolean"}
            }, "additionalProperties": false }
        }));
        tools.push(json!({
            "name": "take_snapshot",
            "description": "Create a point-in-time safety backup of the whole workspace before upgrades or dangerous operations",
            "inputSchema": { "type": "object", "properties": {} }
        }));
    }
    Json(json!({
        "jsonrpc": "2.0",
        "id": req.id,
        "result": { "tools": Value::Array(tools) }
    }))
    .into_response()
}

/// `tools/call`: run one tool by name.
///
/// The name is matched here rather than in the envelope, because an unknown
/// tool is a tool error (`-32601`) carrying the name, not a protocol error.
///
/// `association` is the enrolment the envelope already read to decide this
/// request may proceed at all. It is passed rather than read again so that the
/// admission check and the per-tool grants inside one request are answered from
/// the same reading — re-reading could let an operator's revocation land between
/// the two and produce a call admitted under one policy and executed under
/// another.
pub(super) async fn call(
    state: &WebState,
    node: &NodeConfig,
    req: &McpRequest,
    confined: bool,
    association: Option<&HermesAgentAssociation>,
) -> Response {
    let tool_name = req.params.get("name").and_then(Value::as_str).unwrap_or("");
    match tool_name {
        "diagnose_node"
        | "inspect_consensus_witnesses"
        | "get_alert_status"
        | "get_consensus_monitor"
        | "get_consensus_overview"
        | "get_block_cache"
        | "get_replica_report"
        | "get_upgrade_review"
        | "get_runtime_history"
        | "plan_runtime_change"
        | "get_route_incidents"
        | "query_read_route"
        | "verify_route_view"
        | "plan_route_handoff"
        | "plan_verified_replica"
        | "get_identity_monitor"
        | "get_inspection_source"
        | "get_block_cache_review"
        | "compare_chain_state"
        | "inspect_node_identity"
        | "get_audit_progress"
        | "list_chain_disputes" => {
            let identity = tool_name == "inspect_node_identity";
            let witnesses = tool_name == "inspect_consensus_witnesses";
            let alert_status = tool_name == "get_alert_status";
            let witness_monitor = tool_name == "get_consensus_monitor";
            let pair = tool_name == "compare_chain_state";
            let disputes = tool_name == "list_chain_disputes";
            let progress = tool_name == "get_audit_progress";
            let overview = tool_name == "get_consensus_overview";
            let cache = tool_name == "get_block_cache";
            let source = tool_name == "get_inspection_source";
            let monitor = tool_name == "get_identity_monitor";
            let review = tool_name == "get_block_cache_review";
            let replica = tool_name == "plan_verified_replica" || tool_name == "get_replica_report";
            let receipt = tool_name == "get_replica_report";
            let acceptance = tool_name == "get_upgrade_review";
            let versions = tool_name == "get_runtime_history" || acceptance;
            let change = tool_name == "plan_runtime_change";
            let route_query = tool_name == "query_read_route";
            let route_view = tool_name == "verify_route_view";
            let handoff = tool_name == "plan_route_handoff";
            let incidents = tool_name == "get_route_incidents";
            if (pair
                || versions
                || change
                || handoff
                || disputes
                || progress
                || overview
                || cache
                || review
                || monitor
                || source
                || replica
                || route_query
                || route_view
                || incidents)
                && confined
            {
                return (StatusCode::FORBIDDEN, Json(json!({"jsonrpc":"2.0","id":req.id,
                    "error":{"code":-32003,"message":"Comparing two nodes requires workspace access."}}))).into_response();
            }
            let arguments = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let state = state.clone();
            let node = node.clone();
            let task = tokio::task::spawn_blocking(move || -> anyhow::Result<Value> {
                if alert_status {
                    anyhow::ensure!(arguments.as_object().is_some_and(|v|v.is_empty()),"This tool accepts no arguments");
                    return crate::web::alert_status::report(&state.engine_state().repository,Some(&node.id));
                }
                if versions || change {
                    use crate::core::runtime_change::{history,Plan};
                    let repo=state.engine_state().repository;
                    if versions {
                        anyhow::ensure!(arguments.as_object().is_some_and(|v|v.is_empty()),"This tool accepts no arguments");
                        if acceptance{return crate::core::chain_comparison::upgrade::report(&repo,&node)}
                        return history(&repo,&node);
                    }
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Params {package_id:Option<String>,#[serde(default)]rollback:bool}
                    let p:Params=serde_json::from_value(arguments)?;
                    anyhow::ensure!(p.package_id.is_some()!=p.rollback,"Choose package_id or rollback=true");
                    return Plan::prepare(&repo,&node,p.package_id.as_deref())?.preview();
                }
                if source {
                    anyhow::ensure!(arguments.as_object().is_some_and(|o|o.is_empty()),"This tool accepts no arguments");
                    return crate::core::inspection::overview(&state.engine_state().repository,&node);
                }
                if witness_monitor {
                    anyhow::ensure!(arguments.as_object().is_some_and(|o|o.is_empty()),"This tool accepts no arguments");
                    return crate::core::consensus::monitor::status_for(&state.engine_state().repository,&node,crate::web::time::now_unix(),!confined);
                }
                if route_view{
                    use crate::core::chain_comparison::{protected_view,RouteView};
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Input{route:String,view:String,subject:Option<String>}
                    let a:Input=serde_json::from_value(arguments).map_err(|_|anyhow::anyhow!("Expected route, view and optional public subject"))?;
                    let view=match (a.view.as_str(),a.subject.as_deref()){
                        ("balance",Some(s)) if !s.is_empty() && s.len()<=42=>RouteView::Balance(s),
                        ("governance",None)=>RouteView::Governance,
                        ("receipt",Some(hash))=>RouteView::Receipt{hash,expected:None},
                        _=>anyhow::bail!("Provide the public address for balance, transaction hash for receipt, or no subject for governance")
                    };
                    return protected_view(&state.engine_state().repository,&a.route,view);
                }
                if handoff{
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Input{route:String,target:String}
                    let a:Input=serde_json::from_value(arguments).map_err(|_|anyhow::anyhow!("Expected route and target"))?;
                    let repo=state.engine_state().repository;
                    return Ok(crate::core::chain_comparison::ProtectedPlan::handoff(&repo,&a.route,&node,&repo.node_by_name_or_id(&a.target)?)?.preview());
                }
                if route_query{
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Request{route:String,method:String,#[serde(default)]params:Vec<Value>}
                    let a:Request=serde_json::from_value(arguments).map_err(|_|anyhow::anyhow!("Expected route, read method and public parameter array"))?;
                    return Ok(serde_json::to_value(crate::core::chain_comparison::routed_read(&state.engine_state().repository,&a.route,&a.method,Value::Array(a.params))?)?);
                }
                if incidents{
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Request{route:String}
                    let a:Request=serde_json::from_value(arguments).map_err(|_|anyhow::anyhow!("Expected a route name"))?;
                    return Ok(serde_json::to_value(state.engine_state().repository.route_incidents(&a.route)?)?);
                }
                if receipt{return crate::core::block_cache::replica::report(&state.engine_state().repository,&node);}
                if replica{
                    #[derive(serde::Deserialize)]
                    #[serde(deny_unknown_fields)]
                    struct Args{name:String,package_id:String,height:Option<u32>}
                    let a:Args=serde_json::from_value(arguments)?;
                    return Ok(crate::core::block_cache::replica::Replica::prepare(&state.engine_state().repository,&node,&a.name,&a.package_id,a.height)?.preview());
                }
                if monitor{return crate::core::identity::status(&state.engine_state().repository,&node);}
                if review {
                    return Ok(serde_json::to_value(crate::core::block_cache::review::saved(&state.engine_state().repository,&node)?)?);
                }
                if cache {
                    use crate::core::block_cache;
                    let repo = state.engine_state().repository;
                    #[derive(Default,serde::Deserialize)]
                    #[serde(default,deny_unknown_fields)]
                    struct Params { backfill:bool,admission:bool, verify: bool, height: Option<u32> }
                    let args:Params=serde_json::from_value(arguments)?;
                    if args.backfill { anyhow::ensure!(!args.admission && !args.verify && args.height.is_none(),"backfill takes no other options"); return block_cache::backfill::overview(&repo,&node); }
                    if args.admission { anyhow::ensure!(!args.verify && args.height.is_none(),"admission takes no other options"); return block_cache::admission::overview(&repo,&node); }
                    if args.verify {
                        return Ok(serde_json::to_value(block_cache::verify(&repo,&node,args.height)?)?);
                    }
                    anyhow::ensure!(args.height.is_none(), "height requires verify=true");
                    return Ok(serde_json::to_value(block_cache::status(&repo,&node)?)?);
                }
                if overview {
                    let repo=state.engine_state().repository;
                    let report=crate::core::consensus::quorum::for_node(&repo,&node.id,crate::web::time::now_unix())?;
                    return Ok(serde_json::to_value(report.ok_or_else(||anyhow::anyhow!("Select a managed private lab member"))?)?);
                }
                if witnesses {
                    let arg=|key:&str| arguments.get(key).map(|v|v.as_u64().and_then(|x|u32::try_from(x).ok())
                        .ok_or_else(||anyhow::anyhow!("Expected a positive integer for {key}"))).transpose();
                    let report=super::diagnosis::consensus_witnesses(&state,&node,arg("count")?.unwrap_or(8),arg("end_height")?)?;
                    return Ok(inspection_view(serde_json::to_value(report)?,confined));
                }
                if progress {
                    let repo=state.engine_state().repository;
                    let monitor=repo.load_rpc_health_monitor_policy()?;
                    return Ok(json!({"enabled":monitor.enabled,"interval_seconds":monitor.interval_seconds,
                        "pairs":repo.chain_progress(Some(&node.id))?}));
                }
                if disputes {
                    let records = state
                        .engine_state()
                        .repository
                        .open_chain_disputes(Some(&node.id))?;
                    return Ok(json!({"disputes":records}));
                }
                if identity {
                    return Ok(inspection_view(super::diagnosis::inspect_identity(&state, &node)?, confined));
                }
                if !pair {
                    return super::diagnosis::diagnose(&state, &node);
                }
                let peer_id = arguments["peer_id"]
                    .as_str()
                    .ok_or_else(|| anyhow::anyhow!("peer_id is required"))?;
                let peer = state
                    .workspace
                    .list_nodes()?
                    .into_iter()
                    .find(|n| n.id == peer_id)
                    .ok_or_else(|| anyhow::anyhow!("peer node not found"))?;
                let height = arguments
                    .get("height")
                    .map(|v| {
                        v.as_u64()
                            .ok_or_else(|| anyhow::anyhow!("expected an unsigned block height"))
                    })
                    .transpose()?;
                let trace=arguments.get("trace").map(|v|v.as_bool().ok_or_else(||anyhow::anyhow!("expected trace boolean"))).transpose()?.unwrap_or(false);
                if trace || arguments.get("from_height").is_some() || arguments.get("tx_offset").is_some() {
                    use crate::core::chain_comparison::{audit, Window};
                    let through = height.ok_or_else(|| {
                        anyhow::anyhow!("height is required for a range or transaction page")
                    })?;
                    let from = arguments
                        .get("from_height")
                        .map(|v| {
                            v.as_u64()
                                .ok_or_else(|| anyhow::anyhow!("invalid from_height"))
                        })
                        .transpose()?
                        .unwrap_or(through);
                    let offset = arguments
                        .get("tx_offset")
                        .map(|v| {
                            v.as_u64()
                                .and_then(|n| usize::try_from(n).ok())
                                .ok_or_else(|| anyhow::anyhow!("invalid tx_offset"))
                        })
                        .transpose()?;
                    let report = audit(
                        &state.engine_state().repository.lab_groups()?,
                        &state.workspace.list_nodes()?,
                        &node,
                        &peer,
                        Window::selection(from,through,offset,trace)?,
                        std::time::Duration::from_secs(12),
                    )?;
                    return report.json();
                }
                let report = crate::core::chain_comparison::compare(
                    &state.engine_state().repository.lab_groups()?,
                    &node,
                    &peer,
                    height,
                    std::time::Duration::from_secs(12),
                )?;
                Ok(serde_json::to_value(report)?)
            })
            .await;
            let response = match task {
                Ok(Ok(report)) => {
                    json!({"jsonrpc":"2.0","id":req.id,"result":{"content":[{"type":"text","text":report.to_string()}],"structuredContent":report}})
                }
                Ok(Err(err)) => {
                    json!({"jsonrpc":"2.0","id":req.id,"error":{"code":-32000,"message":crate::redaction::redact_sensitive_text(&err.to_string())}})
                }
                Err(_) => {
                    json!({"jsonrpc":"2.0","id":req.id,"error":{"code":-32000,"message":"diagnostic task unavailable"}})
                }
            };
            Json(response).into_response()
        }
        "get_node_status" => {
            let health = if node.rpc_port > 0 {
                let node_for_probe = node.clone();
                match tokio::task::spawn_blocking(move || {
                    crate::rpc_health::probe_node_rpc(
                        &node_for_probe,
                        std::time::Duration::from_millis(500),
                    )
                })
                .await
                {
                    Ok(report) => format!("{} ({})", report.status.label(), report.message()),
                    Err(e) => format!("probe task failed ({e})"),
                }
            } else {
                "p2p_only_hardened (RPC disabled)".to_string()
            };
            let healing_status = association.is_some_and(|a| a.autonomous_healing);
            let signer_binding = state
                .workspace
                .load_node_signer_key(&node.id)
                .ok()
                .flatten();
            let signer_desc = signer_binding.map_or_else(
                || "unbound".to_string(),
                |k| format!("{}/{}", k.backend_id, k.key_id),
            );
            let chain_health = state
                .workspace
                .list_node_health()
                .ok()
                .and_then(|rows| rows.into_iter().find(|h| h.node_id == node.id))
                .map_or_else(
                    || "not judged".to_string(),
                    |h| format!("{} ({})", h.state.label(), h.reason),
                );
            let restart_held = state
                .workspace
                .node_restart_hold(&node.id)
                .ok()
                .flatten()
                .is_some();
            let status_text = format!(
                "Node: {}\nStatus: {}\nChain Health: {}\nRestart Held: {}\nClient: {}\nNetwork: {}\nP2P Port: {}\nRPC Port: {}\nRPC Health: {}\nPID: {:?}\nSigner Lease: {}\nAutonomous Self-Healing: {}",
                node.name,
                node.status.label(),
                chain_health,
                restart_held,
                node.node_type,
                node.network,
                node.p2p_port,
                if node.rpc_port == 0 { "disabled".to_string() } else { node.rpc_port.to_string() },
                health,
                node.pid,
                signer_desc,
                healing_status,
            );
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": status_text }]
                }
            }))
            .into_response()
        }
        "get_node_config" => {
            let role = state.workspace.load_node_role(&node.id).ok().flatten();
            let signer = state
                .workspace
                .load_node_signer_key(&node.id)
                .ok()
                .flatten();
            let assoc = state.workspace.load_hermes_agent(&node.id).ok().flatten();
            let config_json = serde_json::json!({
                "id": node.id,
                "name": node.name,
                "client": node.node_type.to_string(),
                "network": node.network.to_string(),
                // Null, not "observer". A consumer with restart
                // authority must be able to tell "this node has no duty"
                // from "this node is an Observer" — the second is a real
                // duty that enables real plugins.
                "role": role.map(|role| role.slug().to_string()),
                "role_label": role.map(|role| role.label().to_string()),
                "runtime_version": node.runtime_version,
                "storage_engine": node.storage_engine.to_string(),
                "ports": {
                    "p2p": node.p2p_port,
                    "rpc": if node.rpc_port == 0 { None } else { Some(node.rpc_port) },
                    "ws": node.ws_port,
                },
                "signer_lease": signer.map(|k| serde_json::json!({
                    "backend_id": k.backend_id,
                    "key_id": k.key_id,
                })),
                "hermes_copilot": assoc.map(|a| serde_json::json!({
                    "enabled": a.enabled,
                    "autonomous_healing": a.autonomous_healing,
                    "agent_version": a.agent_version,
                })),
                "binary_path": node.binary_path.display().to_string(),
                // A copilot needs to know how the node is launched, not
                // what secret is on its command line.
                "args": crate::redaction::redact_sensitive_args(&node.args),
            });
            let text =
                serde_json::to_string_pretty(&config_json).unwrap_or_else(|_| "{}".to_string());
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": text }]
                }
            }))
            .into_response()
        }
        "get_node_logs" => {
            let max_lines = req
                .params
                .get("arguments")
                .and_then(|a| a.get("lines"))
                .and_then(Value::as_u64)
                .unwrap_or(50)
                .clamp(1, 500) as usize;
            let log_dir = state.workspace_child_dir("logs");
            let log_path = crate::core::runtime::log_path_for(log_dir, node);
            let node_id = node.id.clone();
            let text = tokio::task::spawn_blocking(move || {
                match crate::logs::LogReader::snapshot(&log_path, 64 * 1024) {
                    Ok(snapshot) => {
                        let lines: Vec<String> = snapshot
                            .lines
                            .iter()
                            .rev()
                            .take(max_lines)
                            .rev()
                            .cloned()
                            .collect();
                        if lines.is_empty() {
                            "No recent log output recorded for this node.".to_string()
                        } else {
                            // Goes to a third-party model. Redact as the
                            // support bundle and the logs page do.
                            crate::redaction::redact_multiline(&lines.join("\n"))
                        }
                    }
                    Err(e) => format!("Could not read logs for {node_id}: {e}"),
                }
            })
            .await
            .unwrap_or_else(|e| format!("Failed to read logs for {}: {e}", node.id));
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": text }]
                }
            }))
            .into_response()
        }
        "restart_node" => {
            if let Some(refused) = require_autonomous_healing(req.id.as_ref(), association) {
                return refused;
            }
            if let Some(tripped) = check_restart_circuit_breaker(state, node, req.id.as_ref()) {
                return tripped;
            }

            let reason = req
                .params
                .get("arguments")
                .and_then(|a| a.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("Hermes autonomous self-healing restart");
            let engine_state = state.engine_state();
            let node_for_task = node.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                crate::supervision::launch_node(
                    &engine_state,
                    &node_for_task,
                    crate::core::lifecycle::LaunchAction::Restart,
                )
            })
            .await
            .map_err(|e| anyhow::anyhow!("restart task failed: {e}"))
            .and_then(|res| res);
            let (is_ok, msg) = match outcome {
                Ok(m) => (true, m),
                Err(e) => (false, e.to_string()),
            };
            let _ = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: if is_ok {
                    EventKind::NodeRestarted
                } else {
                    EventKind::NodeStartFailed
                },
                severity: if is_ok {
                    EventSeverity::Warning
                } else {
                    EventSeverity::Critical
                },
                message: format!("Hermes Agent executed restart: {reason} — {msg}"),
            });
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": format!("Autonomous restart outcome: {msg} ({reason})") }]
                }
            }))
            .into_response()
        }
        "stop_node" => {
            if let Some(refused) = require_autonomous_healing(req.id.as_ref(), association) {
                return refused;
            }
            let reason = req
                .params
                .get("arguments")
                .and_then(|a| a.get("reason"))
                .and_then(Value::as_str)
                .unwrap_or("Hermes autonomous stop");
            let engine_state = state.engine_state();
            let node_for_task = node.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                crate::supervision::stop_node(&engine_state, &node_for_task)
            })
            .await
            .map_err(|e| anyhow::anyhow!("stop task failed: {e}"))
            .and_then(|res| res);
            let msg = match outcome {
                Ok(m) => {
                    let _ = state.commands.record_event(NewRuntimeEvent {
                        node_id: Some(node.id.clone()),
                        node_name: Some(node.name.clone()),
                        kind: EventKind::NodeStopped,
                        severity: EventSeverity::Info,
                        message: format!("Hermes Agent executed stop: {reason} — {m}"),
                    });
                    m
                }
                Err(e) => {
                    log::warn!("Hermes Agent stop_node failed for {}: {e:#}", node.id);
                    e.to_string()
                }
            };
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": format!("Autonomous stop outcome: {msg} ({reason})") }]
                }
            }))
            .into_response()
        }
        "start_node" => {
            if let Some(refused) = require_autonomous_healing(req.id.as_ref(), association) {
                return refused;
            }
            if let Some(tripped) = check_restart_circuit_breaker(state, node, req.id.as_ref()) {
                return tripped;
            }
            let engine_state = state.engine_state();
            let node_for_task = node.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                crate::supervision::launch_node(
                    &engine_state,
                    &node_for_task,
                    crate::core::lifecycle::LaunchAction::Start,
                )
            })
            .await
            .map_err(|e| anyhow::anyhow!("start task failed: {e}"))
            .and_then(|res| res);
            let (is_ok, msg) = match outcome {
                Ok(m) => (true, m),
                Err(e) => (false, e.to_string()),
            };
            let _ = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: if is_ok {
                    EventKind::NodeStarted
                } else {
                    EventKind::NodeStartFailed
                },
                severity: if is_ok {
                    EventSeverity::Info
                } else {
                    EventSeverity::Critical
                },
                message: format!("Hermes Agent executed start — {msg}"),
            });
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": format!("Autonomous start outcome: {msg}") }]
                }
            }))
            .into_response()
        }
        "take_snapshot" => {
            if confined {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32003,
                            "message": "take_snapshot exports the whole workspace, including every other instance. A credential scoped to one instance cannot request it."
                        }
                    })),
                )
                    .into_response();
            }
            let backup_dir = state.workspace_child_dir("export").join("backup");
            let workspace = state.workspace.clone();
            let outcome = tokio::task::spawn_blocking(move || {
                workspace.export_backup(&backup_dir, env!("CARGO_PKG_VERSION"))
            })
            .await
            .map_err(|e| anyhow::anyhow!("snapshot task failed: {e}"))
            .and_then(|res| res);
            let (is_ok, msg) = match outcome {
                Ok(export) => (
                    true,
                    format!(
                        "Safety snapshot created successfully: {} ({} bytes, {} nodes)",
                        export.path.display(),
                        export.bytes_written,
                        export.node_count
                    ),
                ),
                Err(e) => (false, format!("Failed to create safety snapshot: {e}")),
            };
            if is_ok {
                let _ = state.commands.record_event(NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: EventKind::BackupExported,
                    severity: EventSeverity::Info,
                    message: format!("Hermes Agent executed safety snapshot: {msg}"),
                });
            }
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": msg }]
                }
            }))
            .into_response()
        }
        "smoke_test_node" => {
            let node_config = node.clone();
            let report = tokio::task::spawn_blocking(move || {
                crate::runtime_smoke::smoke_node_binary(
                    &node_config,
                    std::time::Duration::from_secs(3),
                )
            })
            .await
            .map_err(|e| anyhow::anyhow!("smoke task failed: {e}"));

            let (status, msg) = match report {
                Ok(r) => (r.status, r.message),
                Err(e) => (
                    crate::runtime_smoke::RuntimeSmokeStatus::Failed,
                    e.to_string(),
                ),
            };
            let pass = status == crate::runtime_smoke::RuntimeSmokeStatus::Passed;
            let label = status.label().to_ascii_uppercase();

            let text = format!(
                "SRE Smoke Test Result: {}\nNode: {}\nClient: {}\nDetails: {}",
                label, node.name, node.node_type, msg
            );
            let _ = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::RuntimeSmokeTested,
                severity: if pass {
                    EventSeverity::Info
                } else {
                    EventSeverity::Warning
                },
                message: format!("Hermes autonomous smoke sweep: {} — {}", label, msg),
            });
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": text }]
                }
            }))
            .into_response()
        }
        "get_node_iac" => {
            let role = state.workspace.load_node_role(&node.id).ok().flatten();
            let signer = state
                .workspace
                .load_node_signer_key(&node.id)
                .ok()
                .flatten();
            let assoc = state.workspace.load_hermes_agent(&node.id).ok().flatten();
            let format_arg = req
                .params
                .get("arguments")
                .and_then(|a| a.get("format"))
                .and_then(Value::as_str)
                .unwrap_or("k8s");
            let format = match format_arg.parse::<crate::web::pages::nodes::IacFormat>() {
                Ok(parsed) => parsed,
                Err(()) => {
                    return Json(json!({
                        "jsonrpc": "2.0",
                        "id": req.id,
                        "error": {
                            "code": -32602,
                            "message": format!("unsupported IaC format '{format_arg}'; expected cloudformation, terraform, k8s, docker, json, or cli")
                        }
                    }))
                    .into_response();
                }
            };
            let (spec, _, _) = crate::web::pages::nodes::generate_node_iac(
                node,
                role,
                signer.as_ref(),
                assoc.as_ref(),
                format,
            );
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "result": {
                    "content": [{ "type": "text", "text": spec }]
                }
            }))
            .into_response()
        }
        "check_config_drift" => {
            let state_for_task = state.clone();
            let node_for_task = node.clone();
            let result = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
                let plugins = state_for_task
                    .workspace
                    .list_plugin_states(&node_for_task.id)?;
                let role = state_for_task.workspace.load_node_role(&node_for_task.id)?;
                let work_dir = crate::types::node_workspace_path(
                    state_for_task.workspace_child_dir("nodes"),
                    &node_for_task.id,
                )?;
                let target = crate::core::workspace::ConfigExporter::managed_target_path(
                    &work_dir,
                    &node_for_task,
                );
                let mut context = role.map_or_else(
                    crate::config::GenerationContext::default,
                    crate::config::GenerationContext::for_role,
                );
                if let Some(parent) = target.parent() {
                    context = context.with_node_dir(parent);
                }
                let context = state_for_task.engine_state().repository.lab_context(
                    &node_for_task,
                    context,
                    &target,
                )?;
                let report = crate::config::ConfigDriftDetector::check_with_context(
                    &node_for_task,
                    &plugins,
                    &context,
                    &target,
                )?;
                Ok(serde_json::to_string_pretty(&report)?)
            })
            .await;
            match result {
                Ok(Ok(text)) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "result": { "content": [{ "type": "text", "text": text }] }
                }))
                .into_response(),
                Ok(Err(err)) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": format!("Drift check failed: {err:#}") }
                }))
                .into_response(),
                Err(err) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": format!("Drift check task failed: {err}") }
                }))
                .into_response(),
            }
        }
        "get_peer_health" => {
            if node.rpc_port == 0 {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "JSON-RPC is disabled for this node (rpc_port = 0)" }
                }))
                .into_response();
            }
            let endpoint = crate::rpc_health::node_rpc_endpoint(node);
            let family = node.node_type.family();
            let result = tokio::task::spawn_blocking(move || {
                crate::core::node_chain::peer_telemetry(
                    &endpoint,
                    family,
                    std::time::Duration::from_secs(3),
                )
            })
            .await;
            match result {
                Ok(Ok(report)) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                        }]
                    }
                }))
                .into_response(),
                Ok(Err(err)) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": format!("Peer health probe failed: {}", err.message()) }
                }))
                .into_response(),
                Err(err) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": format!("Peer health task failed: {err}") }
                }))
                .into_response(),
            }
        }
        "get_mempool_status" => {
            if node.rpc_port == 0 {
                return Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "JSON-RPC is disabled for this node (rpc_port = 0)" }
                }))
                .into_response();
            }
            let endpoint = crate::rpc_health::node_rpc_endpoint(node);
            let family = node.node_type.family();
            let result = tokio::task::spawn_blocking(move || {
                crate::core::node_chain::mempool_telemetry(
                    &endpoint,
                    family,
                    std::time::Duration::from_secs(3),
                )
            })
            .await;
            match result {
                Ok(Ok(report)) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "result": {
                        "content": [{
                            "type": "text",
                            "text": serde_json::to_string_pretty(&report).unwrap_or_else(|_| "{}".to_string())
                        }]
                    }
                }))
                .into_response(),
                Ok(Err(err)) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": format!("Mempool probe failed: {}", err.message()) }
                }))
                .into_response(),
                Err(err) => Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": format!("Mempool task failed: {err}") }
                }))
                .into_response(),
            }
        }
        other => Json(json!({
            "jsonrpc": "2.0",
            "id": req.id,
            "error": { "code": -32601, "message": format!("Unknown tool '{other}'") }
        }))
        .into_response(),
    }
}

fn require_autonomous_healing(
    id: Option<&Value>,
    association: Option<&HermesAgentAssociation>,
) -> Option<Response> {
    if association.is_some_and(|assoc| assoc.autonomous_healing) {
        return None;
    }
    Some(
        (
            StatusCode::FORBIDDEN,
            Json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32001, "message": "Autonomous self-healing is disabled for this node instance" }
            })),
        )
            .into_response(),
    )
}

fn check_restart_circuit_breaker(
    state: &WebState,
    node: &NodeConfig,
    id: Option<&Value>,
) -> Option<Response> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let recent_restarts = state
        .workspace
        .list_events(
            crate::core::operations::RuntimeEventFilter::new(None, "", 100).for_node(&node.id),
        )
        .unwrap_or_default()
        .into_iter()
        .filter(|e| {
            matches!(
                e.kind,
                EventKind::NodeRestarted | EventKind::NodeStartFailed
            ) && now.saturating_sub(e.occurred_at_unix) < 3600
        })
        .count();

    if recent_restarts < 5 {
        return None;
    }
    let _ = state.commands.record_event(NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::NodeStartFailed,
        severity: EventSeverity::Critical,
        message: format!(
            "Hermes autonomous lifecycle tripped circuit breaker: exceeded budget ({recent_restarts}/5 restarts or failed starts in last hour)"
        ),
    });
    Some(
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32000,
                "message": format!(
                    "Circuit breaker active: restart rate limit exceeded ({recent_restarts}/5 in the last hour). Manual operator investigation required."
                )
            }
        }))
        .into_response(),
    )
}

/// Node-scoped tools may report the subject's public chain evidence without
/// disclosing another workspace member's name, ID, or process metadata.
fn inspection_view(mut report: Value, confined: bool) -> Value {
    if confined
        && report
            .as_object_mut()
            .and_then(|r| r.remove("source"))
            .is_some()
    {
        report["independent_source"] = json!(true);
    }
    report
}
