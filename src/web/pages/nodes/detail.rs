//! Node detail studio view: configuration facts, health history, plugins, and control bar.

use anyhow::Context;
use axum::{
    extract::{Form, Path, RawQuery, State},
    http::HeaderMap,
    response::{Html, IntoResponse, Redirect, Response},
};

use crate::{
    core::{chain_comparison::RouteRequest, node::NodeConfig, node_chain::rpc_failure},
    events::RuntimeEventFilter,
    web::{html, WebState},
};

use super::list::resolve_density;

pub async fn node_detail(
    State(state): State<WebState>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let origin = request_origin(&headers);
    let active_tab = html::query_value(query.as_deref(), "tab");
    // A pasted query on Health must not probe a running node for a hidden tab.
    let probe = active_tab.as_deref() == Some("tab-networking")
        && html::query_value(query.as_deref(), "probe").as_deref() == Some("chain");
    // A dropped handler cancels queued work and stops the next RPC in a
    // running probe. Never allocate a channel for a normal detail view.
    let (request, _lifetime) = probe.then(tokio::sync::oneshot::channel::<()>).unzip();
    let started = std::time::Instant::now();
    crate::web::control::blocking_read(move || {
        let session = crate::web::router::session_from_cookie(headers.get(axum::http::header::COOKIE));
        let active = || {
            request.as_ref().is_some_and(|r| !r.is_closed()) && state.auth.session_is_current(session)
        };
        let source = if active() {
            state.workspace.node_by_id(&id).ok().flatten()
                .filter(|n| n.rpc_port != 0 && n.status.is_running())
        } else {
            None
        };
        let role = source.as_ref()
            .filter(|n| n.node_type.family() == crate::types::ChainFamily::NeoN3)
            .and_then(|n| state.workspace.load_node_role(&n.id).ok());
        let verify = source.as_ref()
            .and_then(|n| state.engine_state().repository.networking_verifier(n, role).ok());
        let current = RouteRequest::session(&active)
            .guarding(|| verify.as_ref().context("Probe source unavailable")?());
        let live_probe = source.as_ref()
            .map(|node| probe_live_chain(&state, node, role, &current, started));
        let density = resolve_density(&state);
        let body = match render_detail(
            &state,
            &id,
            None,
            origin.as_deref(),
            live_probe.as_ref(),
            None,
            active_tab.as_deref().unwrap_or("tab-details"),
        ) {
            Ok(body) => body,
            Err(err) => {
                log::error!("Error rendering node detail for '{id}': {err:?}");
                let reason = if err.to_string() == "failed to load plugin state" {
                    "Node error. The workspace failed to load plugin state. Review installed plugins."
                } else {
                    "Node details unavailable. Reload the node list and try again."
                };
                let location = html::Flash::danger(reason.to_owned()).redirect("/nodes");
                return Redirect::to(&location).into_response();
            }
        };
        Html(html::layout_with_density(
            "Node",
            "nodes",
            html::flash(query.as_deref()),
            &body,
            density,
        ))
        .into_response()
    })
    .await
}

/// What the healing button on the node page posts.
#[derive(Default, serde::Deserialize)]
pub struct HealingForm {
    /// `yes` grants the agent autonomous self-healing restarts, `no` takes the
    /// grant away. The page states it, so the handler can refuse anything that
    /// does not.
    #[serde(default)]
    healing: String,
}

