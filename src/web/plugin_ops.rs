//! Installing a plugin package from the browser.
//!
//! The operator uploads a signed-off `.zip` and the four facts that describe it
//! — which node, which plugin id, a human label, and the SHA-256 they expect the
//! archive to have. Nothing is trusted from the upload alone: the bytes are
//! streamed to a temporary file under a bounded cap, and the real verification
//! (checksum, `.zip` shape, safe extraction, atomic install) happens inside
//! `PluginPackageManager::install`, exactly as the CLI reaches it.
//!
//! A 2 GiB package must not hold a request open, so the install itself runs as a
//! [`crate::web::jobs`] job and the handler returns at once. The uploaded temp
//! file is removed once the job settles, whether it succeeded or failed.

use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

use axum::{
    extract::{Multipart, State},
    response::{IntoResponse, Redirect, Response},
};

use crate::{
    catalog::PluginId,
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    plugins::{ensure_plugin_installable, PluginPackageManager, PluginPackageManifest},
    types::{node_workspace_path, NodeConfig},
};

use super::{html, jobs::JobReporter, WebState};

/// One plugin install at a time: two concurrent unpacks into the same node's
/// `Plugins` tree could interleave writes.
pub const LANE: &str = "plugin";

/// Where uploaded packages land before they are verified. A workspace child so
/// it sits beside the database like the runtime and snapshot caches do.
const UPLOAD_DIR: &str = "plugin-uploads";

/// The workspace child that holds each node's managed working directory, the
/// same `nodes/<id>` convention the rest of the workbench uses.
const NODES_DIR: &str = "nodes";

/// The cap enforced while the upload streams in, so an oversize package is
/// refused before it is fully written rather than after. Mirrors the core
/// installer's own limit.
const MAX_PACKAGE_BYTES: u64 = crate::plugins::PLUGIN_PACKAGE_MAX_BYTES;

/// Accept an uploaded plugin package and hand the install to a background job.
///
/// The handler only ever writes the upload to a temp file and validates the
/// surrounding facts; every decision that could touch the node's tree is left to
/// `PluginPackageManager::install` inside the job.
pub async fn install_plugin(State(state): State<WebState>, multipart: Multipart) -> Response {
    receive_package(state, None, multipart).await
}

pub async fn install_from_chat(
    State(state): State<WebState>,
    headers: axum::http::HeaderMap,
    multipart: Multipart,
) -> Response {
    receive_package(state, Some(headers), multipart).await
}

async fn receive_package(
    state: WebState,
    chat: Option<axum::http::HeaderMap>,
    mut multipart: Multipart,
) -> Response {
    let upload_dir = state.workspace_child_dir(UPLOAD_DIR);
    let temp_path = upload_dir.join(format!("plugin-{}.zip", uuid::Uuid::new_v4().simple()));

    let mut node_id = String::new();
    let mut plugin_id_raw = String::new();
    let mut label = String::new();
    let mut expected_sha256 = String::new();
    let mut received_package = false;
    let mut confirmation = String::new();

    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(error) => {
                let _ = fs::remove_file(&temp_path);
                return redirect_back(
                    &node_id,
                    &html::Flash::danger(format!("failed: could not read upload: {error}")),
                );
            }
        };
        match field.name() {
            Some(name @ ("confirm" | "node_id" | "plugin_id" | "label" | "expected_sha256")) => {
                let name = name.to_owned();
                let result = read_metadata(field).await.and_then(|value| {
                    let slot = match name.as_str() {
                        "confirm" => &mut confirmation,
                        "node_id" => &mut node_id,
                        "plugin_id" => &mut plugin_id_raw,
                        "label" => &mut label,
                        _ => &mut expected_sha256,
                    };
                    anyhow::ensure!(slot.is_empty(), "duplicate upload field {name}");
                    *slot = value;
                    if name == "node_id" {
                        load_install_node(&state, &node_id)?;
                    }
                    Ok(())
                });
                if let Err(error) = result {
                    let _ = fs::remove_file(&temp_path);
                    return redirect_back(
                        &node_id,
                        &html::Flash::danger(format!("failed: {error}")),
                    );
                }
            }
            Some("package") => {
                if received_package {
                    let _ = fs::remove_file(&temp_path);
                    return redirect_back(
                        &node_id,
                        &html::Flash::danger("failed: submit exactly one plugin package"),
                    );
                }
                if let Err(error) = load_install_node(&state, &node_id) {
                    return redirect_back(
                        &node_id,
                        &html::Flash::danger(format!("failed: {error}")),
                    );
                }
                if let Err(error) = fs::create_dir_all(&upload_dir) {
                    return redirect_back(
                        &node_id,
                        &html::Flash::danger(format!("failed: could not prepare uploads: {error}")),
                    );
                }
                received_package = true;
                if let Err(error) = stream_to_file(field, &temp_path).await {
                    let _ = fs::remove_file(&temp_path);
                    return redirect_back(
                        &node_id,
                        &html::Flash::danger(format!("failed: {error}")),
                    );
                }
            }
            _ => {}
        }
    }

    let node_id = node_id.trim().to_string();
    let prepared = prepare_install(
        &state,
        &node_id,
        &plugin_id_raw,
        label,
        expected_sha256,
        received_package,
        &temp_path,
    );
    let (node, manifest) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            return redirect_back(&node_id, &html::Flash::danger(format!("failed: {error}")));
        }
    };

    if let Some(headers) = chat {
        if let Err(error) = super::pages::assistant::confirm_plugin(
            &state,
            &headers,
            &confirmation,
            &node,
            manifest.plugin_id,
        ) {
            let _ = fs::remove_file(&temp_path);
            return redirect_back(&node_id, &html::Flash::danger(format!("failed: {error}")));
        }
    }
    let node_work_dir = match node_workspace_path(state.workspace_child_dir(NODES_DIR), &node.id) {
        Ok(path) => path,
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            return redirect_back(&node_id, &html::Flash::danger(format!("failed: {error}")));
        }
    };

    let description = format!(
        "install plugin {} ({}) on {}",
        manifest.plugin_id, manifest.label, node.name
    );

    // The closure takes ownership of its own copy of the path so the job body
    // can remove the upload once it settles. Keep the original for the
    // lane-busy path, where the job never runs and must be cleaned up here.
    let job_state = state.clone();
    let closure_temp = temp_path.clone();
    match state.jobs.submit(LANE, description, move |reporter| {
        install_plugin_job(
            &job_state,
            &manifest,
            &node,
            &node_work_dir,
            &closure_temp,
            reporter,
        )
    }) {
        Ok(job) => redirect_back(
            &node_id,
            &html::Flash::ok(format!("install started: {}", job.description)),
        ),
        Err(busy) => {
            // The job never ran, so its cleanup never fires: remove the upload here.
            let _ = fs::remove_file(&temp_path);
            redirect_back(
                &node_id,
                &html::Flash::danger(format!(
                    "not started: {} is already running",
                    busy.description
                )),
            )
        }
    }
}

