//! Route table and browser authentication boundary. Operator pages require a
//! session, and every state-changing operator request must also prove the exact
//! browser origin. The caller-facing signer relay keeps its bearer boundary.

use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use std::time::Duration;
use tower_http::timeout::TimeoutLayer;

use super::api_tokens::{api_permissions::RequiredPermission, require_permission, AuthIdentity};
use super::{
    api, api_tokens, control, health, pages, plugin_ops, public_api, ready, signer_api,
    signer_control, snapshot_ops, wallet_ops, WebState,
};
use crate::signer_client::MAX_REQUEST_BODY_BYTES;

pub fn build_router(state: WebState) -> Router {
    let signer_timeout = state
        .signer()
        .map(|client| {
            client
                .config()
                .timeout()
                .saturating_add(Duration::from_secs(2))
        })
        .unwrap_or_else(|_| Duration::from_secs(15))
        .max(Duration::from_secs(15));

    // The public relay accepts raw bytes so workload signatures remain valid.
    // Bound those bytes before allocation and keep this layer off unrelated
    // browser and API routes.
    let signer_relay = Router::new()
        .route(
            "/signer/api/v1/sign/transaction",
            post(signer_api::sign_transaction),
        )
        .route(
            "/signer/api/v1/sign/consensus",
            post(signer_api::sign_consensus),
        )
        .route(
            "/signer/api/v1/sign/eip191-fulfillment",
            post(signer_api::sign_eip191_fulfillment),
        )
        .route("/signer/api/v1/sign/raw", post(signer_api::sign_raw))
        .route("/signer/api/v1/keys/{id}", get(signer_api::key_info))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        // The outer admission layer runs before request extraction, so slow or
        // incomplete bodies consume the same bounded slots as active signer
        // calls. The timeout bounds header/body reading as well as dispatch.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            signer_api::admit,
        ))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            signer_timeout,
        ));

    let public = Router::new()
        .route(
            "/login",
            get(pages::login::login_page).post(pages::login::login_submit),
        )
        .route("/healthz", get(health::healthz))
        // Liveness says the process is alive; readiness says the workspace can
        // serve. An orchestrator needs the second one, and it needs it to be
        // honest, so a blocked workspace answers 503 here.
        .route("/ready", get(ready::ready))
        .route("/api/public/status", get(public_api::status))
        // The signing API is deliberately outside the session layer, which is
        // not the same as outside authentication: a caller is a program holding
        // a bearer token or workload identity, and the custody service checks
        // that proof, its origin binding and its key grant itself — this
        // workbench forwards the credential and decides nothing. Wrapping these paths in
        // `require_session` would answer `401` from a layer that has never heard
        // of the caller, and would keep the attempt out of the service's audit
        // trail.
        .merge(signer_relay);
    let protected = Router::new()
        .route("/", get(pages::home::home))
        .route("/nodes", get(pages::nodes::node_list))
        .route(
            "/nodes/new",
            get(pages::node_editor::new_form).post(pages::node_editor::create),
        )
        .route("/nodes/{id}", get(pages::nodes::node_detail))
        .route(
            "/nodes/{id}/edit",
            get(pages::node_editor::edit_form).post(pages::node_editor::update),
        )
        .route(
            "/nodes/{id}/delete",
            get(pages::nodes::delete_form).post(pages::nodes::delete),
        )
        .route("/nodes/{id}/start", post(control::node_start))
        .route("/nodes/{id}/stop", post(control::node_stop))
        .route("/nodes/{id}/restart", post(control::node_restart))
        .route("/nodes/{id}/smoke-test", post(control::smoke_test_node))
        .route("/nodes/{id}/smoke", post(control::smoke_test_node))
        .route("/nodes/batch-action", post(control::batch_node_action))
        .route(
            "/nodes/{id}/signer",
            post(pages::nodes::save_signer_binding),
        )
        .route(
            "/nodes/{id}/agent/token",
            post(pages::nodes::provision_hermes_token),
        )
        .route(
            "/nodes/{id}/agent/toggle-healing",
            post(pages::nodes::toggle_hermes_healing),
        )
        .route(
            "/nodes/{id}/hermes/skills",
            post(pages::nodes::write_hermes_skill),
        )
        .route(
            "/nodes/{id}/hermes/skills/{skill_id}/state",
            post(pages::nodes::set_hermes_skill_state),
        )
        .route(
            "/nodes/{id}/hermes/skills/{skill_id}/delete",
            get(pages::nodes::delete_hermes_skill_form).post(pages::nodes::delete_hermes_skill),
        )
        .route("/monitor", get(pages::monitor::monitor))
        .route(
            "/assistant",
            get(pages::assistant::page)
                .post(pages::assistant::submit)
                .layer(DefaultBodyLimit::max(8192)),
        )
        .route(
            "/assistant/preview",
            post(pages::assistant::transactions::preview).layer(DefaultBodyLimit::max(2048)),
        )
        .route(
            "/assistant/sign",
            post(pages::assistant::transactions::sign).layer(DefaultBodyLimit::max(16384)),
        )
        .route(
            "/compare",
            get(pages::compare::page).post(pages::compare::switch),
        )
        .route(
            "/compare/routes/{name}/delete",
            get(pages::compare::remove_route_form),
        )
        .route("/logs", get(pages::logs::logs).post(control::clear_logs))
        .route("/nodes/{id}/logs/download", get(pages::logs::download_logs))
        // Truncating one node's log is destructive and cannot be undone, so it
        // is reached through a GET confirmation page like the workspace reset
        // below; the POST that follows is what truncates.
        .route(
            "/nodes/{id}/logs/clear",
            get(pages::logs::clear_node_logs_confirmation).post(control::clear_node_logs),
        )
        // The destructive log reset gets its own confirmation page. A GET, so
        // the operator has to go through it deliberately, and the deletion
        // itself is the POST that follows.
        .route("/logs/clear", get(pages::logs::clear_logs_confirmation))
        .route("/operations", get(pages::operations::operations))
        .route(
            "/operations/support-bundle",
            post(control::export_support_bundle),
        )
        .route(
            "/operations/support-bundles/{file_name}",
            get(control::download_support_bundle),
        )
        .route(
            "/operations/readiness-report",
            post(control::export_readiness_report),
        )
        .route(
            "/operations/integrity-check",
            post(control::check_workspace_integrity),
        )
        .route(
            "/operations/release-verify",
            post(control::verify_release_package),
        )
        .route(
            "/nodes/{id}/config/reconcile",
            post(control::reconcile_node_config),
        )
        .route(
            "/nodes/{id}/restart-hold",
            post(control::toggle_restart_hold),
        )
        .route(
            "/nodes/{id}/rebind-runtime",
            post(control::rebind_node_runtime),
        )
        .route(
            "/nodes/{id}/runtime-root",
            get(pages::nodes::prepare_runtime_root).post(control::prepare_node_runtime_root),
        )
        .route("/nodes/{id}/network", post(control::update_node_network))
        .route("/nodes/{id}/peers", post(control::update_node_peers))
        .route("/nodes/{id}/labels", post(control::update_node_labels))
        .route("/nodes/{id}/rpc", post(pages::nodes::execute_node_rpc))
        .route(
            "/nodes/{id}/wallet",
            post(pages::nodes::save_wallet_binding),
        )
        .route("/events", get(pages::events::events))
        .route("/events/export", post(pages::events::export_events))
        .route("/alerts", get(pages::alerts::alerts))
        .route("/alerts/routing", post(control::save_alert_routing))
        .route(
            "/alerts/routing/preview",
            post(control::preview_alert_routing),
        )
        .route("/federation", get(pages::federation::federation))
        .route("/federation/new", post(pages::federation::create))
        .route("/federation/{id}", post(pages::federation::update))
        // The save route above existed with nothing pointing at it. This is
        // the page an operator reaches to change one field of a peer.
        .route("/federation/{id}/edit", get(pages::federation::edit))
        .route(
            "/federation/{id}/delete",
            get(pages::federation::delete_form).post(pages::federation::delete),
        )
        .route("/federation/{id}/toggle", post(pages::federation::toggle))
        .route("/federation/{id}/probes", get(pages::federation::probes))
        .route("/roles", get(pages::roles::roles))
        .route("/skills", get(pages::skills::skills))
        .route(
            "/private-network",
            get(pages::labs::page).post(pages::labs::apply),
        )
        .route("/nodes/{id}/role", post(pages::roles::apply_role))
        .route("/config", get(pages::config::config))
        .route("/config/export", post(pages::config::export_all))
        .route(
            "/config/reconcile-all",
            post(control::reconcile_all_configs),
        )
        .route("/plugins", get(pages::plugins::plugins))
        .route("/plugins/{id}/toggle", post(pages::plugins::toggle))
        // Deleting an installed package removes a directory, so it is reached
        // through a GET confirmation page; the POST that follows is what
        // deletes.
        .route(
            "/plugins/{node_id}/packages/{plugin_id}/remove",
            get(pages::plugins::remove_package_form).post(pages::plugins::remove_package),
        )
        .route(
            "/assistant/install",
            post(plugin_ops::install_from_chat).layer(DefaultBodyLimit::max(
                crate::plugins::PLUGIN_PACKAGE_MAX_BYTES as usize,
            )),
        )
        .route(
            "/plugins/install",
            // A plugin package may be up to 2 GiB, far past the default request
            // body cap; the handler streams it and enforces the size limit
            // itself, so we use max() instead of disable() for proper scoping.
            post(plugin_ops::install_plugin).layer(DefaultBodyLimit::max(
                crate::plugins::PLUGIN_PACKAGE_MAX_BYTES as usize,
            )),
        )
        .route("/runtimes", get(pages::runtimes::runtimes))
        .route("/runtimes/install", post(pages::runtimes::install))
        .route("/runtimes/catalog", post(pages::runtimes::save_catalog))
        .route(
            "/runtimes/catalog/{id}/delete",
            get(pages::runtimes::delete_catalog_form).post(pages::runtimes::delete_catalog),
        )
        // Forgetting an installation record is destructive in the sense that
        // matters here — the workspace stops registering the package — so it is
        // reached through a GET confirmation page like every other removal.
        .route(
            "/runtimes/installations/{package_id}/delete",
            get(pages::runtimes::delete_installation_form)
                .post(pages::runtimes::delete_installation),
        )
        .route("/snapshots", get(pages::snapshots::snapshots))
        .route("/snapshots/save", post(snapshot_ops::save_snapshot))
        .route(
            "/snapshots/catalog",
            post(snapshot_ops::browse_snapshot_catalog),
        )
        .route(
            "/snapshots/{snapshot_id}/verify",
            post(snapshot_ops::verify_snapshot),
        )
        .route(
            "/snapshots/{snapshot_id}/download",
            post(snapshot_ops::download_snapshot),
        )
        .route(
            "/snapshots/{snapshot_id}/cache",
            post(snapshot_ops::cache_snapshot),
        )
        // Applying a fast-sync archive rewrites a node's chain data directory
        // and cannot be undone, so it is reached through a page that says what
        // will be written and where. The POST that follows is what writes.
        .route(
            "/snapshots/{snapshot_id}/apply/{node_id}",
            get(pages::snapshots::apply_confirmation).post(control::apply_snapshot),
        )
        // Forgetting a registered snapshot removes only the inventory record;
        // the page says so before the POST follows, like every other removal.
        .route(
            "/snapshots/{snapshot_id}/remove",
            get(pages::snapshots::remove_confirmation).post(snapshot_ops::remove_snapshot),
        )
        .route("/wallets", get(pages::wallets::wallets))
        .route("/wallets/import", post(wallet_ops::import_wallet_profile))
        .route("/wallets/validate", post(wallet_ops::validate_wallet_file))
        .route(
            "/wallets/{id}/verify",
            post(wallet_ops::verify_wallet_profile),
        )
        .route(
            "/wallets/{id}/delete",
            get(wallet_ops::show_delete_form).post(wallet_ops::delete_wallet_profile),
        )
        .route(
            "/backup",
            get(pages::backup::backup_page).post(control::handle_backup_export),
        )
        .route("/backup/import", post(control::handle_backup_import))
        .route(
            "/backup/archive/{file_name}",
            get(pages::backup::download_archive),
        )
        .route("/signer", get(pages::signer::signer))
        .route(
            "/signer/backends",
            get(pages::signer::backends_page).post(signer_control::register_backend),
        )
        .route(
            "/signer/backends/reload",
            post(signer_control::reload_registry),
        )
        .route(
            "/signer/backends/{id}/remove",
            get(pages::signer::backend_remove_form).post(signer_control::remove_backend),
        )
        .route(
            "/signer/backends/{id}/route",
            post(signer_control::set_route),
        )
        .route("/signer/keys/generate", post(signer_control::generate))
        .route("/signer/keys/{id}", get(pages::signer::key_detail))
        .route(
            "/signer/keys/{id}/delete",
            get(pages::signer::delete_form).post(signer_control::delete_key),
        )
        .route(
            "/signer/keys/{id}/state",
            post(signer_control::set_key_state),
        )
        .route(
            "/signer/keys/{id}/policy",
            post(signer_control::save_policy),
        )
        .route("/signer/callers", post(signer_control::create_caller))
        .route(
            "/signer/callers/workload",
            post(signer_control::create_workload_caller),
        )
        .route(
            "/signer/callers/{id}/rotate",
            get(pages::signer::caller_rotate_form).post(signer_control::rotate_caller),
        )
        .route(
            "/signer/callers/{id}/state",
            post(signer_control::set_caller_state),
        )
        .route(
            "/signer/callers/{id}/delete",
            get(pages::signer::caller_delete_form).post(signer_control::delete_caller),
        )
        .route("/metrics", get(pages::metrics_page::metrics))
        .route("/settings", get(pages::settings::settings))
        .route(
            "/settings/api-tokens",
            get(pages::api_tokens::api_tokens_page),
        )
        .route(
            "/settings/api-tokens/create",
            post(pages::api_tokens::create_token),
        )
        .route(
            "/settings/api-tokens/{token_id}/rotate",
            get(pages::api_tokens::rotate_form).post(pages::api_tokens::rotate_token),
        )
        .route(
            "/settings/api-tokens/{token_id}/delete",
            get(pages::api_tokens::delete_form).post(pages::api_tokens::delete_token),
        )
        .route("/settings/density", post(control::save_density))
        .route("/settings/watchdog", post(control::save_watchdog))
        .route(
            "/settings/rpc-health",
            post(control::save_rpc_health_monitor),
        )
        .route(
            "/settings/federation",
            post(control::save_federation_monitor),
        )
        .route(
            "/settings/runtime-upgrade",
            post(control::save_runtime_upgrade_policy),
        )
        .route("/logout", post(logout))
        .route(
            "/api/fleet",
            get(api::fleet).route_layer(middleware::from_fn(|req: Request, next: Next| {
                require_permission(req, next, RequiredPermission::ReadFleet)
            })),
        )
        .route(
            "/api/readiness",
            get(api::readiness).route_layer(middleware::from_fn(|req: Request, next: Next| {
                require_permission(req, next, RequiredPermission::ReadReadiness)
            })),
        )
        .route(
            "/api/jobs",
            get(api::jobs).route_layer(middleware::from_fn(|req: Request, next: Next| {
                require_permission(req, next, RequiredPermission::ReadFleet)
            })),
        )
        .route(
            "/api/metrics-prometheus",
            get(api::metrics_prometheus).route_layer(middleware::from_fn(
                |req: Request, next: Next| {
                    require_permission(req, next, RequiredPermission::ReadFleet)
                },
            )),
        )
        .route(
            "/public-metrics",
            get(api::metrics_prometheus).route_layer(middleware::from_fn(
                |req: Request, next: Next| {
                    require_permission(req, next, RequiredPermission::ReadFleet)
                },
            )),
        )
        .route(
            "/api/nodes/{node_id}/metrics",
            get(api::node_metrics).route_layer(middleware::from_fn(|req: Request, next: Next| {
                require_permission(req, next, RequiredPermission::ReadFleet)
            })),
        )
        .route(
            "/api/nodes/{node_id}/logs/tail",
            get(api::node_logs_tail).route_layer(middleware::from_fn(
                |req: Request, next: Next| {
                    require_permission(req, next, RequiredPermission::ReadFleet)
                },
            )),
        )
        .route(
            "/api/plugins",
            get(api::plugins).route_layer(middleware::from_fn(|req: Request, next: Next| {
                require_permission(req, next, RequiredPermission::ReadFleet)
            })),
        )
        .route(
            // Alias for /logs GET. It serves one instance's raw stdout/stderr
            // selected by `?node=`, so it carries at least as much as
            // /api/fleet and is gated the same way.
            "/api/logs",
            get(pages::logs::logs).route_layer(middleware::from_fn(|req: Request, next: Next| {
                require_permission(req, next, RequiredPermission::ReadFleet)
            })),
        )
        .route(
            "/api/nodes/{id}/iac",
            get(api::node_iac).route_layer(middleware::from_fn(|req: Request, next: Next| {
                require_permission(req, next, RequiredPermission::ReadFleet)
            })),
        )
        .route(
            "/api/fleet/iac",
            get(api::fleet_iac).route_layer(middleware::from_fn(|req: Request, next: Next| {
                require_permission(req, next, RequiredPermission::ReadFleet)
            })),
        )
        .route(
            "/api/nodes/{id}/mcp",
            post(api::hermes_mcp::routed_mcp_endpoint),
        )
        .route(
            "/api/nodes/{id}/agent/heartbeat",
            post(api::hermes_mcp::routed_heartbeat),
        )
        .route("/api/nodes/{id}/agent", get(api::hermes_mcp::agent_status))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            require_session,
        ));

    public
        .merge(protected)
        // Outside the session layer on purpose: an address that does not exist
        // does not exist for a signed-out operator either, so answering `404`
        // discloses nothing that redirecting to `/login` would not. Inside the
        // layer every mistyped URL would bounce to the sign-in page and look
        // like a session problem.
        .fallback(pages::not_found::not_found)
        // Set after every route is registered, because axum installs it onto the
        // method routers that already exist. axum's default `405` has an empty
        // body: an operator who typed a form's address into the address bar gets
        // a blank page, with nothing to say the address was real and only the
        // method was wrong. The `Allow` header is still attached by axum around
        // this handler, so a tool loses nothing.
        .method_not_allowed_fallback(pages::method_not_allowed::method_not_allowed)
        .layer(middleware::from_fn_with_state(
            state.clone(),
            super::security_headers::apply,
        ))
        .with_state(state)
}