pub async fn toggle_hermes_healing(
    State(state): State<WebState>,
    Path(id): Path<String>,
    Form(input): Form<HealingForm>,
) -> Response {
    // Toggling this on an instance with no agent used to enrol it as a side
    // effect, which is not what the control says it does.
    let association = match state.workspace.load_hermes_agent(&id) {
        Ok(association) => association,
        // An association this process could not read is not an instance with
        // no agent. Telling the operator to enrol one here would send them to
        // provision a second copilot while the first may still hold a live
        // credential, and would report a grant nobody changed as untouched.
        Err(error) => {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "The agent association for this instance could not be read ({error}), so the autonomous healing grant was not changed."
                ))
                .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
            )
            .into_response();
        }
    };
    let Some(mut assoc) = association else {
        return Redirect::to(
            &html::Flash::danger(
                "Enable the guest agent for this instance before granting it autonomous healing.",
            )
            .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
        )
        .into_response();
    };
    // A control that negates the stored grant means a double click, a stale tab
    // or a replayed form takes away the grant the operator just gave — under a
    // success banner, with nothing in the journal saying so.
    let wanted = match input.healing.trim().to_ascii_lowercase().as_str() {
        "yes" | "1" | "true" | "on" => true,
        "no" | "0" | "false" | "off" => false,
        _ => {
            return Redirect::to(
                &html::Flash::danger(
                    "This control was submitted without saying what it should do. Use the button on the node page.",
                )
                .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
            )
            .into_response();
        }
    };
    let label = if wanted { "enabled" } else { "disabled" };
    if wanted == assoc.autonomous_healing {
        return Redirect::to(
            &html::Flash::ok(format!("Autonomous self-healing already {label}"))
                .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
        )
        .into_response();
    }
    assoc.autonomous_healing = wanted;
    match state.commands.save_hermes_agent(&assoc) {
        Ok(()) => {
            let mut message = format!("Autonomous self-healing {label}");
            if let Err(error) =
                state
                    .commands
                    .record_event(crate::core::operations::NewRuntimeEvent {
                        node_id: Some(id.clone()),
                        node_name: None,
                        kind: crate::core::operations::EventKind::NodeUpdated,
                        severity: crate::core::operations::EventSeverity::Info,
                        message: format!("Hermes autonomous healing {label} for node {id}"),
                    })
            {
                log::warn!("hermes healing change was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
            Redirect::to(
                &html::Flash::ok(message)
                    .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
            )
            .into_response()
        }
        Err(e) => Redirect::to(
            &html::Flash::danger(format!("Failed to update healing state: {e}"))
                .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
        )
        .into_response(),
    }
}

// There is deliberately no "test ping" control. It recorded a heartbeat the
// agent never sent, and the page then rendered the agent as active — a green
// badge manufactured by the very button that claimed to verify it. The agent
// reports to this console and the console cannot reach it, so nothing here can
// test liveness; the curl example in the card is the real check.

#[derive(Default, serde::Deserialize)]
pub struct ProvisionTokenForm {
    #[serde(default)]
    expires_days: String,
}

pub async fn provision_hermes_token(
    State(state): State<WebState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(form): Form<ProvisionTokenForm>,
) -> Response {
    // Both reads happen before anything is minted or revoked. A rotation that
    // cannot tell whether the agent is enrolled reports success and hands back
    // a secret every tool call refuses.
    let node = match state.workspace.list_nodes() {
        Ok(nodes) => match nodes.into_iter().find(|n| n.id == id) {
            Some(node) => node,
            None => {
                return Redirect::to(
                    &html::Flash::danger(format!("node {id} was not found")).redirect("/nodes"),
                )
                .into_response();
            }
        },
        Err(error) => {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "The workspace could not be read ({error}), so no credential was issued for {id} and nothing was revoked."
                ))
                .redirect("/nodes"),
            )
            .into_response();
        }
    };
    let expires_at_unix = match crate::wallet::api_token::parse_expiry_days(&form.expires_days) {
        Ok(expires) => expires,
        Err(problem) => {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "No credential was issued for {}: {problem}",
                    node.name
                ))
                .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
            )
            .into_response();
        }
    };
    let existing = match state.workspace.load_hermes_agent(&node.id) {
        Ok(association) => association,
        Err(error) => {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "The agent association for {} could not be read ({error}), so no credential was issued and nothing was revoked.",
                    node.name
                ))
                .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
            )
            .into_response();
        }
    };
    // Issuing an instance's credential is the act of enrolling its agent, so
    // enrol it here rather than minting a credential that every tool call
    // would then refuse. An association the operator switched off is switched
    // back on: the rotation used to report success and hand back a dead
    // secret. The autonomous healing grant is left exactly as the instance
    // page recorded it — letting a machine restart a node on its own is a
    // separate, louder decision this control does not make.
    let enrolment = match existing {
        Some(mut association) if !association.enabled => {
            association.enabled = true;
            Some(association)
        }
        Some(_) => None,
        None => Some(crate::agents::HermesAgentAssociation::enrolled(&node.id)),
    };
    if let Some(association) = enrolment {
        if let Err(error) = state.commands.save_hermes_agent(&association) {
            return Redirect::to(
                &html::Flash::danger(format!(
                    "The guest agent for {} could not be enabled ({error}), so no credential was issued and nothing was revoked.",
                    node.name
                ))
                .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
            )
            .into_response();
        }
    }
    let token_name = format!("hermes-agent-{}", node.name);
    let permission = crate::wallet::TokenPermission::HermesAgent(node.id.clone());
    // This control is how an operator rotates a leaked agent credential, so
    // it has to revoke what it replaces. Minting a second live token would
    // leave the operator believing a compromised secret no longer works.
    match state
        .commands
        .rotate_api_token_for_permission(&permission, &token_name, expires_at_unix)
    {
        Ok(rotation) => {
            let secret = rotation.secret;
            let revoked = rotation.revoked;
            let retained = rotation.retained;
            let journal_warning = state
                .commands
                .record_event(crate::core::operations::NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: crate::core::operations::EventKind::ApiTokenCreated,
                    // A credential that also carries a broader grant still
                    // holds this instance's agent permission after the
                    // rotation. That is not a clean rotation, so it is not
                    // journalled as one.
                    severity: if retained == 0 {
                        crate::core::operations::EventSeverity::Info
                    } else {
                        crate::core::operations::EventSeverity::Warning
                    },
                    message: match (revoked, retained) {
                        (0, 0) => format!(
                            "Provisioned scoped Hermes Agent token for {}",
                            node.name
                        ),
                        (1, 0) => format!(
                            "Rotated scoped Hermes Agent token for {}; the previous one was revoked",
                            node.name
                        ),
                        (count, 0) => format!(
                            "Rotated scoped Hermes Agent token for {}; {count} previous tokens were revoked",
                            node.name
                        ),
                        (count, left) => format!(
                            "Rotated scoped Hermes Agent token for {}; {count} revoked, but {left} token(s) that also carry other grants still hold this instance's agent permission. Review them under API tokens.",
                            node.name
                        ),
                    },
                })
                .err()
                .map(|error| {
                    log::warn!("Hermes Agent token provision was not journalled: {error}");
                    format!(
                        "Hermes Agent token provisioned, but the journal entry could not be recorded: {error}"
                    )
                });
            // Answer this POST with the page itself. The alternative — redirect
            // and carry the secret in the query string — writes the credential
            // into browser history, `Referer` headers and proxy logs, and this
            // is the only moment it exists in plaintext.
            let origin = request_origin(&headers);
            crate::web::control::blocking(move || {
                let density = resolve_density(&state);
                match render_detail(
                    &state,
                    &id,
                    Some(&secret),
                    origin.as_deref(),
                    None,
                    None,
                    "tab-security",
                ) {
                    Ok(body) => {
                        let body = match journal_warning {
                            Some(warning) => {
                                format!("{}\n{body}", html::notice("warn", &warning))
                            }
                            None => body,
                        };
                        Html(html::layout_with_density(
                            "Node",
                            "nodes",
                            html::flash(Some(match (revoked, retained) {
                                (0, 0) => {
                                    "flash=Hermes%20Agent%20scoped%20token%20provisioned"
                                }
                                (_, 0) => {
                                    "flash=Hermes%20Agent%20token%20rotated%3B%20the%20credentials%20it%20replaced%20were%20revoked"
                                }
                                _ => {
                                    "flash=Hermes%20Agent%20token%20rotated%3B%20tokens%20that%20also%20carry%20other%20grants%20still%20hold%20this%20agent%20permission"
                                }
                            })),
                            &body,
                            density,
                        ))
                        .into_response()
                    }
                    // The credential exists and cannot be shown again, so send the
                    // operator somewhere that says so rather than a blank failure.
                    Err(error) => Redirect::to(
                        &html::Flash::danger(format!(
                            "Token provisioned, but the page could not be rendered to show it ({error}). Revoke it under API tokens and provision again."
                        ))
                        .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
                    )
                    .into_response(),
                }
            })
            .await
        }
        Err(e) => Redirect::to(
            &html::Flash::danger(format!(
                "Failed to provision token: {e}. The guest agent is enabled, so any credential it already holds still works."
            ))
            .redirect(&format!("/nodes/{}", html::urlencoding_lite(&id))),
        )
        .into_response(),
    }
}

