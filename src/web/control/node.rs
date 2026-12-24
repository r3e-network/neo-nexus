//! Node lifecycle control operations: start, stop, restart, and smoke test.

use std::time::Duration;

use axum::{
    extract::{Path, RawForm, State},
    response::{IntoResponse, Redirect, Response},
};

use crate::{
    core::{
        lifecycle::LaunchAction,
        node_signer::{check_neo_cli_signing_runtime_root, NeoCliRuntimeRootPlan},
        operations::{EventKind, EventSeverity, NewRuntimeEvent},
    },
    runtime_smoke::{self, RuntimeSmokeStatus},
    supervision,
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

/// Record an audit entry for a node control action, answering the note to
/// append to its answer when it could not be written. The action itself has
/// already happened; the answer names the missing entry instead of dropping it.
fn journal_note(state: &WebState, event: NewRuntimeEvent) -> Option<String> {
    match state.commands.record_event(event) {
        Ok(_) => None,
        Err(error) => {
            log::warn!("node control action was not journalled: {error}");
            Some(format!(
                " — the journal entry could not be recorded: {error}"
            ))
        }
    }
}

pub async fn smoke_test_node(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    // First load the node synchronously
    let node = match load_node(&state.workspace, &id) {
        Ok(n) => n,
        Err(error) => {
            // `load_node` fails both for a missing node and for a fleet that
            // could not be read; calling every failure "not found" told the
            // operator the node was gone when the workspace did not answer.
            return back_to_node(
                &id,
                &html::Flash::danger(format!("smoke test failed: {error}")),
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

    let mut message = format!(
        "runtime smoke test {} — {}",
        report.status.label(),
        report.message
    );

    if let Some(note) = journal_note(
        &state,
        NewRuntimeEvent {
            node_id: Some(id.clone()),
            node_name: Some(node.name.clone()),
            kind: EventKind::RuntimeSmokeTested,
            severity: report.status.journal_severity(),
            message: message.clone(),
        },
    ) {
        message.push_str(&note);
    }

    let flash = match report.status {
        RuntimeSmokeStatus::Passed => html::Flash::ok(message),
        RuntimeSmokeStatus::Review => html::Flash::warning(message),
        _ => html::Flash::danger(message),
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
    let mut confirmed = false;
    for (name, value) in url::form_urlencoded::parse(&body) {
        if name == "action" {
            action_slug = value.trim().to_ascii_lowercase();
        } else if name == "confirm" {
            confirmed = value.trim() == "yes";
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
    // Stopping and restarting take instances out of service, and the batch bar
    // applies the selection in one click. The first POST therefore answers with
    // a review page and changes nothing; only the second carries `confirm`.
    // Start and the diagnostics sweep are not held up: one adds a process the
    // operator asked for, the other only reads.
    if matches!(action_slug.as_str(), "stop" | "restart") && !confirmed {
        return batch_review(&action_slug, &node_ids, &nodes_by_id).into_response();
    }

    let mut successes = 0;
    let mut reviews = 0;
    let mut failures = 0;
    let mut journal_suffix = String::new();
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
                        if let Some(note) = journal_note(
                            &state,
                            NewRuntimeEvent {
                                node_id: Some(id.clone()),
                                node_name: Some(node_name),
                                kind: EventKind::RuntimeSmokeTested,
                                severity: report.status.journal_severity(),
                                message: format!(
                                    "Batch smoke test: {} — {}",
                                    report.status.label(),
                                    report.message
                                ),
                            },
                        ) {
                            if journal_suffix.is_empty() {
                                journal_suffix = note;
                            }
                        }
                        // A sweep that answered without identifying the
                        // runtime is neither a success nor a failure, and
                        // counting it as either hides it in the tally.
                        match report.status {
                            RuntimeSmokeStatus::Passed => successes += 1,
                            RuntimeSmokeStatus::Review => {
                                reviews += 1;
                                log::warn!(
                                    "Batch smoke test for {id} needs review: {}",
                                    report.message
                                );
                            }
                            _ => {
                                failures += 1;
                                log::warn!(
                                    "Batch action {action_slug} failed for {id}: {}",
                                    report.message
                                );
                            }
                        }
                    }
                    Err(error) => {
                        failures += 1;
                        log::warn!("Batch action {action_slug} failed for {id}: {error}");
                    }
                }
                continue;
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
    // Only a smoke sweep can produce a review, so the clause stays out of the
    // line for every other action.
    let review_clause = if reviews > 0 {
        format!(", {reviews} need review")
    } else {
        String::new()
    };
    let msg = format!(
        "Batch action '{action_slug}' executed on {} instances: {successes} succeeded{review_clause}, {failures} failed{journal_suffix}",
        node_ids.len()
    );
    // A batch that failed on any instance is a batch that partly failed, and
    // that has to read differently from one that worked. A batch that only
    // needs review reads differently from both.
    let flash = if failures > 0 {
        html::Flash::danger(msg)
    } else if reviews > 0 {
        html::Flash::warning(msg)
    } else {
        html::Flash::ok(msg)
    };
    Redirect::to(&flash.redirect("/nodes")).into_response()
}

/// The review step for a batch stop or restart: what is about to happen, to
/// which instances, and the only button that does it.
///
/// This is a page rather than a script prompt for the reason the log-clear
/// confirmation is one: the content security policy pins `script-src` to a
/// hash of the bundled script with no `'unsafe-inline'`, so a prompt drawn by
/// a handler would simply not appear, and a fleet control that takes every
/// selected validator out of service must not depend on scripting at all.
fn batch_review(
    action: &str,
    node_ids: &[String],
    nodes_by_id: &std::collections::HashMap<String, NodeConfig>,
) -> axum::response::Html<String> {
    let known = node_ids
        .iter()
        .filter_map(|id| nodes_by_id.get(id))
        .collect::<Vec<_>>();
    let missing = node_ids.len() - known.len();
    let (title, consequence, button) = match action {
        "stop" => (
            "Stop the selected instances?",
            "Each process is signalled and given its termination grace period. An instance that is signing stops producing blocks until it is started again, and anything reading it over RPC loses its connection.",
            "Stop these instances",
        ),
        _ => (
            "Restart the selected instances?",
            "Each running process is stopped and started again. An instance that is signing misses the blocks produced while it is down, and the restart can be refused by readiness checks.",
            "Restart these instances",
        ),
    };
    let rows = known
        .iter()
        .map(|node| {
            html::row(&[
                html::cell(&node.name),
                html::cell(&node.node_type.to_string()),
                html::cell(&node.network.to_string()),
                html::cell(node.status.label()),
                html::cell(if node.pid.is_some() {
                    "running"
                } else {
                    "no process"
                }),
            ])
        })
        .collect::<Vec<_>>();
    let carried = node_ids
        .iter()
        .map(|id| {
            format!(
                r#"<input type="hidden" name="node_ids" value="{}">"#,
                html::escape(id)
            )
        })
        .collect::<String>();
    let missing_note = if missing == 0 {
        String::new()
    } else {
        html::notice(
            "warn",
            &format!(
                "{missing} of the selected identifiers are no longer registered and will be counted as failures."
            ),
        )
    };
    let body = format!(
        r#"{breadcrumb}
{head}
{consequence}
{missing_note}
{table}
<form method="post" action="/nodes/batch-action">
<input type="hidden" name="action" value="{action}">
<input type="hidden" name="confirm" value="yes">
{carried}
<div class="form-actions">
<button class="danger" type="submit">{button}</button>
<a class="btn" href="/nodes">Cancel</a>
{pending}
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[("Nodes", "/nodes"), (title, "")]),
        head = html::page_head(title, "Nothing has been changed yet.", ""),
        consequence = html::notice("danger", consequence),
        missing_note = missing_note,
        table = html::table(
            &["Instance", "Client", "Network", "State", "Process"],
            &rows,
        ),
        action = html::escape(action),
        carried = carried,
        button = html::escape(button),
        pending = html::pending_marker("Working…"),
    );
    axum::response::Html(html::layout("Nodes", "nodes", "", &body))
}

/// What the restart-hold button on the node page posts.
#[derive(Default, serde::Deserialize)]
pub struct RestartHoldForm {
    /// What the button asked for: `yes` holds the watchdog off this node,
    /// `no` lets it manage the node again.
    #[serde(default)]
    pub hold: String,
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
    axum::extract::Form(input): axum::extract::Form<RestartHoldForm>,
) -> Response {
    let requested = input.hold;
    let outcome = (|| -> anyhow::Result<String> {
        let node = load_node(&state.workspace, &node_id)?;
        let held = state.workspace.node_restart_hold(&node.id)?.is_some();
        // A control that carries no intent can only flip whatever state the
        // server happens to be in, so a double click or a stale tab undoes the
        // change it was meant to make — under a success banner. The page states
        // what the button does; this refuses anything that does not.
        let wanted = match requested.trim().to_ascii_lowercase().as_str() {
            "yes" | "1" | "true" | "on" => true,
            "no" | "0" | "false" | "off" => false,
            _ => anyhow::bail!(
                "This control was submitted without saying what it should do. Use the button on the node page."
            ),
        };
        if wanted == held {
            return Ok(if wanted {
                format!("{} already has automatic restart held", node.name)
            } else {
                format!("{} already follows the workspace restart policy", node.name)
            });
        }
        if wanted {
            state.commands.hold_node_restarts(
                &node.id,
                "held from the node page",
                crate::web::time::now_unix(),
            )?;
            let note = journal_hold(
                &state,
                &node,
                format!(
                    "automatic restart held for {}; the rest of the fleet is unaffected",
                    node.name
                ),
            );
            Ok(format!(
                "{} will not be restarted automatically{}",
                node.name,
                note.unwrap_or_default()
            ))
        } else {
            state.commands.release_node_restarts(&node.id)?;
            let note = journal_hold(
                &state,
                &node,
                format!("automatic restart resumed for {}", node.name),
            );
            Ok(format!(
                "{} follows the workspace restart policy again{}",
                node.name,
                note.unwrap_or_default()
            ))
        }
    })();
    let flash = match outcome {
        Ok(message) => html::Flash::ok(message),
        Err(error) => html::Flash::danger(format!("restart hold not changed: {error:#}")),
    };
    back_to_node(&node_id, &flash)
}

fn journal_hold(
    state: &WebState,
    node: &crate::types::NodeConfig,
    message: String,
) -> Option<String> {
    journal_note(
        state,
        crate::events::NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind: crate::events::EventKind::WatchdogPolicyUpdated,
            severity: crate::events::EventSeverity::Info,
            message,
        },
    )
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
            let mut message = format!(
                "{} rebound to {} ({})",
                node.name,
                inst.version,
                inst.binary_path.display()
            );
            if let Some(note) = journal_note(
                &state,
                NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: EventKind::NodeUpdated,
                    severity: EventSeverity::Info,
                    message: message.clone(),
                },
            ) {
                message.push_str(&note);
            }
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

/// Copy the neo-cli runtime tree beside a signing node's current binary into
/// the node's own working directory, then point the node at that copy.
pub async fn prepare_node_runtime_root(
    State(state): State<WebState>,
    Path(node_id): Path<String>,
) -> Response {
    blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let node = load_node(&state.workspace, &node_id)?;
            if node.status.is_active() || node.pid.is_some() {
                anyhow::bail!("stop {} before preparing its per-node runtime", node.name);
            }
            let role = state.workspace.load_node_role(&node.id)?;
            let repository = state.engine_state().repository;
            let managed_history = repository.runtime_changes(&node.id)?;
            anyhow::ensure!(
                !managed_history.first().is_some_and(|entry| entry.current),
                "{} has a managed runtime change on record; its binary is checked against the registered package at launch, so a per-node copy would make the next start fail",
                node.name
            );
            let working_dir = crate::types::node_workspace_path(
                state.workspace_child_dir("nodes"),
                &node.id,
            )?;
            let plan = NeoCliRuntimeRootPlan::inspect(&node, role, &working_dir)?;
            let receipt = plan.apply()?;
            let updated = match repository.rebind_node_runtime(
                &node.id,
                receipt.target_binary.clone(),
                node.args.clone(),
            ) {
                Ok(updated) => updated,
                Err(error) => {
                    receipt.rollback();
                    return Err(error.context("the prepared runtime copy was removed"));
                }
            };
            if let Some(problem) =
                check_neo_cli_signing_runtime_root(&updated, role, &working_dir)
            {
                let restored = repository.rebind_node_runtime(
                    &node.id,
                    node.binary_path.clone(),
                    node.args.clone(),
                );
                receipt.rollback();
                if let Err(error) = restored {
                    anyhow::bail!(
                        "the per-node runtime did not clear the readiness check ({problem}), and the node binary path could not be restored: {error}"
                    );
                }
                anyhow::bail!(
                    "the per-node runtime did not clear the readiness check ({problem}); the copy was removed and the node still uses {}",
                    node.binary_path.display()
                );
            }
            let mut message = format!(
                "{} now uses a per-node neo-cli runtime at {} ({} files copied, {} bytes; {} existing files reused, {} kept untouched)",
                node.name,
                updated.binary_path.display(),
                receipt.copied_files,
                receipt.copied_bytes,
                receipt.reused_files,
                receipt.preserved_files
            );
            if let Some(note) = journal_note(
                &state,
                NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: EventKind::NodeUpdated,
                    severity: EventSeverity::Info,
                    message: message.clone(),
                },
            ) {
                message.push_str(&note);
            }
            Ok(message)
        })();
        let flash = match outcome {
            Ok(message) => html::Flash::ok(message),
            Err(error) => html::Flash::danger(format!("per-node runtime not prepared: {error:#}")),
        };
        let target = format!(
            "/nodes/{}?tab=tab-security&{}",
            html::urlencoding_lite(&node_id),
            flash.query()
        );
        Redirect::to(&target).into_response()
    })
    .await
}

