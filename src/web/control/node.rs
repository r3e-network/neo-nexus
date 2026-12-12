//! Node lifecycle control operations: start, stop, restart, and smoke test.

use std::time::Duration;

use axum::{
    extract::{Path, RawForm, State},
    response::{IntoResponse, Redirect, Response},
};

use crate::{
    core::{
        lifecycle::LaunchAction,
        operations::{EventKind, EventSeverity, NewRuntimeEvent},
    },
    runtime_smoke, supervision,
    types::NodeConfig,
};

use super::super::{html, WebState};

pub async fn node_start(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    blocking(move || control_redirect(&state, &id, LaunchAction::Start)).await
}

pub async fn node_restart(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    blocking(move || control_redirect(&state, &id, LaunchAction::Restart)).await
}

pub async fn node_stop(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    blocking(move || {
        let outcome = load_node(&state.workspace, &id)
            .and_then(|node| supervision::stop_node(&state.engine_state(), &node));
        match outcome {
            Ok(message) => back_to_node(&id, &html::Flash::ok(message)),
            Err(error) => back_to_node(&id, &html::Flash::danger(format!("stop failed: {error}"))),
        }
    })
    .await
}

/// Run a lifecycle operation off the async executor.
///
/// Starting, restarting and stopping a node all block: they render config to
/// disk, spawn or signal a process, and wait out the launch settle window or
/// the termination grace period. Holding a Tokio worker thread for that stalls
/// every other request the server is serving, so the work moves to the blocking
/// pool and only the response comes back here.
async fn blocking<F>(work: F) -> Response
where
    F: FnOnce() -> Response + Send + 'static,
{
    super::blocking(work).await
}