fn request_origin(headers: &HeaderMap) -> Option<String> {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| matches!(*value, "http" | "https"))
        .unwrap_or("http");
    Some(format!("{scheme}://{host}"))
}

#[derive(Default, serde::Deserialize)]
pub struct NodeRpcForm {
    #[serde(default)]
    pub method: String,
    #[serde(default)]
    pub params_json: String,
}

pub async fn execute_node_rpc(
    State(state): State<WebState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Form(input): Form<NodeRpcForm>,
) -> Response {
    use crate::core::node_chain::{console_audit, ConsoleParams, ConsoleReply, TelemetryProbe};

    let session = crate::web::router::session_from_cookie(headers.get(axum::http::header::COOKIE))
        .map(str::to_owned);
    let origin = request_origin(&headers);
    let (request, _lifetime) = tokio::sync::oneshot::channel::<()>();
    tokio::task::spawn_blocking(move || {
        let active = || !request.is_closed() && state.auth.session_is_current(session.as_deref());
        if !active() {
            return Redirect::to("/login?expired=1").into_response();
        }
        let node = match state.workspace.node_by_id(&id) {
            Ok(Some(node)) => node,
            Ok(None) => {
                return Redirect::to(
                    &html::Flash::danger(format!("node {id} was not found")).redirect("/nodes"),
                )
                .into_response()
            }
            Err(_) => {
                return Redirect::to(
                    &html::Flash::danger("RPC console failed: the fleet could not be read.")
                        .redirect("/nodes"),
                )
                .into_response()
            }
        };
        let verify = state.engine_state().repository.node_verifier(&node).ok();
        let current = RouteRequest::session(&active)
            .guarding(|| verify.as_ref().context("Console source unavailable")?());
        let method = input.method.trim().to_string();
        let params_json = if input.params_json.trim().is_empty() {
            "[]".to_string()
        } else {
            input.params_json
        };
        let output = if node.rpc_port == 0 {
            Err("JSON-RPC is disabled for this node (rpc_port is 0).".to_string())
        } else if !node.status.is_running() {
            Err("Start this node before sending a read-only JSON-RPC query.".to_string())
        } else {
            match serde_json::from_str::<serde_json::Value>(&params_json) {
                Ok(params @ serde_json::Value::Array(_)) => {
                    let endpoint = crate::rpc_health::node_rpc_endpoint(&node);
                    let probe = TelemetryProbe::for_node(&endpoint, node.node_type, &current);
                    probe
                        .console(&method, params, std::time::Duration::from_secs(3))
                        .and_then(|value| ConsoleReply::render_page(&method, value))
                        .map_err(rpc_failure)
                }
                Ok(_) => Err("Params JSON must be a JSON array, e.g. [] or [0].".to_string()),
                Err(err) => Err(format!("Invalid params JSON: {err}")),
            }
        };
        let event = console_audit(
            &node,
            "the node page console",
            &method,
            ConsoleParams::Raw(&params_json),
            output
                .as_ref()
                .map(ConsoleReply::bytes)
                .map_err(String::as_str),
        );
        let console = super::detail_tabs::RpcConsoleResult {
            source: &node,
            current: &current,
            method,
            params_json,
            output: output.map(|body| body.finish("")),
        };
        // Recorded before the page renders, so the console's own history list
        // already contains the command that produced this page.
        let journal_warning = state.commands.record_event(event).err().map(|_| {
            log::warn!("The console command was not journalled.");
            "The console query ran, but its journal entry could not be recorded.".to_string()
        });
        if !active() {
            return Redirect::to("/login?expired=1").into_response();
        }
        let density = resolve_density(&state);
        match render_detail(
            &state,
            &id,
            None,
            origin.as_deref(),
            None,
            Some(&console),
            "tab-networking",
        ) {
            Ok(body) => {
                let body = match journal_warning {
                    Some(warning) => format!("{}\n{body}", html::notice("warn", &warning)),
                    None => body,
                };
                Html(html::layout_with_density(
                    "Node",
                    "nodes",
                    html::Flash::default(),
                    &body,
                    density,
                ))
                .into_response()
            }
            Err(_) => Redirect::to(
                &html::Flash::danger(
                    "Node details unavailable. Reload the node list and try again.",
                )
                .redirect("/nodes"),
            )
            .into_response(),
        }
    })
    .await
    .unwrap_or_else(|_| {
        Redirect::to(
            &html::Flash::danger("The RPC query could not finish. Try again.").redirect("/nodes"),
        )
        .into_response()
    })
}

