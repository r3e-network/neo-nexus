//! The artifacts an incident needs, produced from the browser.
//!
//! Every one of these was implemented, tested, and reachable only from the CLI.
//! That is exactly backwards: **the operator filing a ticket is the one least
//! likely to have a shell on the host.** A support bundle that can only be
//! produced by someone with SSH is not a support bundle, it is a second
//! escalation.
//!
//! `EventKind::SupportBundleExported` already existed so the journal could
//! *display* a bundle this console could not trigger.
//!
//! Each one journals what it did. `--import-backup` and
//! `--reconcile-node-config` mutated a workspace with no audit entry at all,
//! which makes the operations most worth recording the ones that left no trace.

use axum::{
    extract::{Path, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Redirect, Response},
};

use crate::core::operations::{EventKind, EventSeverity, NewRuntimeEvent};

use super::super::{html, WebState};

/// Write a support bundle: readiness, integrity, metrics and a redacted log
/// diagnosis, checksummed.
pub async fn export_support_bundle(State(state): State<WebState>) -> Response {
    let state_for_task = state.clone();
    super::blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let output = state_for_task.workspace_child_dir("export").join("support");
            let bundle = state_for_task
                .commands
                .export_support_bundle(&output, env!("CARGO_PKG_VERSION"))?;
            Ok(format!(
                "support bundle written to {} ({} bytes, sha256 {})",
                bundle.archive_path.display(),
                bundle.archive_bytes,
                bundle.archive_sha256,
            ))
        })();
        journal_and_return(&state_for_task, EventKind::SupportBundleExported, outcome)
    })
    .await
}

/// Download one exported support bundle archive from the support export directory.
pub async fn download_support_bundle(
    State(state): State<WebState>,
    Path(file_name): Path<String>,
) -> Response {
    let export_dir = state.workspace_child_dir("export").join("support");
    let download_name = file_name.clone();
    let outcome = tokio::task::spawn_blocking(
        move || -> Result<Vec<u8>, crate::support_bundle::SupportBundleArchiveError> {
            let path = crate::support_bundle::support_bundle_archive_path(&export_dir, &file_name)?;
            std::fs::read(&path).map_err(|error| {
                crate::support_bundle::SupportBundleArchiveError::Unreadable(format!(
                    "support bundle archive {} could not be read: {error}",
                    path.display()
                ))
            })
        },
    )
    .await;
    match outcome {
        Ok(Ok(bytes)) => {
            let mut response = bytes.into_response();
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/zip"),
            );
            if let Ok(disposition) =
                HeaderValue::from_str(&format!("attachment; filename=\"{download_name}\""))
            {
                headers.insert(header::CONTENT_DISPOSITION, disposition);
            }
            response
        }
        Ok(Err(error)) => {
            log::warn!("support bundle download failed: {}", error.detail());
            match error {
                crate::support_bundle::SupportBundleArchiveError::Refused(_) => {
                    (StatusCode::NOT_FOUND, "support bundle archive not found").into_response()
                }
                crate::support_bundle::SupportBundleArchiveError::Unreadable(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "support bundle archive could not be read",
                )
                    .into_response(),
            }
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "support bundle download task unavailable",
        )
            .into_response(),
    }
}

/// Write the readiness report the CLI has always been able to produce.
pub async fn export_readiness_report(State(state): State<WebState>) -> Response {
    let state_for_task = state.clone();
    super::blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let nodes = state_for_task.workspace.list_nodes()?;
            let plugin_states: std::collections::BTreeMap<_, _> = state_for_task
                .workspace
                .list_all_plugin_states()?
                .into_iter()
                .collect();
            let engine = state_for_task.engine_state();
            let signer_registry = engine.signer_registry();
            // Same answer as the console: an exported report that omits the
            // duty-driven signing checks disagrees with the page the operator
            // just read. Both maps are loaded once so the fleet pass does not
            // re-query duties and lab membership for every node.
            let roles: std::collections::BTreeMap<_, _> = state_for_task
                .workspace
                .list_node_roles()?
                .into_iter()
                .collect();
            let labs = engine.repository.lab_groups()?;
            let contexts = crate::core::operations::ConfigContextSource::with_fleet_context(
                &engine.repository,
                Some(&signer_registry),
                &roles,
                &labs,
            );
            let diagnostics = crate::core::operations::evaluate_fleet_with_roles(
                &nodes,
                &plugin_states,
                &roles,
                &state_for_task.workspace_child_dir("nodes"),
                &contexts,
            );
            let output = state_for_task
                .workspace_child_dir("export")
                .join("readiness");
            let export = state_for_task.commands.export_readiness_report(
                &output,
                &diagnostics,
                env!("CARGO_PKG_VERSION"),
            )?;
            Ok(format!(
                "readiness report written to {} — score {}/100, {} of {} node(s) ready",
                export.text_path.display(),
                diagnostics.score,
                diagnostics.ready_nodes,
                nodes.len(),
            ))
        })();
        journal_and_return(
            &state_for_task,
            EventKind::WorkspaceReadinessReportExported,
            outcome,
        )
    })
    .await
}