/// The upload body allowance covers the ZIP. Never buffer that much data
/// for a label, node id, checksum or confirmation field.
async fn read_metadata(mut field: axum::extract::multipart::Field<'_>) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = field.chunk().await? {
        anyhow::ensure!(bytes.len() + chunk.len() <= 1024, "upload field too long");
        bytes.extend_from_slice(&chunk);
    }
    let value = std::str::from_utf8(&bytes)?.trim();
    anyhow::ensure!(
        !value.is_empty() && !value.chars().any(char::is_control),
        "invalid upload field"
    );
    Ok(value.into())
}

/// Stream an uploaded field to `path`, refusing anything past the size cap
/// before the whole body is written.
async fn stream_to_file(
    mut field: axum::extract::multipart::Field<'_>,
    path: &Path,
) -> anyhow::Result<()> {
    let mut file = File::create(path)
        .map_err(|error| anyhow::anyhow!("could not open upload file: {error}"))?;
    let mut written: u64 = 0;
    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|error| anyhow::anyhow!("could not read upload: {error}"))?
    {
        written = written.saturating_add(chunk.len() as u64);
        if written > MAX_PACKAGE_BYTES {
            anyhow::bail!("plugin package exceeds the {MAX_PACKAGE_BYTES}-byte limit");
        }
        file.write_all(&chunk)
            .map_err(|error| anyhow::anyhow!("could not write upload: {error}"))?;
    }
    file.flush()
        .map_err(|error| anyhow::anyhow!("could not finish upload: {error}"))?;
    Ok(())
}

/// Validate the surrounding facts and resolve the target node. The manifest is
/// built here so the job body carries an owned, already-checked request.
fn prepare_install(
    state: &WebState,
    node_id: &str,
    plugin_id_raw: &str,
    label: String,
    expected_sha256: String,
    received_package: bool,
    temp_path: &Path,
) -> anyhow::Result<(NodeConfig, PluginPackageManifest)> {
    let node = load_install_node(state, node_id)?;
    if !received_package {
        anyhow::bail!("a .zip plugin package is required");
    }
    let plugin_id: PluginId = plugin_id_raw
        .parse()
        .map_err(|_| anyhow::anyhow!("{plugin_id_raw} is not a plugin"))?;

    let manifest = PluginPackageManifest {
        plugin_id,
        label,
        source_path: temp_path.to_path_buf(),
        expected_sha256,
    };
    Ok((node, manifest))
}

fn load_install_node(state: &WebState, node_id: &str) -> anyhow::Result<NodeConfig> {
    if node_id.is_empty() {
        anyhow::bail!(
            "a node is required before the package field; select a target node before uploading"
        );
    }
    let node = state
        .workspace
        .list_nodes()?
        .into_iter()
        .find(|node| node.id == node_id)
        .ok_or_else(|| anyhow::anyhow!("node {node_id} was not found"))?;
    ensure_plugin_installable(&node)?;
    Ok(node)
}

