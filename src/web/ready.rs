//! Readiness probe for an orchestrator.
//!
//! `/healthz` answers "is this process alive". `/ready` answers "should work
//! come here": it reports `503` while the workspace is blocked, so a load
//! balancer or a Kubernetes service stops sending traffic to an instance that
//! cannot serve it, and starts again once the operator has fixed what is
//! blocking.
//!
//! The probe is public, like `/healthz` and `/api/public/status`, and it says
//! only what those already publish: a verdict and counts. Which node is
//! blocked, and where its configuration lives, stay behind the operator
//! session and `/api/readiness`.
//!
//! Being public and being polled every few seconds is what makes this the one
//! endpoint whose cost has to be bounded: one evaluation renders the expected
//! configuration of every node in the fleet, so the answer is held for a short
//! window and the evaluation itself is moved off the async workers and given a
//! deadline. `/api/readiness` keeps the live path for a caller that is allowed
//! to see the findings.

use std::time::Duration;

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use log::error;

use super::{api, WebState};

/// How long one answer is reused.
///
/// Three seconds is below any interval an orchestrator polls at, so the
/// verdict stays current for the routing decision it is used for, while a
/// burst of probes costs one evaluation instead of one each.
const ANSWER_WINDOW: Duration = Duration::from_secs(3);

/// An evaluation that outruns this is not answered from.
///
/// A probe that hangs is worse than a probe that says it could not judge: the
/// caller would otherwise hold the connection until its own timeout, and the
/// instance would look alive to the thing deciding whether to send it work.
const EVALUATION_TIMEOUT: Duration = Duration::from_secs(5);

/// `200` when the workspace can serve, `503` when it is blocked or cannot be
/// judged.
pub async fn ready(State(state): State<WebState>) -> Response {
    if let Some(sample) = state.cached_readiness(ANSWER_WINDOW) {
        return (sample.status, Json(sample.payload)).into_response();
    }

    // Reading the workspace and rendering configuration on disk is blocking
    // work. On an async worker it stalls every other request this process is
    // serving for as long as the fleet is large.
    let state_for_task = state.clone();
    let evaluation = tokio::time::timeout(
        EVALUATION_TIMEOUT,
        tokio::task::spawn_blocking(move || api::fleet_diagnostics(&state_for_task)),
    )
    .await;

    let diagnostics = match evaluation {
        Ok(Ok(Ok(diagnostics))) => Some(diagnostics),
        Ok(Ok(Err(error))) => {
            // A workspace that cannot be read is not a workspace that can serve.
            error!("NeoNexus readiness probe failed: {error:#}");
            None
        }
        Ok(Err(error)) => {
            error!("NeoNexus readiness evaluation task failed: {error}");
            None
        }
        Err(_) => {
            error!("NeoNexus readiness evaluation did not finish within {EVALUATION_TIMEOUT:?}");
            None
        }
    };

    let Some(diagnostics) = diagnostics else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "status": "unknown" })),
        )
            .into_response();
    };

    let probe = api::readiness::probe(&diagnostics);
    let status = if probe.status == "blocked" {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    };
    let payload =
        serde_json::to_value(&probe).unwrap_or_else(|_| serde_json::json!({ "status": "unknown" }));
    state.store_readiness(status, payload.clone());
    (status, Json(payload)).into_response()
}