pub(super) fn passive_refresh(method: &Method, uri: &axum::http::Uri) -> bool {
    if method != Method::GET {
        return false;
    }
    match uri.path() {
        "/api/fleet" => super::html::query_value(uri.query(), "view").as_deref() == Some("process"),
        // Match Axum's decoded LogQuery for both registrations of logs().
        "/logs" | "/api/logs" => {
            url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
                .find(|(name, _)| name == "stream")
                .is_some_and(|(_, value)| value == "1")
        }
        _ => false,
    }
}

async fn require_session(
    State(state): State<WebState>,
    mut request: Request,
    next: Next,
) -> Response {
    let session_id = session_from_cookie(request.headers().get(header::COOKIE));
    let bearer_token = bearer_token_from_request(&request);
    let is_api =
        request.uri().path().starts_with("/api/") || request.uri().path() == "/public-metrics";

    let passive = passive_refresh(request.method(), request.uri());
    let valid = if passive {
        state.auth.session_is_current(session_id)
    } else {
        state.auth.session_is_valid(session_id)
    };
    if valid {
        if is_unsafe_method(request.method())
            && !state
                .web_security()
                .allows_unsafe_request(request.headers())
        {
            return (
                StatusCode::FORBIDDEN,
                "state-changing requests require the configured web Origin or Referer",
            )
                .into_response();
        }
        // A slow read can finish after logout or expiry in another tab. Do
        // not release that response or refresh the session a second time.
        let path = request.uri().path();
        let guard = passive
            || (matches!(path, "/compare" | "/events" | "/private-network")
                && request.method() == Method::GET)
            || matches!(
                path,
                "/" | "/assistant"
                    | "/logs"
                    | "/api/logs"
                    | "/nodes"
                    | "/monitor"
                    | "/metrics"
                    | "/api/fleet"
                    | "/api/metrics-prometheus"
                    | "/public-metrics"
            )
            || (path.starts_with("/api/nodes/")
                && (path.ends_with("/logs/tail")
                    || path.ends_with("/metrics")
                    || path.ends_with("/agent")
                    || path.ends_with("/agent/heartbeat")))
            || (path.starts_with("/nodes/")
                && (request.method() == Method::GET || path.ends_with("/rpc")));
        let guarded_session = session_id.filter(|_| guard).map(str::to_owned);
        if path.starts_with("/api/nodes/")
            && (path.ends_with("/mcp") || path.ends_with("/agent/heartbeat"))
        {
            // Only an authenticated browser session can supply this context.
            // Operator bearer tokens also have AuthIdentity::Session.
            if let Some(id) = session_id.map(str::to_owned) {
                request
                    .extensions_mut()
                    .insert(api::hermes_mcp::OperatorSession(id));
            }
        }
        request.extensions_mut().insert(AuthIdentity::Session);
        let response = next.run(request).await;
        if let Some(id) = guarded_session {
            if !state.auth.session_is_current(Some(&id)) {
                state.conversations.forget(&id);
                return if is_api {
                    authentication_required()
                } else {
                    Redirect::to("/login?expired=1").into_response()
                };
            }
        }
        return response;
    }

    // Try Bearer token authentication
    if let Some(token_secret) = bearer_token {
        if state.auth.token_matches(&token_secret) && is_api {
            request.extensions_mut().insert(AuthIdentity::Session);
            return next.run(request).await;
        }
        match state.workspace.verify_token_secret(&token_secret) {
            Ok(Some(token)) => {
                // The token authenticates the caller; per-route `require_permission`
                // layers then authorize the specific endpoint against its grants.
                if is_api {
                    let identity = AuthIdentity::Token(Box::new(token));
                    // A token confined to one instance never leaves that instance's
                    // own namespace. Without this, "authenticated" was enough to
                    // reach any route that happened to carry no permission layer,
                    // so a guest agent issued to one node could read another node's
                    // logs. Deciding here rather than per route means the default
                    // for anything added later is denial.
                    if let Some(node_ids) = identity.confined_to_nodes() {
                        let path = request.uri().path();
                        if !node_ids
                            .iter()
                            .any(|node_id| api_tokens::path_is_within_node_namespace(path, node_id))
                        {
                            let listed = node_ids.join(", ");
                            return (
                                StatusCode::FORBIDDEN,
                                format!(
                                    "this credential is scoped to instance(s) {listed} and may only address /api/nodes/<one of them>/*"
                                ),
                            )
                                .into_response();
                        }
                    }
                    request.extensions_mut().insert(identity);
                    return next.run(request).await;
                }
                // Browser routes stay session-only so their CSRF-origin proof holds.
                return (
                    StatusCode::UNAUTHORIZED,
                    "Bearer tokens are only accepted on /api/* endpoints",
                )
                    .into_response();
            }
            Ok(None) => {}
            // A workspace that cannot be read did not reject the token. Reporting
            // 401 sends a CI client to rotate a credential that may be valid while
            // the database is unavailable, so name the server failure instead.
            Err(error) => {
                log::error!("failed to verify an API token: {error:#}");
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(serde_json::json!({ "error": "internal server error" })),
                )
                    .into_response();
            }
        }
    }

    // No valid authentication found
    if is_api {
        authentication_required()
    } else {
        Redirect::to("/login").into_response()
    }
}