/// Check the workspace database against the schema this build expects.
///
/// Computed for every support bundle and never shown live, so the one moment an
/// operator wants it — "is my workspace itself damaged" — was the one moment
/// they could not ask.
pub async fn check_workspace_integrity(State(state): State<WebState>) -> Response {
    let state_for_task = state.clone();
    super::blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let report = state_for_task
                .commands
                .check_workspace_integrity(env!("CARGO_PKG_VERSION"))?;
            let summary = format!(
                "workspace integrity: {} — {} table(s) and {} index(es) checked, {} foreign-key \
                 violation(s)",
                report.status_label(),
                report.required_tables.len(),
                report.required_indexes.len(),
                report.foreign_key_violations.len(),
            );
            if !report.is_success() {
                anyhow::bail!("{summary} — {}", report.to_failure_text());
            }
            Ok(summary)
        })();
        journal_and_return(
            &state_for_task,
            EventKind::WorkspaceIntegrityChecked,
            outcome,
        )
    })
    .await
}

fn sanitize_reconcile_redirect(node_id: &str, return_to: &str) -> String {
    let expected_node_path = format!("/nodes/{}", html::urlencoding_lite(node_id));
    if return_to.trim() == expected_node_path {
        expected_node_path
    } else {
        "/config".to_string()
    }
}

/// Rewrite one node's managed config from what this workspace would generate.
///
/// The counterpart to the drift check the Configuration page now runs: seeing
/// that a file has drifted and having no way to put it back is half a feature.
pub async fn reconcile_node_config(
    State(state): State<WebState>,
    Path(node_id): Path<String>,
    axum::extract::RawForm(body): axum::extract::RawForm,
) -> Response {
    let return_to = url::form_urlencoded::parse(&body)
        .find(|(key, _)| key == "return_to")
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default();
    let redirect_target = sanitize_reconcile_redirect(&node_id, &return_to);
    let state_for_task = state.clone();
    super::blocking(move || {
        let mut node_name_for_event: Option<String> = None;
        let outcome = (|| -> anyhow::Result<String> {
            let node = state_for_task
                .workspace
                .list_nodes()?
                .into_iter()
                .find(|node| node.id == node_id)
                .ok_or_else(|| anyhow::anyhow!("node {node_id} was not found"))?;
            node_name_for_event = Some(node.name.clone());
            let work_dir = crate::types::node_workspace_path(
                state_for_task.workspace_child_dir("nodes"),
                &node.id,
            )?;
            let target =
                crate::core::workspace::ConfigExporter::managed_target_path(&work_dir, &node);
            let engine = state_for_task.engine_state();
            let signer_registry = engine.signer_registry();
            let report = state_for_task.commands.reconcile_node_config(
                &node,
                &target,
                Some(&signer_registry),
            )?;
            Ok(if report.reconciled {
                format!(
                    "{}: config rewritten ({} bytes){}; now {}",
                    report.node_name,
                    report.bytes_written,
                    report
                        .backup_path
                        .as_ref()
                        .map(|path| format!(", previous file kept at {}", path.display()))
                        .unwrap_or_default(),
                    report.post_check_status.label(),
                )
            } else {
                format!(
                    "{}: already matches what this workspace would generate",
                    report.node_name
                )
            })
        })();
        journal_and_return_to(
            &state_for_task,
            EventKind::ConfigApplied,
            outcome,
            Some(node_id),
            node_name_for_event,
            &redirect_target,
        )
    })
    .await
}

