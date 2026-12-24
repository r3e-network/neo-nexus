//! Node-Scoped MCP (Model Context Protocol) & Hermes Guest Agent API.
//!
//! Provides JSON-RPC 2.0 tool execution and heartbeat telemetry for Nous Research
//! Hermes Agent, strictly scoped to a single node instance.

use axum::{
    body::Bytes,
    extract::{Extension, Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{error::Category, json, Value};

use crate::{
    wallet::TokenPermission,
    web::{api_tokens::AuthIdentity, control, router::authentication_required, WebState},
};

#[derive(Deserialize)]
pub struct McpRequest {
    #[serde(default)]
    pub jsonrpc: String,
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// The MCP revision this endpoint implements: `initialize`, `ping`,
/// `tools/list`, `tools/call` carrying `structuredContent`, and notifications
/// answered with `202`. A client that asks for another revision is told which one
/// this server speaks rather than refused, as the specification requires.
const PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Deserialize)]
pub struct HeartbeatPayload {
    #[serde(default)]
    pub agent_version: Option<String>,
}

/// Verify that the authenticated identity is authorized for this specific node.
fn check_node_authorization(identity: Option<&AuthIdentity>, node_id: &str) -> bool {
    match identity {
        Some(AuthIdentity::Session) => true,
        Some(AuthIdentity::Token(token)) => {
            token.has_permission(&TokenPermission::AdminAll)
                || token.has_permission(&TokenPermission::HermesAgent(node_id.to_string()))
        }
        None => false,
    }
}

#[derive(Clone)]
pub(in crate::web) struct OperatorSession(pub String);

fn current(state: &WebState, session: Option<&OperatorSession>) -> bool {
    session.is_none_or(|s| state.auth.session_is_current(Some(&s.0)))
}

// Tools that already validate a live target own their own grant checks.
// Keep the remote metrics and signer-audit reads on session checks only.
fn local_read(tool: &str) -> bool {
    tool.starts_with("get_")
        && !matches!(
            tool,
            "get_node_status"
                | "get_peer_health"
                | "get_mempool_status"
                | "get_neofs_status"
                | "get_signer_audit"
        )
}

pub(super) async fn publish_read(
    state: &WebState,
    session: Option<&OperatorSession>,
    check: Option<crate::repository::AgentReadCheck>,
    id: Option<&Value>,
    reply: Response,
) -> Response {
    if !current(state, session) {
        return authentication_required();
    }
    let Some(check) = check else {
        return reply;
    };
    let allowed = control::read_task(move || check.enabled()).await;
    if !current(state, session) {
        return authentication_required();
    }
    match allowed {
        Ok(Ok(true)) => reply,
        Ok(Ok(false)) => (
            StatusCode::FORBIDDEN,
            Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32002,
                "message":"The guest agent is no longer enabled for this instance."}})),
        )
            .into_response(),
        Ok(Err(reason)) => {
            use crate::repository::AgentReadFailure;
            let message = match reason {
                AgentReadFailure::Configuration => {
                    "The node configuration changed or could not be verified."
                }
                AgentReadFailure::Enrolment => "Could not verify the guest agent enrolment.",
            };
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000, "message":message}})),
            )
                .into_response()
        }
        Err(error) => error,
    }
}

/// POST /api/nodes/{id}/mcp
pub async fn mcp_endpoint(
    state: State<WebState>,
    id: Path<String>,
    identity: Option<Extension<AuthIdentity>>,
    body: Bytes,
) -> Response {
    routed_mcp_endpoint(state, id, identity, None, body).await
}