/// The key this node signs with, read from the signer registry.
///
/// A local signer owns one configured public key and answers `key_info` only
/// through the native SignClient gRPC plugin, so its configured key is the key
/// the binding names. Every other backend that could not answer leaves the key
/// unknown, and the caller reports that instead of an absent key.
fn resolve_bound_public_key(
    registry: &crate::signing::SignerRegistry,
    key_ref: &crate::signing::SignerKeyRef,
) -> Result<String, String> {
    if let Ok(crate::signer_client::Outcome::Allowed(info)) = registry.key_info(key_ref) {
        return Ok(info.public_key);
    }
    let backend = registry
        .backend(&key_ref.backend_id)
        .map_err(|_| "The signing backend is not configured.".to_string())?;
    backend
        .local_signer_config()
        .map(|config| config.public_key().to_string())
        .ok_or_else(|| "The signer could not confirm the node key.".to_string())
}

/// The key the live probe compares governance standing and role designation
/// against, and why it is missing when it is.
///
/// An unreadable binding or lab profile is not a node with no key: the two
/// read results stay separate from a definite absence so the probe never
/// reports an unread key as an absent one.
fn probe_bound_key(
    registry: &crate::signing::SignerRegistry,
    signer: Result<Option<crate::signing::SignerKeyRef>, String>,
    lab_public: Result<Option<String>, String>,
) -> (Option<String>, Option<String>) {
    let mut reasons = Vec::new();
    match signer {
        Ok(Some(key_ref)) => match resolve_bound_public_key(registry, &key_ref) {
            Ok(key) => return (Some(key), None),
            Err(error) => reasons.push(error),
        },
        Ok(None) => {}
        Err(error) => reasons.push(error),
    }
    match lab_public {
        Ok(Some(key)) => return (Some(key), None),
        Ok(None) => {}
        Err(error) => reasons.push(error),
    }
    let reason = (!reasons.is_empty()).then(|| reasons.join("; "));
    (None, reason)
}

fn probe_live_chain<'a>(
    state: &WebState,
    node: &'a NodeConfig,
    role: Option<Option<crate::roles::NodeRole>>,
    current: &'a dyn Fn() -> bool,
    started: std::time::Instant,
) -> super::detail_tabs::LiveChainProbe<'a> {
    use crate::core::node_chain;
    use std::time::Duration;
    // Neither read may collapse into "this node has no key": the probe wires
    // the outcomes to the designation badge and governance standing, and a
    // binding that could not be read is reported as unknown.
    let signer = state
        .workspace
        .load_node_signer_key(&node.id)
        .map_err(|_| "The stored signer binding could not be read.".to_string());
    let lab_public = state
        .engine_state()
        .repository
        .lab_validator_key(&node.id)
        .map_err(|_| "The lab validator key could not be read.".to_string());
    let registry = state.custody().registry();
    let endpoint = crate::rpc_health::node_rpc_endpoint(node);
    let family = node.node_type.family();
    let (bound_public_key, bound_public_key_error) = probe_bound_key(&registry, signer, lab_public);
    // Peer and pool reads may fall back to a second call. Designation
    // also makes two calls. Governance already shares its own deadline.
    let probe = node_chain::TelemetryProbe::for_node(&endpoint, node.node_type, current);
    let budget = |calls: u32| {
        Duration::from_secs(3)
            .checked_sub(started.elapsed())
            .map(|left| left / calls)
            .filter(|timeout| *timeout >= Duration::from_millis(1) && !probe.http_limited())
            .ok_or_else(|| "Probe stopped. Run a new check to update this section.".to_owned())
    };
    let n3 = family == crate::types::ChainFamily::NeoN3;
    let peers = budget(if n3 { 2 } else { 1 })
        .and_then(|timeout| probe.peers(timeout).map_err(rpc_failure));
    let mempool = budget(2).and_then(|timeout| probe.mempool(timeout).map_err(rpc_failure));
    let governance =
        n3.then(|| budget(1).and_then(|timeout| probe.governance(timeout).map_err(rpc_failure)));
    let designation = if n3 {
        match role {
            None => Some(Err("the node duty could not be read".to_string())),
            Some(role) => role.and_then(|r| r.designation()).map(|chain_role| {
                budget(2).and_then(|timeout| {
                    probe
                        .designation(chain_role, bound_public_key.as_deref(), timeout)
                        .map_err(rpc_failure)
                })
            }),
        }
    } else {
        None
    };
    super::detail_tabs::LiveChainProbe {
        source: node,
        current,
        peers,
        mempool,
        governance,
        designation,
        bound_public_key,
        bound_public_key_error,
    }
}

fn resolve_active_tab(requested: &str) -> &'static str {
    match requested {
        "tab-details" => "tab-details",
        "tab-status" => "tab-status",
        "tab-monitoring" => "tab-monitoring",
        "tab-networking" => "tab-networking",
        "tab-security" => "tab-security",
        "tab-storage" => "tab-storage",
        "tab-tags" => "tab-tags",
        "tab-iac" => "tab-iac",
        _ => "tab-details",
    }
}

