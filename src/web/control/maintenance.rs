//! Maintenance control operations: snapshot application, backup export, and log cleanup.

use axum::{
    extract::{Path, State},
    response::{Html, IntoResponse, Redirect, Response},
};

use crate::{
    core::operations::{EventKind, EventSeverity, NewRuntimeEvent},
    snapshots::FastSyncSnapshotManager,
};

use super::{
    super::{form_state::FieldErrors, html, pages::backup, WebState},
    node::{back_to_node, load_node},
};

pub async fn apply_snapshot(
    State(state): State<WebState>,
    Path((snapshot_id, node_id)): Path<(String, String)>,
) -> Response {
    use crate::{snapshots::resolve_node_data_dir, types::node_workspace_path};

    let state_for_task = state.clone();
    let node_id_for_task = node_id.clone();
    super::blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            // Load the snapshot
            let snapshot = state_for_task
                .workspace
                .list_fast_sync_snapshots()?
                .into_iter()
                .find(|s| s.id == snapshot_id)
                .ok_or_else(|| anyhow::anyhow!("snapshot {snapshot_id} was not found"))?;

            // Verify snapshot is ready to apply (has verified hash and cached file)
            if snapshot.verified_sha256.is_none() {
                anyhow::bail!("snapshot {snapshot_id} has not been hash-verified");
            }
            if snapshot.cached_path.is_none() {
                anyhow::bail!("snapshot {snapshot_id} has not been downloaded");
            }

            // Load the target node
            let node = load_node(&state_for_task.workspace, &node_id_for_task)?;

            // Construct node data directory path for this runtime engine
            const NODES_DIR: &str = "nodes";
            let node_workspace =
                node_workspace_path(state_for_task.workspace_child_dir(NODES_DIR), &node.id)?;
            let node_data_dir = resolve_node_data_dir(&node, &node_workspace);

            // Unpacking the archive takes minutes, and the node was last
            // checked before it started. A node started in that window must not
            // have its chain data rewritten underneath it.
            let before_publish = || {
                let current = load_node(&state_for_task.workspace, &node_id_for_task)?;
                if current.status.is_active() || current.pid.is_some() {
                    anyhow::bail!(
                        "node '{}' was started while snapshot '{}' was being prepared; stop it and apply the snapshot again — nothing was written",
                        current.name,
                        snapshot.label
                    );
                }
                Ok(())
            };

            // Apply the snapshot
            let application = FastSyncSnapshotManager::apply_to_node_guarded(
                &snapshot,
                &node,
                &node_data_dir,
                &before_publish,
            )?;

            // The archive is in the node's data directory either way; what
            // the manifest failure costs is NeoNexus's own record of the apply.
            // Saying "failed" here would send the operator to press the button
            // again, and the second apply is refused because the entries the
            // first one published are already there.
            let severity = if application.manifest_error.is_some() {
                EventSeverity::Warning
            } else {
                EventSeverity::Info
            };
            let mut message = match &application.manifest_error {
                None => format!(
                    "snapshot '{}' applied to node '{}' ({}) — {} files, {} decompressed",
                    snapshot.label,
                    node.id,
                    node.name,
                    application.imported_files,
                    crate::core::operations::format_bytes(application.expanded_bytes),
                ),
                Some(failure) => format!(
                    "snapshot '{}' applied to node '{}' ({}) — {} files, {} decompressed; the archive is in the node's chain data directory, but NeoNexus could not write its own record of the apply to {} ({}), so the node will start on the new chain data with nothing in the snapshot inventory to say where it came from",
                    snapshot.label,
                    node.id,
                    node.name,
                    application.imported_files,
                    crate::core::operations::format_bytes(application.expanded_bytes),
                    application.manifest_path.display(),
                    failure,
                ),
            };

            // The apply already happened; a journal failure must not be reported as
            // if the apply itself had failed, but the answer must not hide it either.
            if let Err(error) = state_for_task.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::SnapshotApplied,
                severity,
                message: message.clone(),
            }) {
                log::warn!("snapshot apply was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }

            Ok(message)
        })();

        match outcome {
            Ok(message) => back_to_node(&node_id_for_task, &html::Flash::ok(message)),
            Err(error) => back_to_node(
                &node_id_for_task,
                &html::Flash::danger(format!("failed: {error}")),
            ),
        }
    })
    .await
}