pub(super) fn authentication_required() -> Response {
    (
        axum::http::StatusCode::UNAUTHORIZED,
        r#"{"error":"authentication required"}"#,
    )
        .into_response()
}

fn is_unsafe_method(method: &Method) -> bool {
    method != Method::GET && method != Method::HEAD && method != Method::OPTIONS
}

pub(super) fn session_from_cookie(cookie_header: Option<&header::HeaderValue>) -> Option<&str> {
    let cookies = cookie_header?.to_str().ok()?;
    cookies.split(';').find_map(|pair| {
        let (name, value) = pair.trim().split_once('=')?;
        (name == super::auth::SESSION_COOKIE).then_some(value.trim())
    })
}

/// Extract Bearer token from Authorization header.
///
/// Returns the token secret if present and properly formatted,
/// None otherwise.
fn bearer_token_from_request(request: &Request) -> Option<String> {
    let auth_header = request
        .headers()
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?;

    if !auth_header.starts_with("Bearer ") {
        return None;
    }

    Some(auth_header["Bearer ".len()..].to_string())
}

async fn logout(State(state): State<WebState>, request: Request) -> Response {
    let session_id = session_from_cookie(request.headers().get(header::COOKIE));
    state.auth.drop_session(session_id);
    if let Some(session) = session_id {
        state.conversations.forget(session);
    }
    (
        [
            (header::SET_COOKIE, state.clear_session_cookie()),
            (header::LOCATION, "/login".to_string()),
        ],
        StatusCode::SEE_OTHER,
    )
        .into_response()
}