fn render_detail(
    state: &WebState,
    id: &str,
    new_token: Option<&str>,
    origin: Option<&str>,
    live_probe: Option<&super::detail_tabs::LiveChainProbe<'_>>,
    rpc_console: Option<&super::detail_tabs::RpcConsoleResult<'_>>,
    requested_tab: &str,
) -> anyhow::Result<String> {
    let nodes = state.workspace.list_nodes()?;
    let node = nodes
        .iter()
        .find(|node| node.id == id)
        .ok_or_else(|| anyhow::anyhow!("node {id} was not found"))?;
    let history = state.workspace.node_rpc_health_history(&node.id, 10)?;
    let now_unix = crate::web::time::now_unix();
    let chain = state
        .workspace
        .node_chain_detail(&nodes, &node.id, now_unix)?;
    let timeline = state
        .workspace
        .node_health_timeline(&node.id, crate::core::node_health::TIMELINE_LENGTH)?;
    let events = state
        .workspace
        .list_events(RuntimeEventFilter::new(None, "", 25).for_node(id));
    let last_process_change = chain.as_ref().and_then(|d| d.last_process_change);
    let signer = state.workspace.load_node_signer_key(&node.id)?;
    let encoded = html::urlencoding_lite(id);

    let header_actions = format!(
        r#"<form method="post" action="/nodes/{encoded}/smoke"><button class="btn" type="submit" title="Run bounded --version/--help probes on the installed binary; the running instance and its RPC are not tested">🩺 Binary Probe</button></form><a class="btn" href="/nodes/{encoded}/edit">Edit</a><a class="btn" href="/nodes/new?from={encoded}">Clone</a><a class="btn" href="/logs?node={encoded}">Logs</a><a class="btn" href="/plugins?node={encoded}">Plugins</a><a class="btn" href="/config?node={encoded}">Config</a><a class="btn" href="/roles?node={encoded}">Role</a><a class="btn" href="/snapshots?node={encoded}">Snapshots</a>"#
    );

    let now = i64::try_from(now_unix).unwrap_or_default();
    // Every one of these is rendered as a fact about the node — "no duty
    // assigned", "not held", "not enrolled" — so a failed read has to fail the
    // page rather than state the opposite of what is true. The signer read
    // above already does this.
    let assoc = state
        .workspace
        .load_hermes_agent(&node.id)?
        .unwrap_or_else(|| crate::agents::HermesAgentAssociation::unenrolled(&node.id));
    let role = state.workspace.load_node_role(&node.id)?;
    let plugins = state.workspace.list_plugin_states(&node.id)?;
    let rpc_plugin_enabled = (node.node_type == crate::types::NodeType::NeoCli).then(|| {
        plugins
            .iter()
            .any(|state| state.plugin_id == crate::catalog::PluginId::RpcServer && state.enabled)
    });
    let restart_hold = state.workspace.node_restart_hold(&node.id)?;
    let quarantine = state.workspace.quarantined_runtime_spec(&node.id)?;
    let restart_held = restart_hold.is_some();
    let quarantined = quarantine.is_some();

    let repo = state.engine_state().repository;
    let labs = repo.lab_groups()?;
    let lab_magic = labs.get(id).copied();
    // `None` means the stored lab profile could not be read, so the page cannot
    // say what the managed config asks this client to bind for P2P.
    let lab_profile = repo.lab_profile(id);
    let p2p_bind = lab_profile
        .as_ref()
        .ok()
        .map(|profile| crate::config::requested_p2p_bind(node, profile.as_ref()));
    // An unreadable stored lab profile is not "this member does not sign".
    // Propagating the error took the whole instance page down, and reading
    // it as false stated the opposite of what the profile might say. `None`
    // means the page could not tell, and the banner says exactly that.
    let lab_key = repo.lab_validator_key(id);
    let lab_validator = lab_key.as_ref().ok().map(Option::is_some);
    let configured_peers = nodes
        .iter()
        .filter(|n| {
            n.id != node.id
                && n.network == node.network
                && n.node_type.family() == node.node_type.family()
                && labs.get(&n.id).copied() == lab_magic
        })
        .collect::<Vec<_>>();
    let summary = super::detail_tabs::summary_banner(
        node,
        role,
        signer.as_ref(),
        lab_validator,
        restart_held,
        quarantined,
        p2p_bind,
    );
    let tab1 = super::detail_tabs::render_tab_details(state, node, role);
    let tab2 = super::detail_tabs::render_tab_health(
        state,
        node,
        &super::detail_tabs::HealthTabFacts {
            role,
            signer: signer.as_ref(),
            lab_validator,
            chain: chain.as_ref(),
            last_process_change,
            timeline: &timeline,
            assoc: &assoc,
            restart_hold: restart_hold.as_ref(),
            quarantine: quarantine.as_ref(),
            now,
        },
    );
    let tab3 = super::detail_tabs::render_tab_monitoring(
        state,
        node,
        &history,
        chain.as_ref(),
        now_unix,
        last_process_change,
    );
    let tab4 = super::detail_tabs::render_tab_networking(
        state,
        node,
        origin,
        live_probe,
        rpc_console,
        &super::detail_tabs::NetworkingFacts {
            lab_magic,
            p2p_bind,
            rpc_plugin_enabled,
        },
        &configured_peers,
    );
    let tab5 = super::detail_tabs::render_tab_security(
        state,
        node,
        super::detail_tabs::SecurityFacts {
            fleet: &nodes,
            role,
            signer: signer.as_ref(),
            lab_profile,
            lab_key,
        },
        &hermes_agent_card(state, node, &assoc, now, new_token, origin),
    );
    // The config tab renders these as the plugin state — generated config,
    // drift and the toggle panel all read them — so an empty fallback would
    // describe a node whose plugins are all off. It shares the read above.
    let tab6 = super::detail_tabs::render_tab_config(state, node, &plugins);
    let labels = state.workspace.load_node_labels(&node.id)?;
    let tab7 = super::detail_tabs::render_tab_tags(node, role, &labels);
    let tab8 = super::detail_tabs::render_tab_iac(node, role, signer.as_ref(), &assoc);
    let activity = super::activity::instance_activity_card(node, events);

    let active_tab = resolve_active_tab(requested_tab);
    let tab_notice = if !requested_tab.trim().is_empty() && requested_tab != active_tab {
        html::notice(
            "warn",
            &format!(
                "The tab '{requested_tab}' is not one this build knows (tab-details, tab-status, tab-monitoring, tab-networking, tab-security, tab-storage, tab-tags, tab-iac), so the Details tab is shown."
            ),
        )
    } else {
        String::new()
    };
    let tab_buttons = [
        ("tab-details", "Details"),
        ("tab-status", "Health"),
        ("tab-monitoring", "Monitoring"),
        ("tab-networking", "Networking"),
        ("tab-security", "Security &amp; Signer"),
        ("tab-storage", "Config file"),
        ("tab-tags", "Tags"),
        ("tab-iac", "Launch Template &amp; IaC"),
    ]
    .into_iter()
    .map(|(tid, label)| {
        let is_active = tid == active_tab;
        let cls = if is_active { "aws-tab-btn active" } else { "aws-tab-btn" };
        let aria = if is_active { "true" } else { "false" };
        format!(
            r#"<a href="/nodes/{encoded}?tab={tid}" class="{cls}" data-tab-target="{tid}" id="{tid}-button" aria-controls="{tid}" role="tab" aria-selected="{aria}">{label}</a>"#
        )
    })
    .collect::<Vec<_>>()
    .join("\n                ");
    let tab_panels = [
        ("tab-details", tab1),
        ("tab-status", tab2),
        ("tab-monitoring", tab3),
        ("tab-networking", tab4),
        ("tab-security", tab5),
        ("tab-storage", tab6),
        ("tab-tags", tab7),
        ("tab-iac", tab8),
    ]
    .into_iter()
    .map(|(tid, content)| {
        let is_active = tid == active_tab;
        let cls = if is_active {
            "aws-tab-panel active"
        } else {
            "aws-tab-panel"
        };
        format!(
            r#"<div class="{cls}" data-tab-panel="{tid}" id="{tid}" role="tabpanel" aria-labelledby="{tid}-button">{content}</div>"#
        )
    })
    .collect::<Vec<_>>()
    .join("\n            ");

    let tab_container = format!(
        r#"<div class="aws-tab-container" data-node-path="/nodes/{encoded}">
            <div class="aws-tab-bar" role="tablist" aria-label="Node information">
                {tab_buttons}
            </div>
            {tab_panels}
        </div>"#
    );

    // Open the workspace controls on Details. Deep links lead directly to
    // their panel, with controls kept in a disclosure available without JS.
    let tools_open = if active_tab == "tab-details" {
        " open"
    } else {
        ""
    };
    Ok(format!(
        r#"{breadcrumb}
{head}
<details class="node-operations"{tools_open}>
<summary>Instance details and controls</summary>
<div class="toolbar">{header_actions}</div>
{controls}
{summary}
</details>
{tab_notice}
{tab_container}
{activity}"#,
        breadcrumb = html::breadcrumb(&[("Nodes", "/nodes"), (&node.name, "")]),
        head = html::page_head(
            &node.name,
            &format!(
                "{} on {} · {}",
                node.node_type,
                node.network,
                node.status.label()
            ),
            "",
        ),
        controls = control_bar(node),
        summary = summary,
        tab_notice = tab_notice,
        tab_container = tab_container,
        activity = activity,
    ))
}