/// What the grouping labels form on the node Tags tab posts.
#[derive(Default, serde::Deserialize)]
pub struct NodeLabelsForm {
    #[serde(default)]
    pub environment: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub tags: String,
}

/// Save environment, owner and tags on the node Tags tab.
pub async fn update_node_labels(
    State(state): State<WebState>,
    Path(node_id): Path<String>,
    axum::extract::Form(input): axum::extract::Form<NodeLabelsForm>,
) -> Response {
    blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let node = load_node(&state.workspace, &node_id)?;
            let labels =
                crate::types::NodeLabels::parse(&input.environment, &input.owner, &input.tags)?;
            state.commands.save_node_labels(&node.id, &labels)?;
            let mut message = if labels.is_empty() {
                format!("Cleared grouping labels for {}.", node.name)
            } else {
                format!(
                    "Saved grouping labels for {} (environment: {}; owner: {}; tags: {}).",
                    node.name,
                    if labels.environment.is_empty() {
                        "not set"
                    } else {
                        &labels.environment
                    },
                    if labels.owner.is_empty() {
                        "not set"
                    } else {
                        &labels.owner
                    },
                    if labels.tags.is_empty() {
                        "none".to_string()
                    } else {
                        labels.tags_text()
                    }
                )
            };
            if let Some(note) = journal_note(
                &state,
                crate::events::NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: crate::events::EventKind::NodeUpdated,
                    severity: crate::events::EventSeverity::Info,
                    message: message.clone(),
                },
            ) {
                message.push_str(&note);
            }
            Ok(message)
        })();
        let target = format!("/nodes/{}?tab=tab-tags", html::urlencoding_lite(&node_id));
        let flash = match outcome {
            Ok(message) => html::Flash::ok(message),
            Err(error) => html::Flash::danger(format!("grouping labels not saved: {error:#}")),
        };
        axum::response::Redirect::to(&flash.redirect(&target)).into_response()
    })
    .await
}