pub async fn handle_backup_export(State(state): State<WebState>) -> Response {
    let state_for_task = state.clone();
    super::blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            let output = state_for_task.workspace_child_dir("export").join("backup");
            let export = state_for_task
                .workspace
                .export_backup(&output, env!("CARGO_PKG_VERSION"))?;

            // Calculate total profile count
            let total_profiles = export.remote_server_count
                + export.runtime_catalog_profile_count
                + export.runtime_installation_count
                + export.runtime_signer_profile_count
                + export.neo_wallet_profile_count;

            let mut message = format!(
                "workspace backup exported — {} nodes ({} labelled, {} restart holds, {} version pins, {} inspection sources, {} identity witnesses, {} identity watches), {} profiles, {} snapshots, {} NeoFS monitors, {} automatic cache sources, {} events, {} agent registrations, {} agent procedures → {}",
                export.node_count,
                export.label_count,
                export.restart_hold_count,
                export.runtime_pin_count,
                export.inspection_source_count,
                export.identity_witness_count,
                export.identity_watch_count,
                total_profiles,
                export.fast_sync_snapshot_count,
                export.neofs_monitor_count,
                export.n3_cache_source_count,
                export.event_count,
                export.agent_count,
                export.skill_count,
                export.path.display(),
            );
            if let Err(error) = state_for_task.commands.record_event(NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::BackupExported,
                severity: EventSeverity::Info,
                message: message.clone(),
            }) {
                log::warn!("backup export was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
            Ok(message)
        })();

        let flash = match outcome {
            Ok(message) => html::Flash::ok(message),
            Err(error) => html::Flash::danger(format!("backup export failed: {error}")),
        };
        Redirect::to(&flash.redirect("/backup")).into_response()
    })
    .await
}

/// Clear every log file in the workspace logs directory.
///
/// The node the operator was reading is carried through the redirect: the
/// action clears the whole directory, but the page they land back on should
/// still show the stream they were looking at.
pub async fn clear_logs(
    State(state): State<WebState>,
    axum::Form(form): axum::Form<ClearLogsForm>,
) -> Response {
    let node = form.node.trim().to_string();
    let state_for_task = state.clone();
    super::blocking(move || {
        let outcome = (|| -> anyhow::Result<String> {
            // Get the logs directory
            let logs_dir = state_for_task.workspace_child_dir("logs");

            let engine = state_for_task.engine_state();
            let mut streams = engine
                .repository
                .list_nodes()?
                .iter()
                .map(|n| crate::supervisor::log_path_for(&logs_dir, n))
                .collect::<std::collections::HashSet<_>>();
            streams.extend(
                engine
                    .repository
                    .neofs_monitors()?
                    .iter()
                    .map(|ep| crate::neofs::logfile(&engine, ep)),
            );
            let report = crate::logs::clear_workspace_logs(&logs_dir, &streams)?;

            // Record audit event
            let mut message = format!("cleared {} log file(s)", report.cleared);
            if report.failed > 0 {
                message.push_str(&format!(
                    ", {} failed. Check permissions and file locks.",
                    report.failed
                ));
            }
            if let Err(error) = state_for_task.commands.record_event(NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::LogCleared,
                severity: if report.failed > 0 {
                    EventSeverity::Warning
                } else {
                    EventSeverity::Info
                },
                message: message.clone(),
            }) {
                log::warn!("log clear was not journalled: {error}");
                message.push_str(&format!(
                    "; the journal entry could not be recorded: {error}"
                ));
            }
            anyhow::ensure!(report.failed == 0, "{message}");
            Ok(message)
        })();

        let flash = match outcome {
            Ok(message) => html::Flash::ok(message),
            Err(error) => html::Flash::danger(format!("failed to clear logs: {error}")),
        };

        let mut target = flash.redirect("/logs");
        if !node.is_empty() {
            target.push_str(&format!("&node={}", html::urlencoding_lite(&node)));
        }
        Redirect::to(&target).into_response()
    })
    .await
}