fn control_bar(node: &NodeConfig) -> String {
    let encoded = html::urlencoding_lite(&node.id);
    let start_disabled = if node.status.is_active() || node.pid.is_some() {
        " disabled"
    } else {
        ""
    };
    let stop_disabled = if node.status.is_active() || node.pid.is_some() {
        ""
    } else {
        " disabled"
    };
    let restart_disabled = if node.status.is_running() {
        ""
    } else {
        " disabled"
    };
    format!(
        r#"<div class="aws-action-bar">
            <div class="actions">
                <span class="muted">Instance state</span>
                <form method="post" action="/nodes/{encoded}/start">
                    <button type="submit" class="btn small primary"{start_disabled} title="Start virtual node instance">▶ Start</button>
                </form>
                <form method="post" action="/nodes/{encoded}/restart">
                    <button type="submit" class="btn small"{restart_disabled} title="Reboot virtual node instance">🔄 Reboot</button>
                </form>
                <form method="post" action="/nodes/{encoded}/stop">
                    <button type="submit" class="btn small danger"{stop_disabled} title="Quiesce virtual node instance process">⏹ Stop</button>
                </form>
                <span class="muted">Troubleshoot</span>
                <form method="post" action="/nodes/{encoded}/smoke">
                    <button type="submit" class="btn small" title="Run bounded --version/--help probes on the installed binary; the running instance and its RPC are not tested">🩺 Binary Probe</button>
                </form>
                <a class="btn small" href="/logs?node={encoded}" title="View live node log stream">📋 System Log</a>
            </div>
            <div class="actions">
                <a class="btn small" href="/assistant?node={encoded}">AI assistant</a>
                <a class="btn small" href="/nodes/{encoded}/edit" title="Edit instance configuration">⚙️ Edit</a>
                <a class="btn small danger" href="/nodes/{encoded}/delete" title="Terminate instance">🗑️ Terminate</a>
            </div>
        </div>"#,
        encoded = encoded,
        start_disabled = start_disabled,
        stop_disabled = stop_disabled,
        restart_disabled = restart_disabled,
    )
}