pub(in crate::web) async fn routed_mcp_endpoint(
    State(state): State<WebState>,
    Path(id): Path<String>,
    identity: Option<Extension<AuthIdentity>>,
    session: Option<Extension<OperatorSession>>,
    body: Bytes,
) -> Response {
    // Parsed here rather than through `Json<McpRequest>`: that rejection is an
    // HTTP 422 carrying a text body, which a JSON-RPC client cannot read, and a
    // malformed body is exactly when a client most needs an error code.
    let req: McpRequest = match serde_json::from_slice(&body) {
        Ok(req) => req,
        Err(err) => {
            let (code, message) = match err.classify() {
                Category::Data => (-32600, "Invalid Request"),
                _ => (-32700, "Parse error"),
            };
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": code, "message": format!("{message}: {err}") }
                })),
            )
                .into_response();
        }
    };
    // An absent `jsonrpc` is read as the one revision this endpoint speaks, so a
    // caller that never sent the field keeps working. A declared revision it does
    // not speak is refused rather than answered in another dialect, and the echo
    // is bounded because the field is whatever the caller sent.
    if !req.jsonrpc.is_empty() && req.jsonrpc != "2.0" {
        let declared: String = req.jsonrpc.chars().take(16).collect();
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "error": {
                    "code": -32600,
                    "message": format!("This endpoint speaks JSON-RPC 2.0, not '{declared}'")
                }
            })),
        )
            .into_response();
    }
    let auth = identity.as_ref().map(|ext| &ext.0);
    if !check_node_authorization(auth, &id) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "error": { "code": -32000, "message": "Access denied: token is not scoped to this node instance" }
            })),
        )
            .into_response();
    }

    // A workspace that cannot be read does not mean the instance is not
    // registered. Answering 404 here tells a caller its node is gone when
    // the truth is that this process could not look.
    let session = session.map(|Extension(s)| s);
    let workspace = state.workspace.clone();
    let target = id.clone();
    let recheck = req.method == "tools/call"
        && req
            .params
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(local_read);
    let read = control::read_task(move || workspace.agent_snapshot(&target, recheck)).await;
    if !current(&state, session.as_ref()) {
        return authentication_required();
    }
    let snapshot = match read {
        Err(response) => return response,
        Ok(Ok(snapshot)) => snapshot,
        Ok(Err(err)) => {
            log::error!("Hermes MCP could not load the requested node: {err:#}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32000, "message": "Could not read the workspace" }
                })),
            )
                .into_response();
        }
    };
    let crate::repository::AgentSnapshot {
        node,
        association,
        recheck,
    } = match snapshot {
        Some(snapshot) => snapshot,
        None => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": { "code": -32004, "message": format!("Node {id} not found") }
                })),
            )
                .into_response();
        }
    };

    // The guest agent is a per-instance feature the operator switches on, so an
    // instance that has never had one — or has had it turned off — exposes no
    // tool surface at all. Holding a credential is not the same as the operator
    // having enabled the agent, and absence must read as off rather than as
    // "not configured, so allow".
    let association = match association {
        Ok(association) => association,
        // A workspace this process could not read is not an instance whose
        // agent is switched off. The surface stays closed — refusing is
        // still the only safe answer — but telling the caller to go and
        // enable an agent it may already have sends an operator to fix
        // something that is not broken, and turns a transient failure into
        // a decision the console never observed.
        Err(err) => {
            log::error!(
                "Hermes MCP could not read the agent enrolment for {}: {err:#}",
                node.id
            );
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": req.id,
                    "error": {
                        "code": -32000,
                        "message": "Could not read this instance guest agent enrolment"
                    }
                })),
            )
                .into_response();
        }
    };
    if !association.as_ref().is_some_and(|a| a.enabled) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id,
                "error": {
                    "code": -32002,
                    "message": "The guest agent is not enabled for this instance."
                }
            })),
        )
            .into_response();
    }

    // Whole-workspace exports are strictly operator/admin authority (`Session` or
    // `AdminAll`), never instance-scoped or read-only multi-scope tokens.
    let confined = !matches!(auth, Some(AuthIdentity::Session))
        && !matches!(
            auth,
            Some(AuthIdentity::Token(token)) if token.has_permission(&TokenPermission::AdminAll)
        );

    // A JSON-RPC notification carries no id and must not be answered at all. A
    // client following the MCP handshake sends `notifications/initialized` and
    // reads any response body as a protocol error. An id-less request that is
    // not a notification is still answered with a null id: it is not something
    // the specification produces, and dropping the answer would hang a caller
    // that has been relying on it.
    if req.id.is_none() && req.method.starts_with("notifications/") {
        return StatusCode::ACCEPTED.into_response();
    }

    match req.method.as_str() {
        "initialize" => Json(json!({
            "jsonrpc": "2.0",
            "id": req.id,
            "result": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "neonexus", "version": env!("CARGO_PKG_VERSION") }
            }
        }))
        .into_response(),
        "ping" => Json(json!({ "jsonrpc": "2.0", "id": req.id, "result": {} })).into_response(),
        "tools/list" => {
            let response = super::hermes_tools::list(&req, confined);
            if current(&state, session.as_ref()) {
                response
            } else {
                authentication_required()
            }
        }
        "tools/call" => {
            super::hermes_tools::call(
                &state,
                &node,
                &req,
                confined,
                association.as_ref(),
                session,
                recheck,
            )
            .await
        }
        other => Json(json!({
            "jsonrpc": "2.0",
            "id": req.id,
            "error": { "code": -32601, "message": format!("Method '{other}' not supported") }
        }))
        .into_response(),
    }
}