pub async fn smoke_test_node(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    // First load the node synchronously
    let node = match load_node(&state.workspace, &id) {
        Ok(n) => n,
        Err(error) => {
            return back_to_node(
                &id,
                &html::Flash::danger(format!("node not found: {error}")),
            );
        }
    };

    // Run smoke test in a blocking thread since it spawns processes
    let report = match tokio::task::spawn_blocking({
        let node_config = node.clone();
        move || runtime_smoke::smoke_node_binary(&node_config, Duration::from_secs(3))
    })
    .await
    .map_err(|e| anyhow::anyhow!("smoke test task failed: {e}"))
    {
        Ok(r) => r,
        Err(e) => {
            return back_to_node(&id, &html::Flash::danger(format!("smoke test failed: {e}")));
        }
    };

    let message = format!(
        "runtime smoke test {} — {}",
        if report.status.is_success() {
            "passed"
        } else {
            "failed"
        },
        report.message
    );

    // Record event with severity matching status
    let _ = state.commands.record_event(NewRuntimeEvent {
        node_id: Some(id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::RuntimeSmokeTested,
        severity: if report.status.is_success() {
            EventSeverity::Info
        } else {
            EventSeverity::Critical // ⚠️ Failed smoke tests indicate potential binary corruption
        },
        message: message.clone(),
    });

    // A failed smoke test is a failure of the runtime, not a neutral outcome.
    let flash = if report.status.is_success() {
        html::Flash::ok(message)
    } else {
        html::Flash::danger(message)
    };
    back_to_node(&id, &flash)
}

pub(crate) fn control_redirect(state: &WebState, id: &str, action: LaunchAction) -> Response {
    let node = match load_node(&state.workspace, id) {
        Ok(node) => node,
        Err(error) => {
            return back_to_node(id, &html::Flash::danger(format!("failed: {error}")));
        }
    };
    match supervision::operator_launch(&state.engine_state(), &node, action) {
        Ok(message) => back_to_node(id, &html::Flash::ok(message)),
        Err(error) => {
            let message = format!("failed: {error}");
            back_to_node(id, &html::Flash::danger(message))
        }
    }
}

pub(crate) fn back_to_node(id: &str, flash: &html::Flash) -> Response {
    Redirect::to(&flash.redirect(&format!("/nodes/{}", html::urlencoding_lite(id)))).into_response()
}

pub(crate) fn load_node(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
    id: &str,
) -> anyhow::Result<NodeConfig> {
    workspace
        .list_nodes()?
        .into_iter()
        .find(|node| node.id == id)
        .ok_or_else(|| anyhow::anyhow!("node {id} was not found"))
}

pub async fn batch_node_action(State(state): State<WebState>, RawForm(body): RawForm) -> Response {
    let mut action_slug = String::new();
    let mut node_ids = Vec::new();
    for (name, value) in url::form_urlencoded::parse(&body) {
        if name == "action" {
            action_slug = value.trim().to_ascii_lowercase();
        } else if name == "node_ids" {
            for part in value.split(',') {
                let trimmed = part.trim();
                if !trimmed.is_empty() && !node_ids.iter().any(|id| id == trimmed) {
                    node_ids.push(trimmed.to_string());
                }
            }
        }
    }
    if node_ids.is_empty() {
        return Redirect::to(
            &html::Flash::danger("No instances were selected for the batch action.")
                .redirect("/nodes"),
        )
        .into_response();
    }
    if !matches!(action_slug.as_str(), "start" | "restart" | "stop" | "smoke") {
        return Redirect::to(
            &html::Flash::danger(format!("Unknown batch action '{action_slug}'."))
                .redirect("/nodes"),
        )
        .into_response();
    }
    let nodes_by_id: std::collections::HashMap<String, NodeConfig> =
        match state.workspace.list_nodes() {
            Ok(nodes) => nodes.into_iter().map(|n| (n.id.clone(), n)).collect(),
            Err(error) => {
                return Redirect::to(
                    &html::Flash::danger(format!("Failed to load instances: {error}"))
                        .redirect("/nodes"),
                )
                .into_response();
            }
        };
    let mut successes = 0;
    let mut failures = 0;
    for id in &node_ids {
        let node = match nodes_by_id.get(id).cloned() {
            Some(node) => node,
            None => {
                failures += 1;
                log::warn!("Batch action {action_slug} failed for {id}: node {id} was not found");
                continue;
            }
        };
        let outcome = match action_slug.as_str() {
            "start" | "restart" | "stop" => {
                // Same reason as the single-node controls: each of these blocks
                // on process work, and a batch multiplies it by the selection.
                let state = state.clone();
                let slug = action_slug.clone();
                tokio::task::spawn_blocking(move || {
                    let engine = state.engine_state();
                    match slug.as_str() {
                        "start" => {
                            supervision::operator_launch(&engine, &node, LaunchAction::Start)
                        }
                        "restart" => {
                            supervision::operator_launch(&engine, &node, LaunchAction::Restart)
                        }
                        _ => supervision::stop_node(&engine, &node),
                    }
                })
                .await
                .map_err(|error| anyhow::anyhow!("{action_slug} did not complete: {error}"))
                .and_then(|outcome| outcome)
            }
            "smoke" => {
                let node_name = node.name.clone();
                let report_res = tokio::task::spawn_blocking(move || {
                    runtime_smoke::smoke_node_binary(&node, Duration::from_secs(3))
                })
                .await
                .map_err(|e| anyhow::anyhow!("smoke test task failed: {e}"));
                match report_res {
                    Ok(report) => {
                        let _ = state.commands.record_event(NewRuntimeEvent {
                            node_id: Some(id.clone()),
                            node_name: Some(node_name),
                            kind: EventKind::RuntimeSmokeTested,
                            severity: if report.status.is_success() {
                                EventSeverity::Info
                            } else {
                                EventSeverity::Critical
                            },
                            message: format!("Batch smoke test: {}", report.message),
                        });
                        if report.status.is_success() {
                            Ok(report.message)
                        } else {
                            Err(anyhow::anyhow!("{}", report.message))
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            _ => unreachable!(),
        };
        match outcome {
            Ok(_) => successes += 1,
            Err(e) => {
                failures += 1;
                log::warn!("Batch action {action_slug} failed for {id}: {e}");
            }
        }
    }
    let msg = format!(
        "Batch action '{action_slug}' executed on {} instances: {successes} succeeded, {failures} failed",
        node_ids.len()
    );
    // A batch that failed on any instance is a batch that partly failed, and
    // that has to read differently from one that worked.
    let flash = if failures == 0 {
        html::Flash::ok(msg)
    } else {
        html::Flash::danger(msg)
    };
    Redirect::to(&flash.redirect("/nodes")).into_response()
}

/// Stop — or resume — automatic restart for one node.
///
/// There is one workspace watchdog policy, read for every node, so the only way
/// to stop the watchdog relaunching the node an operator was editing was to
/// disable automatic restart for the whole fleet. That leaves every other node
/// unsupervised, and it has to be remembered and undone on a page the node does
/// not link to.
pub async fn toggle_restart_hold(
    State(state): State<WebState>,
    Path(node_id): Path<String>,
) -> Response {
    let outcome = (|| -> anyhow::Result<String> {
        let node = load_node(&state.workspace, &node_id)?;
        let held = state.workspace.node_restart_hold(&node.id)?.is_some();
        if held {
            state.commands.release_node_restarts(&node.id)?;
            journal_hold(
                &state,
                &node,
                format!("automatic restart resumed for {}", node.name),
            );
            Ok(format!(
                "{} follows the workspace restart policy again",
                node.name
            ))
        } else {
            state.commands.hold_node_restarts(
                &node.id,
                "held from the node page",
                crate::web::time::now_unix(),
            )?;
            journal_hold(
                &state,
                &node,
                format!(
                    "automatic restart held for {}; the rest of the fleet is unaffected",
                    node.name
                ),
            );
            Ok(format!("{} will not be restarted automatically", node.name))
        }
    })();
    let flash = match outcome {
        Ok(message) => html::Flash::ok(message),
        Err(error) => html::Flash::danger(format!("restart hold not changed: {error:#}")),
    };
    back_to_node(&node_id, &flash)
}

fn journal_hold(state: &WebState, node: &crate::types::NodeConfig, message: String) {
    let _ = state.commands.record_event(crate::events::NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: crate::events::EventKind::WatchdogPolicyUpdated,
        severity: crate::events::EventSeverity::Info,
        message,
    });
}

#[derive(Default, serde::Deserialize)]
pub struct RebindRuntimeForm {
    #[serde(default)]
    pub installation_id: String,
}

/// Bind a stopped node to one of the workspace's installed runtimes.
pub async fn rebind_node_runtime(
    State(state): State<WebState>,
    Path(node_id): Path<String>,
    axum::extract::Form(input): axum::extract::Form<RebindRuntimeForm>,
) -> Response {
    blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let node = load_node(&state.workspace, &node_id)?;
            if node.status.is_active() || node.pid.is_some() {
                anyhow::bail!("stop {} before switching its runtime binary", node.name);
            }
            let installation_id = input.installation_id.trim();
            anyhow::ensure!(
                !installation_id.is_empty(),
                "choose an installed runtime before applying"
            );
            let inst = state
                .workspace
                .list_runtime_installations()?
                .into_iter()
                .find(|inst| inst.package_id == installation_id)
                .ok_or_else(|| {
                    anyhow::anyhow!("runtime installation {installation_id} was not found")
                })?;
            anyhow::ensure!(
                inst.node_type == node.node_type,
                "runtime {} is for {}, not {}",
                inst.version,
                inst.node_type,
                node.node_type
            );
            state
                .engine_state()
                .repository
                .bind_installation(&node, &inst)?;
            let message = format!(
                "{} rebound to {} ({})",
                node.name,
                inst.version,
                inst.binary_path.display()
            );
            let _ = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::NodeUpdated,
                severity: EventSeverity::Info,
                message: message.clone(),
            });
            Ok(message)
        })();
        let flash = match outcome {
            Ok(message) => html::Flash::ok(message),
            Err(error) => html::Flash::danger(format!("runtime not rebound: {error:#}")),
        };
        back_to_node(&node_id, &flash)
    })
    .await
}