fn hermes_agent_card(
    state: &WebState,
    node: &NodeConfig,
    assoc: &crate::agents::HermesAgentAssociation,
    now: i64,
    new_token: Option<&str>,
    origin: Option<&str>,
) -> String {
    let age = assoc.heartbeat_age_seconds(now);
    let is_alive = assoc.is_alive(now);
    let status_badge = if is_alive {
        r#"<span class="badge running">🟢 Hermes Guest Agent Active</span>"#
    } else if !assoc.is_enrolled() {
        r#"<span class="badge stopped">⚪ No Guest Agent — provision a scoped token to enrol this instance</span>"#
    } else if !assoc.enabled {
        r#"<span class="badge stopped">⚪ Guest Agent Disabled</span>"#
    } else if age.is_some() {
        r#"<span class="badge stopped">🟡 Hermes Stale (Last ping at least 2m ago)</span>"#
    } else if assoc.last_heartbeat_unix.is_some() {
        r#"<span class="badge stopped">🟡 Invalid heartbeat time</span>"#
    } else {
        r#"<span class="badge stopped">⚪ Hermes Ready to Connect</span>"#
    };

    // Never green for an instance the workspace holds no grant for: the MCP
    // endpoint refuses an autonomous restart in exactly that case, and the badge
    // has to agree with it.
    let healing_badge = if assoc.autonomous_healing {
        r#"<span class="badge running">Autonomous Self-Healing: Active</span>"#
    } else {
        r#"<span class="badge stopped">Autonomous Self-Healing: Off</span>"#
    };

    // The breaker's own rule, not a second rule that happens to look like it.
    // The badge used to count two kinds over the newest fifty events while the
    // tools count four over two thousand rows, so a tripped breaker could read
    // as armed; it said "autonomous recovery permitted" beside "Autonomous
    // Self-Healing: Off", and it turned a journal that could not be read green.
    let circuit_breaker_badge = if !assoc.autonomous_healing {
        // Nothing autonomous is permitted here, so there is no breaker state to
        // report: the healing badge already says why.
        String::new()
    } else {
        match crate::web::api::hermes_tools::lifecycle_budget(state, node) {
            crate::web::api::hermes_tools::LifecycleBudget::Unknown => {
                r#"<span class="badge stopped" title="The journal could not be read, so the breaker state is unknown; the agent tools refuse to act">⚪ Breaker Unknown</span>"#.to_string()
            }
            crate::web::api::hermes_tools::LifecycleBudget::Counted { recent, limit }
                if recent >= limit =>
            {
                format!(
                    r#"<span class="badge stopped" title="Circuit breaker tripped: {recent} of {limit} lifecycle actions in the last hour">🔴 Breaker Tripped ({recent}/{limit})</span>"#
                )
            }
            crate::web::api::hermes_tools::LifecycleBudget::Counted { recent, limit } => {
                format!(
                    r#"<span class="badge running" title="Circuit breaker armed: {recent} of {limit} lifecycle actions used in the last hour">🟢 Breaker Armed ({recent}/{limit})</span>"#
                )
            }
        }
    };

    let encoded_id = html::urlencoding_lite(&node.id);
    let mcp_url = origin.map_or_else(
        || format!("/api/nodes/{encoded_id}/mcp"),
        |base| format!("{base}/api/nodes/{encoded_id}/mcp"),
    );
    let token_placeholder = new_token.unwrap_or("${NEONEXUS_AGENT_TOKEN}");
    let mut config_snippet =
        crate::agents::generate_hermes_config_snippet(&node.id, &node.name, &mcp_url);
    if let Some(secret) = new_token {
        config_snippet = config_snippet.replace("${NEONEXUS_AGENT_TOKEN}", secret);
    }

    let token_reveal = if let Some(secret) = new_token {
        format!(
            r#"<div class="notice info">
                <div class="section-head">
                    <strong>🔑 Hermes Agent Scoped Token Provisioned</strong>
                    <span class="badge running">Instance-Scoped</span>
                </div>
                <p class="muted">
                    Copy this token now. It has been pre-injected into the configuration snippet below and grants scoped MCP execution solely to <strong>{node_name}</strong>.
                </p>
                <div class="actions">
                    <input class="mono" readonly value="{secret}" id="hermes-secret-box">
                </div>
            </div>"#,
            node_name = html::escape(&node.name),
            secret = html::escape(secret),
        )
    } else {
        String::new()
    };

    let last_hb_text = match age {
        Some(seconds) if seconds < 60 => format!("{seconds}s ago"),
        Some(seconds) => format!("{}m ago", seconds / 60),
        None if assoc.last_heartbeat_unix.is_some() => {
            "Invalid heartbeat time. Check the clock.".to_owned()
        }
        None if assoc.enabled => "Never (pending connection)".to_owned(),
        None => "No heartbeat recorded".to_owned(),
    };
    // The version is whatever the agent reported and nothing else. An empty
    // one means no heartbeat has carried one — not a version this console
    // guessed for a copilot it has never heard from.
    let agent_version_text = if assoc.agent_version.is_empty() {
        "version not reported".to_string()
    } else {
        format!("v{}", assoc.agent_version)
    };
    let healing_button = if assoc.autonomous_healing {
        format!(
            r#"<form method="post" action="/nodes/{encoded_id}/agent/toggle-healing">
                <input type="hidden" name="healing" value="no">
                <button type="submit" class="btn small" title="Temporarily disable autonomous self-healing restarts">Pause Healing</button>
            </form>"#
        )
    } else {
        format!(
            r#"<form method="post" action="/nodes/{encoded_id}/agent/toggle-healing">
                <input type="hidden" name="healing" value="yes">
                <button type="submit" class="btn small primary" title="Enable autonomous recovery restarts">Enable Healing</button>
            </form>"#
        )
    };
    let curl_example = format!(
        r#"curl -s -X POST {mcp_url} \
  -H "Authorization: Bearer {}" \
  -H "Content-Type: application/json" \
  -d '{{"jsonrpc":"2.0","id":1,"method":"tools/list"}}'"#,
        token_placeholder
    );

    format!(
        r#"<div class="panel hermes-agent-card">
            <div class="role-card-top">
                <div class="actions">
                    <span>🤖</span>
                    <strong>Hermes AI Guest Agent</strong>
                </div>
                <div>{status_badge} {healing_badge} {circuit_breaker_badge}</div>
            </div>
            {token_reveal}
            <p class="muted">
                Hermes Agent operates as the guest AI copilot inside this virtual node instance, monitoring mempool health, tailing logs, and executing automated recovery restarts via scoped Model Context Protocol (MCP).
            </p>
            <div class="grid node-fields">
                <div>
                    <span class="help">Scoped Node MCP Endpoint:</span>
                    <input class="mono" readonly value="{mcp_url}">
                </div>
                <div>
                    <span class="help">Heartbeat & Telemetry:</span>
                    <input class="mono" readonly value="{last_hb_text} ({agent_version})">
                </div>
            </div>
            <div class="actions">
                <form class="actions" method="post" action="/nodes/{encoded_id}/agent/token">
                    <label class="field"><span>Expires in days</span><input type="number" name="expires_days" min="1" max="3650" placeholder="Never"></label>
                    <button type="submit" class="btn small primary" title="Mint a new instance-scoped agent credential and revoke the one it replaces">🔑 Provision or Rotate Scoped Hermes Token</button>
                </form>
                {healing_button}
            </div>
            <p class="muted">
                NeoNexus cannot test whether the agent is reachable: the agent reports to this console, not the other way round, so only a heartbeat the agent itself sends can mark it active. Run the MCP curl below from the agent host to confirm its token and endpoint. Provisioning again rotates this instance's credential: every token that speaks only for this instance is revoked in the same step, so a leaked secret stops working as soon as the new one is issued. A token that also carries other grants is left alone and reported, because it was issued for something broader.
            </p>
            <details class="panel">
                <summary>📋 View Hermes profile config.yaml setup snippet</summary>
                <pre><code>{config_snippet}</code></pre>
            </details>
            <details class="panel">
                <summary>🧪 View MCP test curl command</summary>
                <pre><code>{curl_example}</code></pre>
            </details>
            {skills}
        </div>"#,
        status_badge = status_badge,
        healing_badge = healing_badge,
        token_reveal = token_reveal,
        mcp_url = html::escape(&mcp_url),
        last_hb_text = html::escape(&last_hb_text),
        agent_version = html::escape(&agent_version_text),
        healing_button = healing_button,
        encoded_id = encoded_id,
        config_snippet = html::escape(&config_snippet),
        curl_example = html::escape(&curl_example),
        skills = crate::web::pages::nodes::hermes_skills::hermes_skills_card(state, node),
    )
}