/// POST /api/nodes/{id}/agent/heartbeat
pub async fn agent_heartbeat(
    state: State<WebState>,
    id: Path<String>,
    identity: Option<Extension<AuthIdentity>>,
    payload: Json<HeartbeatPayload>,
) -> Response {
    routed_heartbeat(state, id, identity, None, payload).await
}

pub(in crate::web) async fn routed_heartbeat(
    State(state): State<WebState>,
    Path(id): Path<String>,
    identity: Option<Extension<AuthIdentity>>,
    session: Option<Extension<OperatorSession>>,
    Json(payload): Json<HeartbeatPayload>,
) -> Response {
    let auth = identity.as_ref().map(|ext| &ext.0);
    if !check_node_authorization(auth, &id) {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    let session = session.map(|Extension(s)| s);
    control::blocking(move || heartbeat(&state, &id, payload, session.as_ref())).await
}

fn heartbeat(
    state: &WebState,
    id: &str,
    payload: HeartbeatPayload,
    session: Option<&OperatorSession>,
) -> Response {
    let active = || current(state, session);
    if !active() {
        return authentication_required();
    }
    let node = state.workspace.node_by_id(id);
    if !active() {
        return authentication_required();
    }
    match node {
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "node_id": id, "error": format!("node {id} was not found") })),
            )
                .into_response();
        }
        Ok(_) => {}
        Err(err) => {
            log::error!("Could not read the heartbeat target {id}: {err:#}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "the node list could not be read",
            )
                .into_response();
        }
    }
    let agent_version = match validate_agent_version(payload.agent_version.as_deref()) {
        Ok(version) => version,
        Err(message) => return (StatusCode::BAD_REQUEST, message).into_response(),
    };
    let result = if session.is_some() {
        state
            .commands
            .record_hermes_heartbeat_while(id, agent_version.as_deref(), active)
    } else {
        state
            .commands
            .record_hermes_heartbeat(id, agent_version.as_deref())
            .map(Some)
    };
    match result {
        Ok(None) => authentication_required(),
        Ok(Some(true)) => {
            // Reported, never assumed: an agent reads this to decide whether
            // it is allowed to act on its own, so an absent grant has to come
            // back as false. A grant this process could not read is not an
            // absent grant, though: the beat itself is already stored, so the
            // answer says that and leaves the grant unknown rather than
            // inventing a refusal the operator never made.
            match state.workspace.load_hermes_agent(id) {
                Ok(assoc) => Json(json!({
                    "status": "ok",
                    "node_id": id,
                    "autonomous_healing": assoc.is_some_and(|a| a.enabled && a.autonomous_healing),
                }))
                .into_response(),
                Err(e) => {
                    log::error!(
                        "Hermes heartbeat for {id} was recorded but its grant could not be read: {e:#}"
                    );
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({
                            "status": "recorded",
                            "node_id": id,
                            "autonomous_healing": Value::Null,
                            "error": "the autonomous healing grant could not be read, so this answer neither grants nor refuses it",
                        })),
                    )
                        .into_response()
                }
            }
        }
        // A heartbeat is a report from an agent the operator enrolled. It is not
        // itself an enrolment: accepting one for an instance with no association
        // used to create that association with self-healing already switched on.
        Ok(Some(false)) => (
            StatusCode::FORBIDDEN,
            format!("the guest agent is not enabled for instance {id}"),
        )
            .into_response(),
        Err(e) => {
            log::error!("Failed to record Hermes agent heartbeat for {id}: {e:#}");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal server error").into_response()
        }
    }
}