/// Reconcile every drifted node configuration in the workspace.
pub async fn reconcile_all_configs(State(state): State<WebState>) -> Response {
    let state_for_task = state.clone();
    super::blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let nodes = state_for_task.workspace.list_nodes()?;
            let all_plugins = state_for_task.workspace.list_all_plugin_states()?;
            let engine = state_for_task.engine_state();
            let signer_registry = engine.signer_registry();
            let mut reconciled_count = 0usize;
            let mut failed = Vec::new();
            for node in &nodes {
                // A node this pass could not look at is reported, never
                // skipped: a skipped node leaves the answer claiming the whole
                // workspace was checked, and the config page still shows it as
                // drifted.
                let work_dir = match crate::types::node_workspace_path(
                    state_for_task.workspace_child_dir("nodes"),
                    &node.id,
                ) {
                    Ok(work_dir) => work_dir,
                    Err(error) => {
                        failed.push(format!("{}: {error}", node.name));
                        continue;
                    }
                };
                let target =
                    crate::core::workspace::ConfigExporter::managed_target_path(&work_dir, node);
                let plugins = all_plugins.get(&node.id).cloned().unwrap_or_default();
                // A node whose expected configuration cannot be resolved is
                // reported, never skipped: skipping is how a signer-bound node
                // keeps a file nobody compared against anything.
                let context = match crate::core::node_signer::expected_config_context(
                    &engine.repository,
                    Some(&signer_registry),
                    node,
                    &target,
                ) {
                    Ok(context) => context,
                    Err(error) => {
                        failed.push(format!("{}: {error}", node.name));
                        continue;
                    }
                };
                let drift = match crate::config::ConfigDriftDetector::check_with_context(
                    node, &plugins, &context, &target,
                ) {
                    Ok(drift) => drift,
                    Err(error) => {
                        failed.push(format!("{}: {error}", node.name));
                        continue;
                    }
                };
                if drift.status != crate::config::ConfigDriftStatus::Drifted {
                    continue;
                }
                match state_for_task.commands.reconcile_node_config(
                    node,
                    &target,
                    Some(&signer_registry),
                ) {
                    Ok(report) if report.reconciled => reconciled_count += 1,
                    Ok(_) => {}
                    Err(error) => failed.push(format!("{}: {error}", node.name)),
                }
            }
            if !failed.is_empty() {
                anyhow::bail!(
                    "reconciled {reconciled_count} drifted config(s), failed on: {}",
                    failed.join("; ")
                );
            }
            Ok(format!(
                "reconciled {reconciled_count} drifted node configuration(s)"
            ))
        })();
        journal_and_return_to(
            &state_for_task,
            EventKind::ConfigApplied,
            outcome,
            None,
            None,
            "/config",
        )
    })
    .await
}

/// Record the outcome and send the operator back to where they pressed the
/// button, with the result in front of them.
fn journal_and_return(
    state: &WebState,
    kind: EventKind,
    outcome: anyhow::Result<String>,
) -> Response {
    journal_and_return_to(state, kind, outcome, None, None, "/operations")
}

fn journal_and_return_to(
    state: &WebState,
    kind: EventKind,
    outcome: anyhow::Result<String>,
    node_id: Option<String>,
    node_name: Option<String>,
    redirect_to: &str,
) -> Response {
    let (mut flash, severity) = match outcome {
        Ok(message) => (html::Flash::ok(message), EventSeverity::Info),
        Err(error) => {
            let sev = if matches!(kind, EventKind::WorkspaceIntegrityChecked) {
                EventSeverity::Critical
            } else {
                EventSeverity::Warning
            };
            (
                html::Flash::danger(format!("{kind} failed: {error:#}")),
                sev,
            )
        }
    };
    if let Err(error) = state.commands.record_event(NewRuntimeEvent {
        node_id,
        node_name,
        kind,
        severity,
        message: flash.message.clone(),
    }) {
        log::warn!("operations action was not journalled: {error}");
        flash.message.push_str(&format!(
            " — the journal entry could not be recorded: {error}"
        ));
    }
    Redirect::to(&flash.redirect(redirect_to)).into_response()
}