/// What the configured peers form on the node Networking tab posts.
#[derive(Default, serde::Deserialize)]
pub struct NodePeersForm {
    #[serde(default)]
    pub action: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub note: String,
}

/// Add or remove one configured peer / oracle endpoint on the Networking tab.
pub async fn update_node_peers(
    State(state): State<WebState>,
    Path(node_id): Path<String>,
    axum::extract::Form(input): axum::extract::Form<NodePeersForm>,
) -> Response {
    blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let node = load_node(&state.workspace, &node_id)?;
            let kind: crate::types::NodePeerKind = input.kind.parse()?;
            let address = input.address.trim().to_string();
            let action = input.action.trim().to_ascii_lowercase();
            let mut peers = state.workspace.load_node_peers(&node.id)?;

            let mut message = match action.as_str() {
                "add" => {
                    let peer = crate::types::NodePeer {
                        kind,
                        address: address.clone(),
                        note: input.note.trim().to_string(),
                    };
                    peer.validate_for(Some(node.node_type))?;
                    anyhow::ensure!(
                        !peers.iter().any(|existing| {
                            existing.kind == peer.kind
                                && existing.address.eq_ignore_ascii_case(&peer.address)
                        }),
                        "{} peer {} is already configured for {}.",
                        kind.label(),
                        peer.address,
                        node.name
                    );
                    peers.push(peer);
                    state.commands.save_node_peers(&node.id, &peers)?;
                    let restart_note = if node.status.is_active() || node.pid.is_some() {
                        " Restart or reconcile configuration for the running process to pick it up."
                    } else {
                        ""
                    };
                    format!(
                        "Added {} peer {} to {}.{}",
                        kind.label(),
                        address,
                        node.name,
                        restart_note
                    )
                }
                "remove" => {
                    let before = peers.len();
                    peers.retain(|existing| {
                        !(existing.kind == kind && existing.address.eq_ignore_ascii_case(&address))
                    });
                    anyhow::ensure!(
                        peers.len() < before,
                        "{} peer {} was not found on {}.",
                        kind.label(),
                        address,
                        node.name
                    );
                    state.commands.save_node_peers(&node.id, &peers)?;
                    let restart_note = if node.status.is_active() || node.pid.is_some() {
                        " Restart or reconcile configuration for the running process to drop it."
                    } else {
                        ""
                    };
                    format!(
                        "Removed {} peer {} from {}.{}",
                        kind.label(),
                        address,
                        node.name,
                        restart_note
                    )
                }
                other => {
                    anyhow::bail!("unsupported peer action {other:?}; expected 'add' or 'remove'")
                }
            };
            if let Some(note) = journal_note(
                &state,
                crate::events::NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: crate::events::EventKind::NodeUpdated,
                    severity: crate::events::EventSeverity::Info,
                    message: message.clone(),
                },
            ) {
                message.push_str(&note);
            }
            Ok(message)
        })();
        let target = format!(
            "/nodes/{}?tab=tab-networking",
            html::urlencoding_lite(&node_id)
        );
        let flash = match outcome {
            Ok(message) => html::Flash::ok(message),
            Err(error) => html::Flash::danger(format!("node peers not updated: {error:#}")),
        };
        axum::response::Redirect::to(&flash.redirect(&target)).into_response()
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
            let mut message = format!(
                "{} network updated — {}, P2P :{}, {}",
                node.name, validated.network, validated.p2p_port, rpc_desc
            );
            if let Some(note) = journal_note(
                &state,
                NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: EventKind::NodeUpdated,
                    severity: EventSeverity::Info,
                    message: message.clone(),
                },
            ) {
                message.push_str(&note);
            }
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
