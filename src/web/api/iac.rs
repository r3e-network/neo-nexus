//! REST API endpoints for single-node IaC export and fleet-wide cluster manifests.

use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;

use crate::web::{
    pages::nodes::{
        generate_fleet_cloudformation_with_roles, generate_fleet_compose,
        generate_fleet_k8s_with_roles, generate_fleet_terraform_with_roles, generate_node_iac,
        sanitize_k8s_slug, IacFormat,
    },
    WebState,
};

#[derive(Deserialize)]
pub struct IacQuery {
    #[serde(default)]
    pub format: Option<String>,
}

/// GET /api/nodes/{id}/iac?format=k8s|docker|json|cli|cloudformation|terraform
pub async fn node_iac(
    State(state): State<WebState>,
    Path(id): Path<String>,
    Query(query): Query<IacQuery>,
) -> Response {
    let nodes = match state.workspace.list_nodes() {
        Ok(nodes) => nodes,
        Err(err) => {
            log::error!("Failed to load nodes for IaC export: {err:#}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "internal server error" })),
            )
                .into_response();
        }
    };
    let node = match nodes.into_iter().find(|n| n.id == id) {
        Some(node) => node,
        None => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": format!("Node {id} not found") })),
            )
                .into_response()
        }
    };

    let format = match query.format.as_deref() {
        Some(raw) => match raw.parse::<IacFormat>() {
            Ok(parsed) => parsed,
            Err(()) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({
                        "error": format!("unsupported IaC format '{raw}'; expected json, k8s, docker, cli, cloudformation, or terraform")
                    })),
                )
                    .into_response();
            }
        },
        None => IacFormat::Json,
    };

    // A duty, a signer and an enrolment that failed to read are not a node
    // that has none of them. Swallowing the error here hands an operator a
    // 200 with an attachment whose validator carries no duty and no signer,
    // and the only sign that anything went wrong is in this process's log.
    let role = match state.workspace.load_node_role(&node.id) {
        Ok(role) => role,
        Err(err) => return read_failure("the node duty for IaC export", &err),
    };
    let signer = match state.workspace.load_node_signer_key(&node.id) {
        Ok(signer) => signer,
        Err(err) => return read_failure("the node signer binding for IaC export", &err),
    };
    let assoc = match state.workspace.load_hermes_agent(&node.id) {
        Ok(assoc) => assoc,
        Err(err) => return read_failure("the node agent enrolment for IaC export", &err),
    };

    let (content, mime, ext) =
        generate_node_iac(&node, role, signer.as_ref(), assoc.as_ref(), format);

    let safe_name = sanitize_k8s_slug(&node.name);
    let filename = format!("node-{safe_name}.{ext}");

    attachment_response(content, mime, &filename)
}

#[derive(Deserialize)]
pub struct FleetIacQuery {
    #[serde(default)]
    pub format: Option<String>,
}

/// GET /api/fleet/iac?format=compose|k8s|cloudformation|terraform
pub async fn fleet_iac(
    State(state): State<WebState>,
    Query(query): Query<FleetIacQuery>,
) -> Response {
    let format_raw = query
        .format
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("compose");
    let format_lower = format_raw.to_ascii_lowercase();
    if !matches!(
        format_lower.as_str(),
        "compose"
            | "docker"
            | "k8s"
            | "kubernetes"
            | "yaml"
            | "cfn"
            | "cloudformation"
            | "aws"
            | "tf"
            | "terraform"
            | "hcl"
    ) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": format!("unsupported fleet IaC format '{format_raw}'; expected compose, k8s, cloudformation, or terraform")
            })),
        )
            .into_response();
    }

    let nodes = match state.workspace.list_nodes() {
        Ok(nodes) => nodes,
        Err(err) => {
            log::error!("Failed to load fleet nodes for IaC export: {err:#}");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": "internal server error" })),
            )
                .into_response();
        }
    };
    let roles = match state.workspace.list_node_roles() {
        Ok(roles) => roles,
        Err(err) => return read_failure("the fleet duties for IaC export", &err),
    };

    match format_lower.as_str() {
        "k8s" | "kubernetes" | "yaml" => attachment_response(
            generate_fleet_k8s_with_roles(&nodes, &roles),
            "application/x-yaml",
            "k8s-fleet.yaml",
        ),
        "cfn" | "cloudformation" | "aws" => attachment_response(
            generate_fleet_cloudformation_with_roles(&nodes, &roles),
            "application/x-yaml",
            "fleet-cloudformation.yaml",
        ),
        "tf" | "terraform" | "hcl" => attachment_response(
            generate_fleet_terraform_with_roles(&nodes, &roles),
            "application/x-tf",
            "fleet-main.tf",
        ),
        _ => attachment_response(
            generate_fleet_compose(&nodes),
            "application/x-yaml",
            "docker-compose.yml",
        ),
    }
}

/// A workspace read that failed while a manifest was being generated.
///
/// The caller is about to download a file that describes a fleet, so the
/// answer has to be an error rather than a manifest with the unread part
/// silently missing.
fn read_failure(subject: &str, err: &anyhow::Error) -> Response {
    log::error!("Failed to load {subject}: {err:#}");
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": "internal server error" })),
    )
        .into_response()
}

fn attachment_response(content: String, mime: &str, filename: &str) -> Response {
    let mut response = content.into_response();
    let headers = response.headers_mut();
    if let Ok(val) = HeaderValue::from_str(mime) {
        headers.insert(header::CONTENT_TYPE, val);
    }
    if let Ok(val) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, val);
    }
    response
}