/// Clear only a single node's log file.
pub async fn clear_node_logs(
    State(state): State<WebState>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    let return_to = std::str::from_utf8(&body)
        .ok()
        .and_then(|s| html::query_value(Some(s), "return_to"))
        .unwrap_or_default();
    let state_for_task = state.clone();
    super::blocking(move || {
        let outcome = (|| -> anyhow::Result<(String, String)> {
            let node = load_node(&state_for_task.workspace, &id)?;
            let log_path =
                crate::supervisor::log_path_for(state_for_task.workspace_child_dir("logs"), &node);
            crate::logs::LogReader::clear(&log_path)?;
            let mut message = format!("cleared log file for {}", node.name);
            if let Err(error) = state_for_task.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::LogCleared,
                severity: EventSeverity::Info,
                message: message.clone(),
            }) {
                log::warn!("node log clear was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
            Ok((node.id, message))
        })();

        match outcome {
            Ok((node_id, message)) => {
                let enc_id = html::urlencoding_lite(&node_id);
                let target = if return_to == format!("/nodes/{enc_id}?tab=tab-monitoring") {
                    html::Flash::ok(message).redirect(&return_to)
                } else {
                    let mut target = html::Flash::ok(message).redirect("/logs");
                    target.push_str(&format!("&node={enc_id}"));
                    target
                };
                Redirect::to(&target).into_response()
            }
            Err(error) => {
                let enc_id = html::urlencoding_lite(&id);
                let fallback = if return_to == format!("/nodes/{enc_id}?tab=tab-monitoring") {
                    return_to.as_str()
                } else {
                    "/logs"
                };
                let target = html::Flash::danger(format!("failed to clear node log: {error}"))
                    .redirect(fallback);
                Redirect::to(&target).into_response()
            }
        }
    })
    .await
}

/// The node whose stream the operator was reading when they cleared the logs.
#[derive(serde::Deserialize)]
pub struct ClearLogsForm {
    #[serde(default)]
    pub node: String,
}

/// What one import request turned into: a sentence for the flash, or the page
/// that has to be read before anything is written.
enum ImportOutcome {
    Message(String),
    Confirm(Box<crate::backup::WorkspaceBackupValidation>),
}

