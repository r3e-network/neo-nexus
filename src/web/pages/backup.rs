//! Backup: workspace export archive covering all profiles, nodes, snapshots,
//! events — the complete state snapshot exported via CLI or the browser. The
//! page shows what exists and provides a button to generate a new archive.

use axum::{
    extract::{Path, RawQuery, State},
    http::{header, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
};

use super::super::{
    form_state::{self, FieldErrors},
    html, WebState,
};

/// The one field the restore panel carries, named here so the page that draws
/// it and the handler that blames it cannot disagree.
pub const ARCHIVE_PATH: &str = "archive_path";

pub async fn backup_page(State(state): State<WebState>, RawQuery(flash): RawQuery) -> Response {
    let body = match render_body(&state, None) {
        Ok(body) => body,
        Err(error) => html::note(&format!("failed to load backup status: {error}")),
    };

    Html(html::layout(
        "Backup",
        "backup",
        html::flash(flash.as_deref()),
        &body,
    ))
    .into_response()
}

/// Download one completed workspace backup archive from the export directory.
///
/// The name is resolved through the same rule the listing uses, so only a
/// regular archive file already listed on the page can be fetched; a path
/// component, temporary file, unrelated file, directory or symlink is refused.
pub async fn download_archive(
    State(state): State<WebState>,
    Path(file_name): Path<String>,
) -> Response {
    let export_dir = state.workspace_child_dir("export").join("backup");
    let download_name = file_name.clone();
    let outcome = tokio::task::spawn_blocking(
        move || -> Result<Vec<u8>, crate::backup::BackupArchiveError> {
            let path = crate::backup::backup_archive_path(&export_dir, &file_name)?;
            std::fs::read(&path).map_err(|error| {
                crate::backup::BackupArchiveError::Unreadable(format!(
                    "backup archive {} could not be read: {error}",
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
                HeaderValue::from_static("application/json"),
            );
            if let Ok(disposition) =
                HeaderValue::from_str(&format!("attachment; filename=\"{download_name}\""))
            {
                headers.insert(header::CONTENT_DISPOSITION, disposition);
            }
            response
        }
        Ok(Err(error)) => {
            log::warn!("backup archive download failed: {}", error.detail());
            match error {
                crate::backup::BackupArchiveError::Refused(_) => {
                    (StatusCode::NOT_FOUND, "backup archive not found").into_response()
                }
                crate::backup::BackupArchiveError::Unreadable(_) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "backup archive could not be read",
                )
                    .into_response(),
            }
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "backup download task unavailable",
        )
            .into_response(),
    }
}

/// The page again, with the archive path the operator typed and the reason the
/// restore refused it.
///
/// Restore is the one control here that can destroy what it is run against, so
/// the refusal has to be readable next to the path it is about: a path typed on
/// a server is long, and retyping it to read one sentence is how operators end
/// up pasting the wrong archive.
pub(crate) fn render_with_restore_draft(
    state: &WebState,
    path: &str,
    errors: &FieldErrors,
) -> anyhow::Result<String> {
    render_body(state, Some((path, errors)))
}

fn render_body(state: &WebState, restore: Option<(&str, &FieldErrors)>) -> anyhow::Result<String> {
    let nodes = state.workspace.list_nodes()?;
    let snapshots = state.workspace.list_fast_sync_snapshots()?;

    // Count different profile types from custody profiles iterator
    let mut signer_backends = 0;

    for profile in state.custody().profiles() {
        match profile.kind {
            crate::signing::SignerBackendKind::LocalWallet => signer_backends += 1,
            crate::signing::SignerBackendKind::LocalSigner => signer_backends += 1,
            crate::signing::SignerBackendKind::NeoOsService => signer_backends += 1,
        }
    }

    let event_count = state
        .workspace
        .count_events(&crate::events::RuntimeEventFilter::new(None, "", 1))?;

    let export_dir = state.workspace_child_dir("export").join("backup");
    let export_state = classify_export_directory(std::fs::metadata(&export_dir));
    let archive_listing = match &export_state {
        ExportDirectoryState::Directory => match crate::backup::list_backup_archives(&export_dir) {
            Err(error) => html::notice(
                "danger",
                &format!(
                    "The backup archives in {} could not be read: {error}",
                    export_dir.display()
                ),
            ),
            Ok(archives) if archives.is_empty() => html::notice(
                "",
                "The export directory exists but no completed backup archive is in it yet.",
            ),
            Ok(archives) => {
                let rows = archives
                    .iter()
                    .map(|archive| {
                        let path = export_dir.join(&archive.file_name);
                        let check = format!(
                            r#"<a class="btn small" href="/backup/archive/{file}">Download</a> <form method="post" action="/backup/import" style="display:inline"><input type="hidden" name="archive_path" value="{path}"><button type="submit" name="mode" value="validate" class="btn small">Check archive</button> <button type="submit" name="mode" value="import" class="btn small danger">Review restore</button></form>"#,
                            file = html::urlencoding_lite(&archive.file_name),
                            path = html::escape(&path.to_string_lossy()),
                        );
                        html::row(&[
                            html::cell(&archive.file_name),
                            html::cell(&crate::core::operations::format_bytes(archive.bytes)),
                            html::raw_cell(&crate::web::time::time_cell(archive.modified_at_unix)),
                            html::raw_cell(&check),
                        ])
                    })
                    .collect::<Vec<_>>();
                format!(
                    "<h2>Backup archives</h2>{}",
                    html::table(&["Archive", "Size", "Modified", "Actions"], &rows)
                )
            }
        },
        _ => String::new(),
    };

    Ok(format!(
        r#"<h1>Workspace backup</h1>
{tiles}
{description}
{limits}
{export_status}
{archive_listing}
{actions}"#,
        tiles = html::cards(&[
            ("Nodes", nodes.len().to_string()),
            ("Signer Profiles", signer_backends.to_string()),
            ("Snapshots", snapshots.len().to_string()),
            ("Events", event_count.to_string()),
        ]),
        description = html::notice(
            "info",
            "A workspace backup captures this workspace's database records and policies \
             — signer profiles, wallet profiles, node configurations, installed runtime \
             records, fast-sync snapshot records, registry and identity settings, operational \
             policies, audit events, and each node's agent registration with the procedures \
             stored for it. Export archives can be imported into another workspace to restore \
             those records. An autonomous-healing grant is recorded and never restored: grant \
             it again on the restored workspace.",
        ),
        limits = html::notice(
            "warn",
            "Not carried by an archive: chain data, logs, managed node configuration files, \
             wallet files, plugin package files and runtime binaries (records keep their host \
             paths); private lab memberships and their wallets; read routes and route incidents; \
             and runtime observation history such as health samples, chain audits, consensus \
             samples, identity reports and alert delivery records. Alert routing settings travel \
             except the webhook URL, which is a credential and is not exported.",
        ),
        // The export button moves into the empty state when there is nothing
        // to show: an empty state whose only way forward lives somewhere else
        // on the page is a dead end the operator has to go looking for.
        export_status = match &export_state {
            ExportDirectoryState::Directory => html::notice(
                "",
                &format!(
                    "Export directory exists. Located at: {}",
                    export_dir.display()
                ),
            ),
            ExportDirectoryState::Missing => html::empty_state(
                "No export yet",
                "No workspace backup archive has been generated yet.",
                &html::pending_control_form(
                    "/backup",
                    &[],
                    "Generate workspace backup",
                    "Collecting every artifact…",
                ),
            ),
            ExportDirectoryState::NotADirectory => html::notice(
                "danger",
                &format!(
                    "The workspace export path {} is not a directory, so no backup archive can be written there. Move or remove whatever is at that path, then reload this page.",
                    export_dir.display()
                ),
            ),
            ExportDirectoryState::Unreadable(error) => html::notice(
                "danger",
                &format!(
                    "The workspace export path {} could not be inspected ({error}), so this page cannot tell whether a backup archive is there.",
                    export_dir.display()
                ),
            ),
        },
        archive_listing = archive_listing,
        // Posts to the route that exists. This read "/backup/export", which is
        // registered nowhere, so the page's only button 404'd and a workspace
        // backup could not be taken from the console at all.
        actions = if matches!(&export_state, ExportDirectoryState::Directory) {
            format!(
                "{}\n{}",
                html::pending_control_form(
                    "/backup",
                    &[],
                    "Generate workspace backup",
                    "Collecting every artifact…",
                ),
                restore_panel(restore)
            )
        } else {
            restore_panel(restore)
        },
    ))
}

/// The restore half of the round trip.
///
/// Export posted to `/backup/export`, which is registered nowhere, so the
/// page's only button 404'd and no archive could be taken from the console at
/// all. Import had no route whatsoever, while the page promised the round trip
/// in prose.
fn restore_panel(restore: Option<(&str, &FieldErrors)>) -> String {
    let (path, error) = match restore {
        Some((path, errors)) => (path, form_state::error_for(errors, ARCHIVE_PATH)),
        None => ("", None),
    };
    // A refusal says so above the controls, because the sentence that matters is
    // about the archive, and the path beside it is what has to change.
    let summary = match restore {
        Some((_, errors)) if !errors.is_empty() => {
            format!(
                "{}{}",
                form_state::banner(errors),
                html::note(
                    "Nothing was imported. The workspace is exactly as it was; what is in the \
                 field is what you typed and what it would not accept."
                )
            )
        }
        _ => String::new(),
    };
    format!(
        r#"<div class="panel" style="margin-top: 18px; padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
  <h3 style="margin-top: 0;">Restore from an archive</h3>
  <p class="muted" style="font-size: 12px;">
    Give the path to an archive <strong>on this host</strong>. An archive carries signer
    bindings, wallet profiles and the whole journal, so it is read from disk rather than
    pushed through the browser. It carries records and policies, not the files on disk those
    records name. Check it first if you are not sure what is in it — the check reads the archive
    and changes nothing. Reviewing an import shows what the archive holds and what it would
    overwrite here; nothing is written until that page is confirmed.
  </p>
  {summary}
  <form method="post" action="/backup/import" style="display: flex; gap: 8px; flex-wrap: wrap; align-items: flex-end;">
    {path_field}
    <button type="submit" name="mode" value="validate" class="btn">Check it first</button>
    <button type="submit" name="mode" value="import" class="btn danger">Review what it will overwrite…</button>
    {pending}
  </form>
</div>"#,
        summary = summary,
        path_field = html::TextField {
            label: "Archive path",
            name: ARCHIVE_PATH,
            value: path,
            placeholder: Some("/path/to/neonexus-backup-….json"),
            monospace: true,
            required: true,
            full_width: true,
            error,
            ..html::TextField::default()
        }
        .render(),
        // Reading and checking an archive takes as long as the archive is
        // large, and so does overwriting the workspace with one.
        pending = html::pending_marker("Reading the archive…"),
    )
}

/// The confirmation step before an archive overwrites this workspace.
///
/// The button used `data-confirm`, which is behaviour of the bundled script:
/// with scripting disabled the first click applied the archive with nothing in
/// between to read. Its sentence also named four kinds of row while a restore
/// writes twelve, so even the prompt understated what it was about to do.
pub(crate) fn import_confirmation_page(
    path: &str,
    validation: &crate::backup::WorkspaceBackupValidation,
    fingerprint: &str,
) -> Response {
    let counts = [
        ("Nodes", validation.node_count),
        ("Nodes with grouping labels", validation.label_count),
        ("Restart holds", validation.restart_hold_count),
        ("Version pins", validation.runtime_pin_count),
        ("Inspection sources", validation.inspection_source_count),
        ("Identity witnesses", validation.identity_witness_count),
        ("Identity watches", validation.identity_watch_count),
        ("Plugin states", validation.plugin_state_count),
        (
            "Installed plugin packages",
            validation.plugin_installation_count,
        ),
        ("Signer-key bindings", validation.signer_binding_count),
        ("Workspace settings", validation.workspace_setting_count),
        ("Federation servers", validation.remote_server_count),
        (
            "Runtime catalog profiles",
            validation.runtime_catalog_profile_count,
        ),
        (
            "Installed runtime records",
            validation.runtime_installation_count,
        ),
        (
            "Runtime signer profiles",
            validation.runtime_signer_profile_count,
        ),
        ("Wallet profiles", validation.neo_wallet_profile_count),
        (
            "Fast-sync snapshot records",
            validation.fast_sync_snapshot_count,
        ),
        ("NeoFS monitors", validation.neofs_monitor_count),
        ("Automatic cache sources", validation.n3_cache_source_count),
        ("Journal entries", validation.event_count),
        ("Agent registrations", validation.agent_count),
        ("Agent procedures", validation.skill_count),
        (
            "Procedures this build cannot run",
            validation.skill_demoted_count,
        ),
        (
            "Healing grants not restored",
            validation.healing_grant_withheld_count,
        ),
    ];
    let rows = counts
        .iter()
        .map(|(label, count)| html::row(&[html::cell(label), html::cell(&count.to_string())]))
        .collect::<Vec<_>>();
    let body = format!(
        r#"{breadcrumb}
{head}
{consequence}
<dl class="token-meta" style="display: grid; grid-template-columns: 160px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Archive</dt><dd class="mono">{path}</dd>
    <dt class="muted">Written by</dt><dd>NeoNexus {version}, schema v{schema}</dd>
    <dt class="muted">Exported</dt><dd>{exported}</dd>
</dl>
{table}
<ul class="muted" style="font-size: 13px;">
  <li>Every node in the archive is created or overwritten: binary path, arguments, ports, storage engine and runtime version.</li>
  <li>Plugin states and plugin installation records for those nodes are replaced (the package files on disk are not carried; each record keeps its host path), and each node's duty, wallet binding, signer-key binding, grouping labels, restart hold, version pin, inspection source, identity witness and identity watches are released and assigned again from the archive. A node this archive does not name keeps its own.</li>
  <li>Workspace settings, federation servers, runtime catalog, installed runtime records and signer profiles, wallet profiles and fast-sync snapshot records are overwritten where the archive has one; installed runtime records name binaries on disk and the files themselves are not carried. Registered NeoFS monitors are added or replaced by name, while monitors this archive does not name keep theirs; a port held by a kept monitor is refused. Automatic cache sources replace the networks the archive names and leave other networks alone, refusing a source node a kept network already uses. A snapshot record loses the cached file and verification it has here, and a wallet profile a node outside the archive still holds keeps its current identity.</li>
  <li>Journal entries already here are not duplicated; the rest are appended as history and are never delivered as live alerts.</li>
  <li>Each node's agent registration and the procedures stored for it are replaced by the archive's, with the review state they were stored with. A procedure the archive holds switched on that names a tool this build does not offer is restored proposed instead, so nothing an agent cannot run is ever switched on here. A node this archive does not name keeps its own. An autonomous-healing grant recorded in the archive is not restored: the agent comes back without the authority to restart or stop a node until an operator grants it again here. Nor are the heartbeat and agent version the archive recorded — the restored workspace has heard from no agent, so it reports none.</li>
  <li>Alert routing settings travel in the archive except the webhook URL, which is a credential and is never exported: restoring writes a blank URL here, so an enabled route needs its URL entered again before it can deliver.</li>
  <li>Not carried by an archive: chain data, logs, managed node configuration files, wallet files, plugin package files and runtime binaries; private lab memberships and their wallets; read routes and route incidents; and runtime observation history such as health samples, chain audits, consensus samples, identity reports and alert delivery records. These stay as this workspace has them.</li>
  <li>No copy of this workspace is taken first, and none of this can be undone.</li>
</ul>
<form method="post" action="/backup/import">
<input type="hidden" name="archive_path" value="{path}">
<input type="hidden" name="archive_fingerprint" value="{fingerprint}">
<input type="hidden" name="mode" value="import">
<input type="hidden" name="confirm" value="yes">
<div class="form-actions">
<button class="danger" type="submit">Overwrite this workspace</button>
<a class="btn" href="/backup">Cancel</a>
{pending}
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[("Backup", "/backup"), ("Restore", "")]),
        head = html::page_head("Restore from an archive", "Nothing has been changed yet.", ""),
        consequence = html::notice(
            "danger",
            "Confirming this overwrites this workspace with the archive below. The list is what the archive holds, not what it will change: a row already here is replaced, a row only here stays.",
        ),
        path = html::escape(path),
        fingerprint = html::escape(fingerprint),
        version = html::escape(&validation.application_version),
        schema = validation.schema_version,
        exported = crate::web::time::time_cell(Some(validation.exported_at_unix)),
        table = html::table(&["What the archive holds", "Count"], &rows),
        pending = html::pending_marker("Applying the archive…"),
    );
    Html(html::layout(
        "Restore from an archive",
        "backup",
        html::Flash::default(),
        &body,
    ))
    .into_response()
}

/// What the workspace export path holds when the backup page is opened.
///
/// is_dir() returned false both for a directory that was never created and
/// for a file sitting where the export directory belongs or a path whose
/// metadata cannot be read. The page said no archive had been generated yet
/// for all of them, though only the first means no backup has been written:
/// the other two need the operator to clear or repair the path before a
/// backup can be exported there.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ExportDirectoryState {
    /// Nothing exists at the export path yet.
    Missing,
    /// The export path is a directory.
    Directory,
    /// The export path exists and is not a directory.
    NotADirectory,
    /// The export path could not be inspected for a reason other than absence.
    Unreadable(String),
}

/// Classify the result of inspecting the workspace export path.
///
/// Takes the metadata result rather than a path so every branch - including an
/// error other than NotFound, which a test cannot reliably produce on every
/// platform - is reachable in a unit test.
fn classify_export_directory(metadata: std::io::Result<std::fs::Metadata>) -> ExportDirectoryState {
    match metadata {
        Ok(metadata) if metadata.is_dir() => ExportDirectoryState::Directory,
        Ok(_) => ExportDirectoryState::NotADirectory,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ExportDirectoryState::Missing,
        Err(error) => ExportDirectoryState::Unreadable(error.to_string()),
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/web/backup/tests.rs"]
mod tests;