#[derive(Default, serde::Deserialize)]
pub struct NodeNetworkForm {
    #[serde(default)]
    pub network: String,
    #[serde(default)]
    pub p2p_port: String,
    #[serde(default)]
    pub rpc_configured: String,
    #[serde(default)]
    pub enable_rpc: String,
    #[serde(default)]
    pub rpc_port: String,
    #[serde(default)]
    pub ws_port: String,
}

/// Update network topology and ports for a stopped node from Tab 4 (Networking).
pub async fn update_node_network(
    State(state): State<WebState>,
    Path(node_id): Path<String>,
    axum::extract::Form(input): axum::extract::Form<NodeNetworkForm>,
) -> Response {
    blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let fleet = state.workspace.list_nodes()?;
            let node = fleet
                .iter()
                .find(|n| n.id == node_id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("node {node_id} was not found"))?;
            if node.status.is_active() || node.pid.is_some() {
                anyhow::bail!("stop {} before changing its network or ports", node.name);
            }
            let mut draft = crate::web::node_form::NodeDraft::from_node(&node);
            if !input.network.trim().is_empty() {
                draft.network = input.network.trim().to_string();
            }
            draft.p2p_port = input.p2p_port.trim().to_string();
            draft.rpc_configured = if input.rpc_configured.trim().is_empty() {
                "1".to_string()
            } else {
                input.rpc_configured.trim().to_string()
            };
            draft.enable_rpc = input.enable_rpc.trim().to_string();
            draft.rpc_port = input.rpc_port.trim().to_string();
            draft.ws_port = input.ws_port.trim().to_string();

            let validated = match draft.validate(&fleet, Some(&node.id)) {
                crate::web::node_form::DraftOutcome::Valid(new_node) => new_node,
                crate::web::node_form::DraftOutcome::Invalid(errors) => {
                    let details = errors
                        .values()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join("; ");
                    anyhow::bail!("{details}");
                }
            };
            state.commands.update_node_network(&node, &validated)?;
            let rpc_desc = if validated.rpc_port == 0 {
                "RPC off".to_string()
            } else {
                format!("RPC :{}", validated.rpc_port)
            };
            let message = format!(
                "{} network updated — {}, P2P :{}, {}",
                node.name, validated.network, validated.p2p_port, rpc_desc
            );
            let _ = state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::NodeUpdated,
                severity: EventSeverity::Info,
                message: message.clone(),
            });
            Ok(message)
        })();
        let flash = match outcome {
            Ok(message) => html::Flash::ok(message),
            Err(error) => html::Flash::danger(format!("network not updated: {error:#}")),
        };
        let target = format!(
            "/nodes/{}?tab=tab-networking&{}",
            html::urlencoding_lite(&node_id),
            flash.query()
        );
        Redirect::to(&target).into_response()
    })
    .await
}