fn validate_agent_version(raw: Option<&str>) -> Result<Option<String>, &'static str> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 || trimmed.chars().any(char::is_control) {
        return Err("agent_version must be 1..=64 printable characters");
    }
    Ok(Some(trimmed.to_string()))
}

/// GET /api/nodes/{id}/agent
pub async fn agent_status(
    State(state): State<WebState>,
    Path(id): Path<String>,
    identity: Option<Extension<AuthIdentity>>,
) -> Response {
    let auth = identity.as_ref().map(|ext| &ext.0);
    if !check_node_authorization(auth, &id) {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }
    control::blocking_read(move || read_status(&state, &id)).await
}

fn read_status(state: &WebState, id: &str) -> Response {
    let snapshot = match state.workspace.agent_snapshot(id, false) {
        Ok(snapshot) => snapshot,
        Err(err) => {
            log::error!("Could not read the agent target {id}: {err:#}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "the node list could not be read",
            )
                .into_response();
        }
    };
    let Some(snapshot) = snapshot else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "node_id": id, "error": format!("node {id} was not found") })),
        )
            .into_response();
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    // An instance with no association is not enrolled. Standing in a default
    // `HermesAgentAssociation` here answered `enabled: true` and
    // `autonomous_healing: true` for exactly that case — an agent reads this to
    // decide what it may do, so the unenrolled state has to be reported as
    // itself rather than as a permissive default.
    let association = match snapshot.association {
        Ok(association) => association,
        // An instance whose association could not be read is not an instance
        // with no agent. This is what a copilot reads to decide whether it is
        // enrolled at all, and the instance page already refuses to render
        // rather than guess. The caller here may be a third-party model
        // holding nothing but this instance credential, so the reason stays
        // in the log and the fields come back unknown instead of false.
        Err(err) => {
            log::error!("Could not read the agent association for {id}: {err:#}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "node_id": id,
                    "error": "The agent association for this instance could not be read, so this answer says nothing about enrolment, the healing grant or the last heartbeat.",
                    "enrolled": Value::Null,
                    "enabled": Value::Null,
                    "autonomous_healing": Value::Null,
                    "agent_version": Value::Null,
                    "last_heartbeat_unix": Value::Null,
                    "is_alive": Value::Null,
                })),
            )
                .into_response();
        }
    };
    let Some(assoc) = association else {
        return Json(json!({
            "node_id": id,
            "enrolled": false,
            "enabled": false,
            "autonomous_healing": false,
            "agent_version": Value::Null,
            "last_heartbeat_unix": Value::Null,
            "is_alive": false,
        }))
        .into_response();
    };
    let summary = assoc.summary(now);
    Json(json!({
        "node_id": assoc.node_id,
        "enrolled": true,
        "enabled": summary.enabled,
        "autonomous_healing": summary.autonomous_healing,
        "agent_version": summary.agent_version,
        "last_heartbeat_unix": summary.last_heartbeat_unix,
        "is_alive": summary.is_alive,
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wallet::ApiToken;

    #[test]
    fn local_reads_recheck_enrolment_without_wrapping_live_or_mutating_tools() {
        for tool in [
            "get_workspace_nodes",
            "get_workspace_events",
            "get_node_config",
            "get_private_labs",
            "get_workspace_identity",
            "get_node_logs",
            "get_runtime_events",
            "get_monitoring_health",
        ] {
            assert!(local_read(tool), "{tool}");
        }
        for tool in [
            "get_node_status",
            "get_peer_health",
            "get_mempool_status",
            "get_signer_audit",
            "get_neofs_status",
            "restart_node",
            "take_snapshot",
            "query_node_rpc",
        ] {
            assert!(!local_read(tool), "{tool}");
        }
    }

    #[test]
    fn session_identity_authorizes_any_node() {
        let session = AuthIdentity::Session;
        assert!(check_node_authorization(Some(&session), "node-1"));
        assert!(check_node_authorization(Some(&session), "node-2"));
    }

    #[test]
    fn unauthenticated_is_rejected() {
        assert!(!check_node_authorization(None, "node-1"));
    }

    #[test]
    fn admin_all_token_authorizes_any_node() {
        let (token, _) = ApiToken::generate("admin-token", vec![TokenPermission::AdminAll]);
        let auth = AuthIdentity::Token(Box::new(token));
        assert!(check_node_authorization(Some(&auth), "node-1"));
        assert!(check_node_authorization(Some(&auth), "node-2"));
    }

    #[test]
    fn hermes_agent_token_is_strictly_scoped_to_its_node() {
        let (token, _) = ApiToken::generate(
            "hermes-node-1",
            vec![TokenPermission::HermesAgent("node-1".to_string())],
        );
        let auth = AuthIdentity::Token(Box::new(token));
        assert!(check_node_authorization(Some(&auth), "node-1"));
        assert!(!check_node_authorization(Some(&auth), "node-2"));
    }

    #[test]
    fn read_fleet_token_cannot_access_mcp() {
        let (token, _) = ApiToken::generate("read-only", vec![TokenPermission::ReadFleet]);
        let auth = AuthIdentity::Token(Box::new(token));
        assert!(!check_node_authorization(Some(&auth), "node-1"));
    }

    #[test]
    fn hermes_config_snippet_formats_mcp_yaml() {
        let snippet = crate::agents::generate_hermes_config_snippet(
            "node-abc-123",
            "alpha",
            "http://127.0.0.1:8080/api/nodes/node-abc-123/mcp",
        );
        assert!(snippet.contains("neonexus_node_abc_123:"));
        assert!(snippet.contains("get_node_config"));
        assert!(snippet.contains("smoke_test_node"));
        assert!(snippet.contains("get_node_iac"));
        assert!(snippet.contains("get_plugin_state"));
        // The snippet documents what this credential can do, and the endpoint
        // refuses a whole-workspace export to it. Listing the tool as granted
        // would send an operator looking for a capability that is not there.
        assert!(snippet.contains("Deliberately NOT granted: take_snapshot"));
    }

    /// The snippet is the operator's only statement of what the credential can
    /// do, so it has to describe the rule the router actually applies.
    ///
    /// It used to say the token "is refused on every route outside
    /// /api/nodes/{id}/", which is true only of a token that holds nothing
    /// else: `AuthIdentity::confined_to_nodes` returns `None` as soon as the
    /// token also carries a fleet-wide read grant, and the MCP endpoint uses a
    /// second, stricter definition. One token alive with both grants and an
    /// operator who believes the model is instance-scoped has handed it the
    /// fleet's metrics and another instance's log tail.
    #[test]
    fn the_snippet_states_the_scope_rule_the_router_applies() {
        let snippet = crate::agents::generate_hermes_config_snippet(
            "node-abc-123",
            "alpha",
            "http://127.0.0.1:8080/api/nodes/node-abc-123/mcp",
        );
        assert!(snippet.contains("holding ONLY this instance's agent grant"));
        assert!(snippet.contains("A token that ALSO holds a"));
        assert!(
            !snippet.contains("The token above"),
            "the unconditional claim must be gone: {snippet}"
        );
    }

    /// The generated snippet is what an operator pastes into the agent
    /// profile, so a tool the confined credential can call must be named
    /// there. Four tools had been added without updating it.
    #[test]
    fn the_snippet_names_every_tool_the_confined_credential_offers() {
        let snippet = crate::agents::generate_hermes_config_snippet(
            "node-abc-123",
            "alpha",
            "http://127.0.0.1:8080/api/nodes/node-abc-123/mcp",
        );
        let missing = crate::web::api::hermes_tools::catalogue(true)
            .into_iter()
            .filter_map(|tool| {
                tool.get("name")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .filter(|name| !snippet.contains(name.as_str()))
            .collect::<Vec<_>>();
        assert!(
            missing.is_empty(),
            "the snippet omits confined tools: {missing:?}"
        );
    }
}