/// The job body: verify and install the package, persist the installation, then
/// journal it. The uploaded temp file is removed once the work settles, so a
/// failed verification leaves nothing behind either.
fn install_plugin_job(
    state: &WebState,
    manifest: &PluginPackageManifest,
    node: &NodeConfig,
    node_work_dir: &Path,
    temp_path: &Path,
    reporter: &JobReporter,
) -> Result<String, String> {
    let outcome = (|| -> anyhow::Result<String> {
        reporter.stage("re-reading the node");
        let current = load_install_node(state, &node.id)?;
        anyhow::ensure!(
            node == &current,
            "target node changed before plugin installation"
        );
        reporter.stage("writing the package into the node workspace");
        let mut upload_cleanup_warning: Option<String> = None;
        let installation = PluginPackageManager::install_guarded(
            manifest,
            node,
            node_work_dir,
            || {
                // The first re-read happened before hashing and unpacking; this
                // one runs once the new tree is staged and before it replaces
                // the plugin directory, so a node started in that window is not
                // written to.
                reporter.stage("re-checking the node before publishing");
                let current = load_install_node(state, &node.id).map_err(|error| {
                    anyhow::anyhow!(
                        "nothing was published: the node can no longer take a plugin package ({error})"
                    )
                })?;
                anyhow::ensure!(
                    node == &current,
                    "nothing was published: the target node changed while the package was being unpacked"
                );
                Ok(())
            },
            |installation| {
                // The record is written before the installer discards the
                // previous package: if this fails, the new tree is removed and
                // the previous one is put back instead of leaving files no
                // record names.
                reporter.stage("recording the installation");
                // A failed read here is not "no previous package": ignoring it
                // would leave the old uploaded archive on disk with nothing
                // naming the package it belonged to, so the install stops and
                // the previous tree is restored.
                let previous_source = state
                    .workspace
                    .list_plugin_installations(&node.id)
                    .map_err(|error| {
                        anyhow::anyhow!("the existing installation record could not be read: {error}")
                    })?
                    .into_iter()
                    .find(|row| row.plugin_id == installation.plugin_id)
                    .map(|row| row.source_path);
                state
                    .commands
                    .upsert_plugin_installation(installation)
                    .map_err(|error| {
                        anyhow::anyhow!("the installation record could not be saved: {error}")
                    })?;
                if let Some(previous_source) = previous_source {
                    if previous_source != installation.source_path {
                        upload_cleanup_warning = remove_managed_upload(state, &previous_source);
                    }
                }
                Ok(())
            },
        )
        .map_err(|error| anyhow::anyhow!("install failed: {error}"))?;
        let mut message = format!(
            "installed {} ({}) on {} — {} files; package written, not confirmed loaded. Save the required launch configuration and start the node to apply it.",
            installation.plugin_id, manifest.label, node.name, installation.installed_files
        );
        if let Some(warning) = upload_cleanup_warning {
            message.push_str(&format!(" — {warning}"));
        }
        // The install already happened; a journal failure must not be reported
        // as if the install itself had failed, but the answer has to name it.
        if let Err(error) = state.commands.record_event(NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind: EventKind::PluginInstalled,
            severity: EventSeverity::Info,
            message: message.clone(),
        }) {
            log::warn!("plugin install was not journalled: {error}");
            message.push_str(&format!(
                " — the journal entry could not be recorded: {error}"
            ));
        }
        Ok(message)
    })();
    if outcome.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    outcome.map_err(|error| error.to_string())
}

/// Remove an uploaded package archive once no record names it anymore.
///
/// A successful install keeps the archive so the recorded `source_path`
/// names a file that exists; only files directly inside this workspace's
/// upload directory are removed, leaving paths installed by CLI or restored
/// from another host untouched.
pub(super) fn remove_managed_upload(state: &WebState, source_path: &Path) -> Option<String> {
    let upload_dir = match state.workspace_child_dir(UPLOAD_DIR).canonicalize() {
        Ok(dir) => dir,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            log::warn!("plugin upload directory could not be resolved for cleanup: {error}");
            return Some(format!(
                "the previous uploaded package archive could not be cleaned up: {error}"
            ));
        }
    };
    if source_path.parent() != Some(upload_dir.as_path()) {
        return None;
    }
    match fs::remove_file(source_path) {
        Ok(()) => None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            log::warn!(
                "plugin upload archive {} could not be removed: {error}",
                source_path.display()
            );
            Some(format!(
                "the previous uploaded package archive could not be removed: {error}"
            ))
        }
    }
}

/// Send the browser back to the plugins page for the node it was working on,
/// carrying the outcome as a flash message.
fn redirect_back(node_id: &str, flash: &html::Flash) -> Response {
    Redirect::to(&flash.redirect(&format!(
        "/plugins?node={}",
        html::urlencoding_lite(node_id)
    )))
    .into_response()
}