pub(crate) fn endpoints_card(
    node: &NodeConfig,
    origin: Option<&str>,
    configured_peers: &[&NodeConfig],
    rpc_requested: bool,
    ws_requested: bool,
    p2p_bind: Option<crate::config::P2pBind>,
) -> String {
    let rpc_text = if node.rpc_port == 0 {
        "Disabled (no managed RPC listener)".to_string()
    } else if rpc_requested {
        format!("http://127.0.0.1:{}", node.rpc_port)
    } else {
        format!(
            "Port {} reserved only (RpcServer plugin disabled)",
            node.rpc_port
        )
    };
    let ws_text = node.ws_port.map_or_else(
        || "Not configured".to_string(),
        |p| {
            if ws_requested {
                format!("ws://127.0.0.1:{}", p)
            } else {
                format!("Port {p} reserved only")
            }
        },
    );
    // The bind comes from the generator's own rule. Claiming loopback for a
    // node the managed config binds to every interface told an operator the
    // port was unreachable from outside the host when it is the opposite.
    let p2p_text = match p2p_bind {
        Some(crate::config::P2pBind::Loopback) => format!("127.0.0.1:{}", node.p2p_port),
        Some(crate::config::P2pBind::AllInterfaces) => {
            format!("port {} on every interface", node.p2p_port)
        }
        Some(crate::config::P2pBind::ClientDefault) => {
            format!("port {}; this client's own default bind", node.p2p_port)
        }
        None => format!("port {}; the bind could not be determined", node.p2p_port),
    };
    let encoded_id = html::urlencoding_lite(&node.id);
    let metrics_text = origin.map_or_else(
        || format!("/api/nodes/{encoded_id}/metrics"),
        |base| format!("{base}/api/nodes/{encoded_id}/metrics"),
    );
    // A loopback multiaddress is dialable only from this host, so it is
    // offered only when the managed config actually binds loopback.
    let p2p_multiaddr = match p2p_bind {
        Some(crate::config::P2pBind::Loopback) => {
            format!("/ip4/127.0.0.1/tcp/{}", node.p2p_port)
        }
        Some(crate::config::P2pBind::AllInterfaces) => {
            format!("/ip4/<this host's address>/tcp/{}", node.p2p_port)
        }
        Some(crate::config::P2pBind::ClientDefault) => {
            format!("/ip4/<the address this client binds>/tcp/{}", node.p2p_port)
        }
        None => format!("/ip4/<unknown address>/tcp/{}", node.p2p_port),
    };

    let peers_on_net = configured_peers
        .iter()
        .map(|n| {
            format!(
                r#"<span class="badge" title="P2P port {port}">📡 {name} (:{port})</span>"#,
                name = html::escape(&n.name),
                port = n.p2p_port
            )
        })
        .collect::<Vec<_>>();

    let peer_section = if peers_on_net.is_empty() {
        String::new()
    } else {
        format!(
            r#"<div>
                <span class="help">Other configured nodes on {network}</span>
                <div class="actions">
                    {peers}
                </div>
            </div>"#,
            network = node.network,
            peers = peers_on_net.join(" ")
        )
    };

    format!(
        r#"<div class="panel endpoints-card">
            <div class="actions">
                <span>🌐</span>
                <strong>Networking & Instance Endpoints</strong>
            </div>
            <div class="grid node-fields">
                <div>
                    <span class="help">P2P Mesh Peering:</span>
                    <input class="mono" readonly value="{p2p_text}">
                </div>
                <div>
                    <span class="help">JSON-RPC 2.0 API:</span>
                    <input class="mono" readonly value="{rpc_text}">
                </div>
                <div>
                    <span class="help">WebSocket Subscriptions:</span>
                    <input class="mono" readonly value="{ws_text}">
                </div>
                <div>
                    <span class="help">Prometheus Scrape:</span>
                    <input class="mono" readonly value="{metrics_text}">
                </div>
                <div class="span-all">
                    <span class="help">P2P Node Multiaddress (Fleet Interconnect):</span>
                    <input class="mono" readonly value="{p2p_multiaddr}">
                </div>
            </div>
            {peer_section}
        </div>"#,
        p2p_text = html::escape(&p2p_text),
        rpc_text = html::escape(&rpc_text),
        ws_text = html::escape(&ws_text),
        metrics_text = html::escape(&metrics_text),
        p2p_multiaddr = html::escape(&p2p_multiaddr),
        peer_section = peer_section,
    )
}