/// Bring a workspace archive in, from a path on this server.
///
/// `WorkspaceBackupImporter::{validate_path, import_path}` were complete,
/// tested and reachable only from the CLI, while the Backup page promised the
/// round trip in prose. An operator who could reach the console but not a shell
/// on the host could export nothing and restore nothing.
///
/// Deliberately a **path on the server**, not an upload. A workspace archive
/// carries signer bindings, wallet profiles and the whole event journal;
/// pushing one through a browser form would put all of it in the request body,
/// in whatever proxy is between, for no gain — the operator already has to put
/// the file somewhere the server can read.
///
/// Validated before it is applied, and the validation is reported either way:
/// an import that silently drops what it could not read is worse than one that
/// refuses.
///
/// A write takes two requests. The first answers with the page that says what
/// the archive holds and what it would overwrite; only a request carrying
/// `confirm=yes` writes. The button used to post straight to the restore behind
/// a `data-confirm`, which is behaviour of the bundled script — with scripting
/// disabled the first click overwrote the workspace with nothing to read.
pub async fn handle_backup_import(
    State(state): State<WebState>,
    axum::Form(form): axum::Form<BackupImportForm>,
) -> Response {
    let state_for_task = state.clone();
    super::blocking(move || {
        let path = form.archive_path.trim().to_string();
        let outcome = (|| -> anyhow::Result<ImportOutcome> {
            if path.is_empty() {
                anyhow::bail!("no archive path was given");
            }
            let validation = crate::backup::WorkspaceBackupImporter::validate_path(&path)?;
            if form.validate_only() {
                // Validation is the one step that changes nothing, and it is
                // exactly the step worth recording: it says what an operator was
                // about to restore over.
                let mut message = format!(
                    "archive is readable — schema v{}, written by {}, holding {} nodes, {} signer bindings, {} events",
                    validation.schema_version,
                    validation.application_version,
                    validation.node_count,
                    validation.signer_binding_count,
                    validation.event_count,
                );
                if let Err(error) = state_for_task.commands.record_event(NewRuntimeEvent {
                    node_id: None,
                    node_name: None,
                    kind: EventKind::BackupValidated,
                    severity: EventSeverity::Info,
                    message: format!(
                        "archive at {path} checked — schema v{}, {} nodes, {} events",
                        validation.schema_version, validation.node_count, validation.event_count,
                    ),
                }) {
                    log::warn!("backup validation was not journalled: {error}");
                    message.push_str(&format!(
                        " — the journal entry could not be recorded: {error}"
                    ));
                }
                return Ok(ImportOutcome::Message(message));
            }
            // The CLI has always refused a workspace with a node running; the
            // console did not, so the same archive could be applied over live
            // nodes from a browser. It runs before the confirmation page too, so
            // the page never offers a button the import will refuse. A node list
            // that cannot be read is not a fleet with nothing running.
            let nodes = state_for_task.workspace.list_nodes().map_err(|error| {
                anyhow::anyhow!(
                    "the node list could not be read ({error}), so an import over running nodes cannot be ruled out"
                )
            })?;
            crate::backup::WorkspaceBackupImporter::refuse_active_nodes(
                &nodes,
                "this workspace",
            )?;
            if !form.confirmed() {
                return Ok(ImportOutcome::Confirm(Box::new(validation)));
            }
            let fingerprint = crate::backup::WorkspaceBackupImporter::archive_fingerprint(&path)?;
            anyhow::ensure!(
                !form.archive_fingerprint.trim().is_empty(),
                "the archive was not confirmed from a review page; review it again before importing"
            );
            anyhow::ensure!(
                form.archive_fingerprint.trim() == fingerprint,
                "the archive at {path} changed after it was reviewed; review it again before importing"
            );
            let imported = state_for_task.commands.import_backup(&path)?;
            let mut message = format!(
                "workspace backup imported — {} nodes created, {} updated, {} duties, {} labelled nodes, {} restart holds, {} version pins, {} inspection sources, {} identity witnesses, {} identity watches, {} signer bindings, {} runtime records, {} NeoFS monitors, {} automatic cache sources, {} events, {} agent registrations, {} agent procedures ({} healing grants not restored, {} procedures restored proposed because this build cannot run them)",
                imported.created_nodes,
                imported.updated_nodes,
                imported.role_count,
                imported.label_count,
                imported.restart_hold_count,
                imported.runtime_pin_count,
                imported.inspection_source_count,
                imported.identity_witness_count,
                imported.identity_watch_count,
                imported.signer_binding_count,
                imported.runtime_installation_count,
                imported.neofs_monitor_count,
                imported.n3_cache_source_count,
                imported.event_count,
                imported.agent_count,
                imported.skill_count,
                imported.healing_grant_withheld_count,
                imported.skill_demoted_count,
            );
            // `--import-backup` mutated the workspace with no audit entry at all,
            // which made the one operation most worth recording invisible.
            if let Err(error) = state_for_task.commands.record_event(NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::BackupImported,
                severity: EventSeverity::Warning,
                message: message.clone(),
            }) {
                log::warn!("backup import was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
            Ok(ImportOutcome::Message(message))
        })();

        match outcome {
            Ok(ImportOutcome::Message(message)) => {
                let flash = html::Flash::ok(message);
                Redirect::to(&flash.redirect("/backup")).into_response()
            }
            Ok(ImportOutcome::Confirm(validation)) => match crate::backup::WorkspaceBackupImporter::archive_fingerprint(&path) {
                Ok(fingerprint) => {
                    backup::import_confirmation_page(&path, &validation, &fingerprint)
                }
                Err(error) => {
                    let flash = html::Flash::danger(format!(
                        "the archive could not be fingerprinted for review: {error}"
                    ));
                    Redirect::to(&flash.redirect("/backup")).into_response()
                }
            },
            // A path typed on a server is long, and the one control on this
            // panel is the path: refusing a restore by throwing it away and
            // redirecting is how an operator pastes the wrong archive the second
            // time.
            Err(error) => redraw_restore(&state_for_task, &path, &format!("{error:#}")),
        }
    })
    .await
}

/// The backup page again, with the archive path and the reason the restore
/// refused it.
fn redraw_restore(state: &WebState, path: &str, message: &str) -> Response {
    let mut errors = FieldErrors::new();
    errors.insert(backup::ARCHIVE_PATH, message.to_string());
    match backup::render_with_restore_draft(state, path, &errors) {
        Ok(body) => Html(html::layout(
            "Backup",
            "backup",
            html::Flash::default(),
            &body,
        ))
        .into_response(),
        // Drawing the page again reads the workspace for its counters. If that
        // read fails too the path cannot be kept, so say both things at once.
        Err(error) => {
            let flash = html::Flash::danger(format!(
                "backup import failed: {message} — and the page could not be redrawn \
                 ({error}), so the path was lost"
            ));
            Redirect::to(&flash.redirect("/backup")).into_response()
        }
    }
}

#[derive(serde::Deserialize)]
pub struct BackupImportForm {
    #[serde(default)]
    pub archive_path: String,
    #[serde(default)]
    pub archive_fingerprint: String,
    /// Present only on the request that follows the confirmation page.
    #[serde(default)]
    pub confirm: String,
    /// Present when the operator pressed "Check it first" rather than "Import".
    #[serde(default)]
    pub mode: String,
}

impl BackupImportForm {
    /// Whether the operator read the page that says what the restore writes.
    fn confirmed(&self) -> bool {
        self.confirm.trim().eq_ignore_ascii_case("yes")
    }

    fn validate_only(&self) -> bool {
        self.mode.trim().eq_ignore_ascii_case("validate")
    }
}
