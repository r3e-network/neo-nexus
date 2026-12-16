//! Runtimes: the node binaries this workspace has installed, the catalogues
//! they came from, and the controlled path to install a new one.
//!
//! Browsing a catalogue is read-only. Installing is a deliberate action that
//! runs as a background job, and the page shows what would be installed —
//! version, package platform against this host's, size limit, expected digest,
//! signature posture — before the button is offered.

use axum::{
    extract::{Form, Path, Query, RawQuery, State},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;

use crate::core::{
    operations::format_bytes,
    runtime::{
        RuntimeBinaryState, RuntimeCatalogProfile, RuntimeInstallation, RuntimePackageManager,
        RuntimePlatform,
    },
};

use super::super::{
    catalog_form::{self, CatalogDraft, DEFAULT_CATALOG_MAX_BYTES},
    form_state::{self, FieldErrors, FormDraft, GENERAL},
    html,
    jobs::{Job, JobStatus},
    runtime_ops::{self, LANE},
    time, WebState,
};

#[derive(Default, Deserialize)]
pub struct RuntimeQuery {
    #[serde(default)]
    profile: String,
    #[serde(default)]
    release: String,
}

#[derive(Deserialize)]
pub struct InstallForm {
    #[serde(default)]
    profile: String,
    #[serde(default)]
    release: String,
}

pub async fn runtimes(
    State(state): State<WebState>,
    RawQuery(flash): RawQuery,
    Query(params): Query<RuntimeQuery>,
) -> Response {
    let state_for_task = state.clone();
    let body = match tokio::task::spawn_blocking(move || {
        render_body(&state_for_task, &params, None)
    })
    .await
    {
        Ok(Ok(body)) => body,
        Ok(Err(error)) => html::note(&format!("failed to load runtime inventory: {error}")),
        Err(error) => html::note(&format!("failed to render runtime inventory: {error}")),
    };
    Html(html::layout(
        "Runtimes",
        "runtimes",
        html::flash(flash.as_deref()),
        &body,
    ))
    .into_response()
}

/// The page again, with the catalogue form holding what was posted and the
/// reason it was refused.
pub(crate) fn render_with_catalog_draft(
    state: &WebState,
    draft: &CatalogDraft,
    errors: &FieldErrors,
) -> anyhow::Result<String> {
    render_body(state, &RuntimeQuery::default(), Some((draft, errors)))
}

/// Ask for an install. The work goes to a job thread and this returns at once,
/// so a slow mirror cannot time out the browser.
pub async fn install(State(state): State<WebState>, Form(form): Form<InstallForm>) -> Response {
    let engine = state.clone();
    let profile = form.profile.clone();
    let release = form.release.clone();
    let flash = match state.jobs.submit(
        LANE,
        format!(
            "install runtime {}/{}",
            or_unknown(&profile),
            or_unknown(&release)
        ),
        move |reporter| runtime_ops::install_job(engine, profile, release, reporter),
    ) {
        Ok(job) => html::Flash::ok(format!("install started: {}", job.description)),
        Err(busy) => html::Flash::danger(format!(
            "not started: {} is already running",
            busy.description
        )),
    };
    Redirect::to(&flash.redirect("/runtimes")).into_response()
}

fn or_unknown(value: &str) -> &str {
    if value.trim().is_empty() {
        "?"
    } else {
        value
    }
}

/// Register a runtime catalogue.
///
/// This is the path that did not exist. `upsert_runtime_catalog_profile` had
/// exactly one caller — the backup importer — so on a workspace that had never
/// restored a backup, `/runtimes` could only ever say "No runtime catalog
/// profiles are configured", and there was no supported way to install a first
/// node runtime through the product.
///
/// A catalogue the form cannot build comes back as the form, with every field
/// still holding what was typed. Six fields, one of them a number at the bottom:
/// a redirect meant retyping the identifier, the label and the source to fix it.
pub async fn save_catalog(
    State(state): State<WebState>,
    Form(draft): Form<CatalogDraft>,
) -> Response {
    let profile = match catalog_form::build(&draft) {
        Ok(profile) => profile,
        Err(refusal) => return redraw_catalog(&state, &draft, refusal.field, &refusal.message),
    };
    match state.commands.upsert_runtime_catalog_profile(&profile) {
        Ok(()) => {
            let mut message = format!("catalog \"{}\" saved", profile.label);
            // A catalogue is the trust anchor that decides which binaries this
            // workspace may install, so registering one has to leave a trace.
            if let Err(error) = state.commands.record_event(crate::events::NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: crate::events::EventKind::RuntimeCatalogProfileUpdated,
                severity: crate::events::EventSeverity::Info,
                message: message.clone(),
            }) {
                log::warn!("runtime catalog save was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
            let flash = html::Flash::ok(message);
            Redirect::to(&flash.redirect("/runtimes")).into_response()
        }
        // The domain states what a usable catalogue is — a source it can read, a
        // signature pair given together, a key of exactly 32 bytes. Those are
        // sentences about the combination, so they go above the form rather than
        // being guessed onto one of three controls.
        Err(error) => redraw_catalog(&state, &draft, GENERAL, &format!("{error:#}")),
    }
}

/// GET /runtimes/catalog/{id}/delete — the confirmation step.
///
/// Removing a catalogue forgets the trust anchor this workspace installs
/// runtimes from; installed files and their records stay on disk. With
/// scripting disabled a data-confirm prompt is no prompt at all, so removal
/// gets a page that states what is forgotten and what remains.
pub async fn delete_catalog_form(
    State(state): State<WebState>,
    Path(id): Path<String>,
) -> Response {
    let profiles = match state.workspace.list_runtime_catalog_profiles() {
        Ok(profiles) => profiles,
        Err(error) => {
            let flash = html::Flash::danger(format!(
                "The runtime catalogues could not be read ({error}), so {id} was not confirmed to exist and nothing was removed. Try again."
            ));
            return Redirect::to(&flash.redirect("/runtimes")).into_response();
        }
    };
    let Some(profile) = profiles.into_iter().find(|profile| profile.id == id) else {
        let flash = html::Flash::danger(format!("no runtime catalog profile with id {id}"));
        return Redirect::to(&flash.redirect("/runtimes")).into_response();
    };
    let encoded = html::urlencoding_lite(&profile.id);
    let body = format!(
        r#"{breadcrumb}
{head}
{detail}
<dl class="token-meta" style="display: grid; grid-template-columns: 110px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Label</dt>
    <dd>{label}</dd>
    <dt class="muted">Id</dt>
    <dd class="mono">{id}</dd>
    <dt class="muted">Source</dt>
    <dd class="mono">{source}</dd>
    <dt class="muted">Status</dt>
    <dd>{status}</dd>
</dl>
<form method="post" action="/runtimes/catalog/{encoded}/delete">
<div class="form-actions">
<button class="danger" type="submit">Remove catalogue</button>
<a class="btn" href="/runtimes">Cancel</a>
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[("Runtimes", "/runtimes"), ("Remove catalogue", "")]),
        head = html::page_head(
            &format!("Remove runtime catalogue {}?", profile.label),
            "This forgets the catalogue record. Installed runtime files and installation records stay on disk.",
            "",
        ),
        detail = html::notice(
            "warn",
            "After removal this workspace can no longer install runtime packages from this catalogue until it is registered again. Existing installations, upgrade holds and node bindings are not touched.",
        ),
        label = html::escape(&profile.label),
        id = html::escape(&profile.id),
        source = html::escape(&profile.source),
        status = if profile.enabled { "enabled" } else { "disabled" },
        encoded = encoded,
    );
    Html(html::layout(
        "Remove runtime catalogue",
        "runtimes",
        html::Flash::default(),
        &body,
    ))
    .into_response()
}

/// Remove a saved runtime catalogue profile from the workspace.
pub async fn delete_catalog(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    let flash = match state.commands.delete_runtime_catalog_profile(&id) {
        Ok(()) => {
            let mut message = format!("runtime catalog \"{id}\" removed");
            if let Err(error) = state.commands.record_event(crate::events::NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: crate::events::EventKind::RuntimeCatalogProfileUpdated,
                severity: crate::events::EventSeverity::Info,
                message: message.clone(),
            }) {
                log::warn!("runtime catalog removal was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
            html::Flash::ok(message)
        }
        Err(error) => html::Flash::danger(format!("catalog not removed: {error:#}")),
    };
    Redirect::to(&flash.redirect("/runtimes")).into_response()
}

/// GET /runtimes/installations/{package_id}/delete — the confirmation step.
///
/// A record is what makes a package a registered runtime: it is what an install
/// refuses to duplicate, what a new node is created against, and what releases
/// an upgrade hold. Removing one is destructive even though no file is deleted,
/// so it gets a page rather than a scripted prompt — with scripting disabled a
/// one-click button would remove it with nothing in between to read.
pub async fn delete_installation_form(
    State(state): State<WebState>,
    Path(package_id): Path<String>,
) -> Response {
    let installation = match state.workspace.list_runtime_installations() {
        Ok(list) => list
            .into_iter()
            .find(|installation| installation.package_id == package_id),
        Err(error) => {
            let flash = html::Flash::danger(format!(
                "runtime installations could not be read: {error:#}"
            ));
            return Redirect::to(&flash.redirect("/runtimes")).into_response();
        }
    };
    let Some(installation) = installation else {
        let flash = html::Flash::danger(format!("no installation record with id {package_id}"));
        return Redirect::to(&flash.redirect("/runtimes")).into_response();
    };
    let nodes = match state.workspace.list_nodes() {
        Ok(nodes) => nodes,
        Err(error) => {
            let flash = html::Flash::danger(format!("node list could not be read: {error:#}"));
            return Redirect::to(&flash.redirect("/runtimes")).into_response();
        }
    };
    let affected = nodes_using(&installation, &nodes);
    let encoded = html::urlencoding_lite(&installation.package_id);
    let detail = "Removing this record takes the package out of this workspace's list of \
                  installed runtimes. No file is deleted: the binary stays where it is, and a \
                  node that is running it keeps running. What changes is that the workspace no \
                  longer registers the package — the same release can be installed again from a \
                  catalogue, a new node can no longer be created against this package, and a \
                  node that matches it stops reading as a registered runtime, so an upgrade hold \
                  waiting on that registration cannot be released. A stopped node whose \
                  recorded version switch points at this package will also refuse to start until \
                  the release is registered again. This cannot be undone from the console; \
                  installing the release again recreates the record.";
    let disk = match installation.binary_state() {
        RuntimeBinaryState::Present => html::note(
            "The recorded binary is present on disk, and removing the record leaves it there.",
        ),
        RuntimeBinaryState::Missing => html::notice(
            "warn",
            "The recorded binary is not on disk any more, so this record describes a package this \
             host no longer has.",
        ),
        RuntimeBinaryState::NotRegularFile { directory: true } => html::notice(
            "warn",
            "The recorded binary path is a directory rather than a regular file, so this record \
             does not describe a package this host can run. Removing the record leaves that path \
             where it is.",
        ),
        RuntimeBinaryState::NotRegularFile { directory: false } => html::notice(
            "warn",
            "The recorded binary path is not a regular file, so this record does not describe a \
             package this host can run. Removing the record leaves that path where it is.",
        ),
        RuntimeBinaryState::Unreadable { error } => html::notice(
            "warn",
            &format!(
                "The recorded binary could not be inspected ({error}), so this page cannot say \
                 whether it is still on disk. Removing the record leaves whatever is at that path."
            ),
        ),
    };
    // Removing the record can do more than drop a registration: a node whose
    // current version switch points at this package can no longer resolve it,
    // and the launch check cancels the start. Say so before the removal rather
    // than after the node refuses to come up.
    let mut blocked: Vec<&crate::types::NodeConfig> = Vec::new();
    let mut unreadable = false;
    for node in &affected {
        match crate::core::runtime_change::start_would_be_refused_without(
            &state.engine_state().repository,
            node,
            &installation.package_id,
        ) {
            Ok(true) => blocked.push(*node),
            Ok(false) => {}
            Err(_) => unreadable = true,
        }
    }
    let consequence = if blocked.is_empty() && !unreadable {
        String::new()
    } else if blocked.is_empty() {
        html::notice(
            "warn",
            "The version history of the matching nodes could not be read, so this page cannot \
             say whether their next start would be refused.",
        )
    } else {
        html::notice(
            "danger",
            &format!(
                "{} node(s) will refuse to start once this record is gone: their recorded \
                 version switch can no longer be resolved to a registered package, and the \
                 launch check cancels a start it cannot resolve. Install the release again to \
                 register it before starting them.",
                blocked.len()
            ),
        )
    };
    let affected_table = if affected.is_empty() {
        html::note(
            "No node in this workspace matches this record, so no node loses its registration.",
        )
    } else {
        let rows = affected
            .iter()
            .map(|node| {
                html::row(&[
                    html::raw_cell(&format!(
                        r#"<a href="/nodes/{}">{}</a>"#,
                        html::urlencoding_lite(&node.id),
                        html::escape(&node.name),
                    )),
                    html::cell(&node.status.to_string()),
                    html::cell(&node.binary_path.display().to_string()),
                    html::cell(if blocked.iter().any(|b| b.id == node.id) {
                        "refused until the release is registered again"
                    } else {
                        "unaffected"
                    }),
                ])
            })
            .collect::<Vec<_>>();
        format!(
            "{}{}",
            html::notice(
                "warn",
                &format!(
                    "{} node(s) match this record and stop reading as registered runtimes.",
                    affected.len()
                ),
            ),
            html::table(&["Node", "Status", "Binary", "Next start"], &rows),
        )
    };
    let body = format!(
        r#"{breadcrumb}
{head}
{detail}
{disk}
<dl class="token-meta" style="display: grid; grid-template-columns: 160px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Package id</dt>
    <dd class="mono">{package}</dd>
    <dt class="muted">Label</dt>
    <dd>{label}</dd>
    <dt class="muted">Runtime</dt>
    <dd>{runtime} {version} ({platform})</dd>
    <dt class="muted">Binary</dt>
    <dd class="mono">{binary}</dd>
    <dt class="muted">SHA-256</dt>
    <dd class="mono">{digest}</dd>
    <dt class="muted">Recorded size</dt>
    <dd>{size}</dd>
    <dt class="muted">Installed</dt>
    <dd>{installed}</dd>
</dl>
{affected}
{consequence}
<form method="post" action="/runtimes/installations/{encoded}/delete">
<div class="form-actions">
<button class="danger" type="submit">Remove this record</button>
<a class="btn" href="/runtimes">Cancel</a>
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[
            ("NeoNexus", "/"),
            ("Runtimes", "/runtimes"),
            ("Remove record", ""),
        ]),
        head = html::page_head(
            &format!(
                "Remove {} {}?",
                installation.node_type, installation.version
            ),
            "This forgets the installation record. The files stay on disk.",
            "",
        ),
        detail = html::notice("danger", detail),
        disk = disk,
        package = html::escape(&installation.package_id),
        label = html::escape(&installation.label),
        runtime = html::escape(&installation.node_type.to_string()),
        version = html::escape(&installation.version),
        platform = html::escape(&installation.platform.to_string()),
        binary = html::escape(&installation.binary_path.display().to_string()),
        digest = html::escape(&installation.sha256),
        size = format_bytes(installation.bytes),
        installed = time::time_cell(Some(installation.installed_at_unix)),
        affected = affected_table,
        consequence = consequence,
        encoded = encoded,
    );
    Html(html::layout(
        "Remove installation record",
        "runtimes",
        html::Flash::default(),
        &body,
    ))
    .into_response()
}

/// POST /runtimes/installations/{package_id}/delete — forget the record.
pub async fn delete_installation(
    State(state): State<WebState>,
    Path(package_id): Path<String>,
) -> Response {
    // An install job writes its record when it finishes, so removing one while
    // the lane is busy would race that write and leave a record the operator
    // was just told was gone.
    if let Some(job) = running_runtime_job(&state) {
        let flash = html::Flash::danger(format!(
            "not removed: {} is still running. Wait for it to finish.",
            job.description
        ));
        return Redirect::to(&flash.redirect("/runtimes")).into_response();
    }
    let flash = match state.commands.delete_runtime_installation(&package_id) {
        Ok(0) => html::Flash::danger(format!("no installation record with id {package_id}")),
        Ok(_) => {
            let mut message =
                format!("installation record {package_id} removed; the files stay on disk");
            if let Err(error) = state.commands.record_event(crate::events::NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: crate::events::EventKind::RuntimeInstallationRemoved,
                severity: crate::events::EventSeverity::Info,
                message: message.clone(),
            }) {
                log::warn!("runtime installation removal was not journalled: {error}");
                message.push_str(&format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
            html::Flash::ok(message)
        }
        Err(error) => html::Flash::danger(format!("installation record not removed: {error:#}")),
    };
    Redirect::to(&flash.redirect("/runtimes")).into_response()
}

/// The nodes this record registers a runtime for.
///
/// The same rule the runtime-change ledger applies: the node's client, version
/// and binary path must all match the record, and the record must be for this
/// host. Anything else was never registered by this record.
fn nodes_using<'a>(
    installation: &RuntimeInstallation,
    nodes: &'a [crate::types::NodeConfig],
) -> Vec<&'a crate::types::NodeConfig> {
    if installation.platform != RuntimePlatform::current() {
        return Vec::new();
    }
    nodes
        .iter()
        .filter(|node| {
            node.node_type == installation.node_type
                && node.binary_path == installation.binary_path
                && node.runtime_version == installation.version
        })
        .collect()
}

/// The page again, with the catalogue form as posted and the reason it was
/// refused.
fn redraw_catalog(
    state: &WebState,
    draft: &CatalogDraft,
    field: &'static str,
    message: &str,
) -> Response {
    let mut errors = FieldErrors::new();
    errors.insert(field, message.to_string());
    match render_with_catalog_draft(state, draft, &errors) {
        Ok(body) => Html(html::layout(
            "Runtimes",
            "runtimes",
            html::Flash::default(),
            &body,
        ))
        .into_response(),
        // Redrawing reads the inventory and the job list again. If that read
        // fails too the input cannot be kept, so say both things at once.
        Err(error) => {
            let flash = html::Flash::danger(format!(
                "catalog not saved: {message} — and the page could not be redrawn ({error}), so \
                 the form was lost"
            ));
            Redirect::to(&flash.redirect("/runtimes")).into_response()
        }
    }
}

fn catalog_form(refused: Option<(&CatalogDraft, &FieldErrors)>) -> String {
    let (values, errors) = match refused {
        Some((values, errors)) => (Some(values), Some(errors)),
        None => (None, None),
    };
    let value = |field: &str| values.map_or("", |draft| draft.value(field));
    let error = |field: &str| errors.and_then(|errors| form_state::error_for(errors, field));
    let summary = match errors {
        Some(errors) if !errors.is_empty() => format!(
            "{}{}",
            form_state::banner(errors),
            html::note(
                "Nothing was saved. The catalogues above are unchanged; the form holds what you \
                 typed and what it would not accept."
            ),
        ),
        _ => String::new(),
    };
    format!(
        r#"<h2>Add a runtime catalogue</h2>
<p class="muted">A catalogue lists the releases this workspace may install. Point it at a manifest you trust; supply a signature source and its ed25519 public key to have releases verified before install.</p>
{summary}
<form class="filters" method="post" action="/runtimes/catalog">
{id}
{label}
{source}
{signature}
{key}
{max_bytes}
<button type="submit">Save catalogue</button>
</form>"#,
        summary = summary,
        id = html::TextField {
            label: "Identifier",
            name: catalog_form::CATALOG_ID,
            value: value(catalog_form::CATALOG_ID),
            placeholder: Some("neo-official"),
            monospace: true,
            required: true,
            error: error(catalog_form::CATALOG_ID),
            ..html::TextField::default()
        }
        .render(),
        label = html::TextField {
            label: "Label",
            name: catalog_form::CATALOG_LABEL,
            value: value(catalog_form::CATALOG_LABEL),
            required: true,
            error: error(catalog_form::CATALOG_LABEL),
            ..html::TextField::default()
        }
        .render(),
        source = html::TextField {
            label: "Catalogue source",
            name: catalog_form::CATALOG_SOURCE,
            value: value(catalog_form::CATALOG_SOURCE),
            placeholder: Some("https://… or a path in this workspace"),
            monospace: true,
            full_width: true,
            error: error(catalog_form::CATALOG_SOURCE),
            ..html::TextField::default()
        }
        .render(),
        signature = html::TextField {
            label: "Signature source",
            name: catalog_form::CATALOG_SIGNATURE_SOURCE,
            value: value(catalog_form::CATALOG_SIGNATURE_SOURCE),
            help: Some("Optional. Without it, releases install unverified."),
            monospace: true,
            error: error(catalog_form::CATALOG_SIGNATURE_SOURCE),
            ..html::TextField::default()
        }
        .render(),
        key = html::TextField {
            label: "Ed25519 public key",
            name: catalog_form::CATALOG_PUBLIC_KEY,
            value: value(catalog_form::CATALOG_PUBLIC_KEY),
            help: Some("Optional. Required to check the signature."),
            monospace: true,
            error: error(catalog_form::CATALOG_PUBLIC_KEY),
            ..html::TextField::default()
        }
        .render(),
        max_bytes = html::TextField {
            label: "Size limit (bytes)",
            name: catalog_form::CATALOG_MAX_BYTES,
            value: value(catalog_form::CATALOG_MAX_BYTES),
            placeholder: Some(&DEFAULT_CATALOG_MAX_BYTES.to_string()),
            help: Some("Leave blank for the default."),
            // A limit of zero would refuse every catalogue; the domain
            // rejects it. Blank means the default limit.
            input_type: html::TextInputType::Number,
            min: Some("1"),
            step: Some("1"),
            error: error(catalog_form::CATALOG_MAX_BYTES),
            ..html::TextField::default()
        }
        .render(),
    )
}

fn render_body(
    state: &WebState,
    params: &RuntimeQuery,
    refused: Option<(&CatalogDraft, &FieldErrors)>,
) -> anyhow::Result<String> {
    let installations = state.workspace.list_runtime_installations()?;
    let profiles = state.workspace.list_runtime_catalog_profiles()?;
    let verified = installations
        .iter()
        .filter(|installation| installation.signature_verified)
        .count();
    // A record says what was installed; the disk says whether it still is. The
    // tiles and the table report the second, because "Installed AMIs 2" over a
    // binary that was deleted by hand tells the operator something this host
    // does not agree with.
    let states: Vec<RuntimeBinaryState> = installations
        .iter()
        .map(RuntimeInstallation::binary_state)
        .collect();
    let present = states.iter().filter(|state| state.is_present()).count();
    let missing = states.iter().filter(|state| state.is_missing()).count();
    let unconfirmed = installations.len() - present - missing;
    let present_bytes: u64 = installations
        .iter()
        .zip(&states)
        .filter(|(_, state)| state.is_present())
        .map(|(installation, _)| installation.bytes)
        .sum();
    // The runtime lane serialises fetch and install together, so one running
    // job means every install/download control on this page must wait.
    let busy_job = running_runtime_job(state);
    let callout = busy_job.as_ref().map_or_else(String::new, |job| {
        html::loading_callout(&format!(
            "{} is in progress. Install and download controls are disabled until it finishes.",
            job.description
        ))
    });
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("Runtimes", "")]);
    let head = html::page_head(
        "AMIs & Node Runtime Catalogs",
        "Verified blockchain client binary packages, cryptographic digest attestation, and staged release downloads.",
        r#"<a class="btn" href="/nodes/new">+ Launch Instance</a>"#,
    );
    Ok(format!(
        r#"{breadcrumb}
{head}
{tiles}
{callout}
{jobs}
<div class="section-head" style="margin-top: 20px;">
    <h2>Installed Binary AMIs</h2>
    <span class="muted" style="font-size: 12px;">Local cached and verified executable runtimes</span>
</div>
{installations}
{missing}
<div class="section-head" style="margin-top: 20px;">
    <h2>Catalogues</h2>
    <span class="muted" style="font-size: 12px;">Where this workspace may install runtimes from</span>
</div>
{profiles}
{catalog_form}
{staged}"#,
        breadcrumb = breadcrumb,
        head = head,
        tiles = html::cards(&[
            ("Installed AMIs", present.to_string()),
            ("Signature Verified", verified.to_string()),
            ("Catalogs", profiles.len().to_string()),
            ("On Disk Storage", format_bytes(present_bytes)),
        ]),
        callout = callout,
        jobs = job_panel(state),
        installations = installation_table(&installations),
        missing = missing_notice(missing, unconfirmed),
        profiles = profile_table(&profiles),
        catalog_form = catalog_form(refused),
        staged = catalogue_section(state, params, &profiles, busy_job.is_some()),
    ))
}

/// What the job is doing right now, or where it ended up.
///
/// A running job with a stage is doing something the operator can watch; a
/// finished one has a result. A running job with no stage is a job that has
/// not reported yet, and saying so is better than an empty cell.
fn progress_text(job: &Job) -> String {
    match (&job.progress, &job.status) {
        (Some(progress), _) => progress.summary(),
        (None, JobStatus::Running) => "starting".to_string(),
        _ => String::new(),
    }
}

/// The runtime-lane job that is running right now, if any. Its description is
/// what the loading callout names, and its presence is what disables the
/// install control at render time.
fn running_runtime_job(state: &WebState) -> Option<Job> {
    state
        .jobs
        .recent()
        .into_iter()
        .find(|job| job.lane == LANE && job.status == JobStatus::Running)
}

/// What is running now, and what the last few attempts produced.
fn job_panel(state: &WebState) -> String {
    let recent = state.jobs.recent();
    if recent.is_empty() {
        return String::new();
    }
    let running = recent
        .iter()
        .filter(|job| job.status == JobStatus::Running)
        .count();
    let rows = recent
        .iter()
        .take(5)
        .map(|job| {
            html::row(&[
                html::raw_cell(&status_badge(&job.status)),
                html::cell(&job.description),
                html::cell(&progress_text(job)),
                html::cell(&job.detail),
                html::raw_cell(&time::time_cell(Some(job.started_at_unix))),
            ])
        })
        .collect::<Vec<_>>();
    let banner = if running > 0 {
        html::notice(
            "warn",
            &format!(
                "{running} job(s) running. Refresh status when you are ready; the page will not move your focus automatically."
            ),
        )
    } else {
        String::new()
    };
    let table = html::table(&["State", "Work", "Progress", "Result", "Started"], &rows);
    let refresh = if running > 0 {
        r#"<a class="btn small" href="/runtimes">Refresh status</a>"#
    } else {
        ""
    };
    format!(
        "<div class=\"section-head\"><h2>Background work</h2>{refresh}</div>\n{banner}\n{table}"
    )
}

fn status_badge(status: &JobStatus) -> String {
    let class = match status {
        JobStatus::Running => "badge starting",
        JobStatus::Succeeded => "badge running",
        JobStatus::Failed => "badge error",
    };
    format!(
        r#"<span class="{class}">{}</span>"#,
        html::escape(status.label())
    )
}

/// The catalogue for the chosen profile, and the review step for a release.
fn catalogue_section(
    state: &WebState,
    params: &RuntimeQuery,
    profiles: &[RuntimeCatalogProfile],
    busy: bool,
) -> String {
    let profile_id = params.profile.trim();
    if profile_id.is_empty() {
        return browse_prompt(profiles);
    }
    let Some(profile) = profiles.iter().find(|profile| profile.id == profile_id) else {
        let registered = if profiles.is_empty() {
            "No catalog profiles are registered in this workspace".to_string()
        } else {
            format!(
                "Registered profiles are: {}",
                profiles
                    .iter()
                    .map(|profile| profile.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        return html::notice(
            "warn",
            &format!(
                "The catalog profile '{profile_id}' is not registered in this workspace, so no catalogue is shown. {registered}."
            ),
        );
    };
    let header = format!("<h2>Catalogue: {}</h2>", html::escape(&profile.label));
    // A catalogue that could not be read has a cause — a refused signature, an
    // unreachable source, a file that is not JSON — and the operator cannot
    // tell which from a bare "could not be read".
    let load = match RuntimePackageManager::load_release_catalog(&profile.load_request()) {
        Ok(load) => load,
        Err(error) => {
            return format!(
                "{header}\n{}",
                html::notice(
                    "danger",
                    &format!(
                        "The catalogue at {} could not be read, so nothing was downloaded: {}",
                        profile.source,
                        crate::redaction::redact_sensitive_text(&format!("{error:#}"))
                    )
                ),
            );
        }
    };
    let platform = RuntimePlatform::current();
    let compatible = load.catalog.compatible_releases(&platform);
    if compatible.is_empty() {
        return format!(
            "{header}\n{}",
            html::empty_state(
                "No compatible releases",
                &format!(
                    "No release in this catalogue is built for {platform}. Choose a catalogue that \
                     publishes {platform} builds."
                ),
                r#"<a class="btn" href="/runtimes">Choose another catalogue</a>"#,
            )
        );
    }
    let rows = compatible
        .iter()
        .map(|release| {
            let href = format!(
                "/runtimes?profile={}&release={}",
                html::urlencoding_lite(&profile.id),
                html::urlencoding_lite(&release.id)
            );
            html::row(&[
                html::raw_cell(&format!(
                    r#"<a href="{href}">{}</a>"#,
                    html::escape(&release.label)
                )),
                html::cell(&release.node_type.to_string()),
                html::cell(&release.version),
                html::cell(&release.platform.to_string()),
                html::cell(&format_bytes(release.max_bytes)),
            ])
        })
        .collect::<Vec<_>>();
    let list = html::table(
        &["Release", "Runtime", "Version", "Platform", "Size limit"],
        &rows,
    );
    let review = if params.release.trim().is_empty() {
        String::new()
    } else {
        match runtime_ops::stage(state, profile_id, params.release.trim()) {
            Ok(staged) => review_panel(&staged, &profile.id, busy),
            Err(error) => html::notice("danger", &error.to_string()),
        }
    };
    format!("{header}\n{list}\n{review}")
}

/// With no profile chosen, offer the enabled ones. Browsing is a deliberate
/// click because it reaches out to the profile's source.
fn browse_prompt(profiles: &[RuntimeCatalogProfile]) -> String {
    let links = profiles
        .iter()
        .filter(|profile| profile.enabled)
        .map(|profile| {
            format!(
                r#"<a class="btn" href="/runtimes?profile={}">Browse {}</a>"#,
                html::urlencoding_lite(&profile.id),
                html::escape(&profile.label)
            )
        })
        .collect::<Vec<_>>();
    if links.is_empty() {
        return String::new();
    }
    format!(
        "<h2>Catalogue</h2>\n{}\n<div class=\"actions\">{}</div>",
        html::note("Reading a catalogue fetches it from its configured source. Nothing is written to this host."),
        links.join("")
    )
}

/// The review step: what would be installed, and the only place the button is.
/// While the runtime lane is busy the button is rendered disabled so a second
/// install cannot be posted before the running job settles.
fn review_panel(staged: &runtime_ops::Staged, profile_id: &str, busy: bool) -> String {
    let rows = runtime_ops::review_lines(staged)
        .iter()
        .map(|(label, value)| html::row(&[html::cell(label), html::cell(value)]))
        .collect::<Vec<_>>();
    let facts = html::table(&["Setting", "Value"], &rows);
    if !staged.fits_this_host() {
        let notice = html::notice(
            "danger",
            "This release is not built for this host, so it cannot be installed from here.",
        );
        return format!("<h2>Review</h2>\n{facts}\n{notice}");
    }
    let label = format!(
        "Install {} {}",
        staged.release.node_type, staged.release.version
    );
    let control = if busy {
        // No live form while a job runs: a disabled button cannot submit, which
        // keeps the one-job-per-lane rule from being reached by a second click.
        format!(
            r#"<button type="submit" disabled data-busy="true">{}</button>"#,
            html::escape(&label)
        )
    } else {
        html::control_form(
            "/runtimes/install",
            &[("profile", profile_id), ("release", &staged.release.id)],
            &label,
        )
    };
    // The signature line used to promise a check that no install path could
    // perform. It now names what is actually checked, and says that the
    // signature check happens only for an entry that publishes one.
    let note = html::note(
        "The package is downloaded and its digest checked against the catalogue. When the entry publishes a detached signature, that signature is downloaded too and verified against the catalogue key. Only then is the package copied into the workspace. A verification failure writes nothing.",
    );
    format!("<h2>Review</h2>\n{facts}\n<div class=\"actions\">{control}</div>\n{note}")
}

fn installation_table(installations: &[RuntimeInstallation]) -> String {
    if installations.is_empty() {
        return html::empty_state(
            "No runtimes installed",
            "No runtime binary has been installed into this workspace yet. Install one from a \
             catalogue below.",
            "",
        );
    }
    let rows = installations
        .iter()
        .map(|installation| {
            let state = installation.binary_state();
            let remove = format!(
                r#"<a class="btn small danger" href="/runtimes/installations/{}/delete">Remove</a>"#,
                html::urlencoding_lite(&installation.package_id),
            );
            html::row(&[
                html::cell(&installation.label),
                html::cell(&installation.node_type.to_string()),
                html::cell(&installation.version),
                html::cell(&installation.platform.to_string()),
                html::cell(&installation.binary_path.display().to_string()),
                html::cell(&short_hash(&installation.sha256)),
                html::raw_cell(&verification_badge(installation.signature_verified)),
                html::raw_cell(&disk_badge(&state)),
                html::cell(&format_bytes(installation.bytes)),
                html::raw_cell(&time::time_cell(Some(installation.installed_at_unix))),
                html::raw_cell(&remove),
            ])
        })
        .collect::<Vec<_>>();
    html::table(
        &[
            "Label",
            "Runtime",
            "Version",
            "Platform",
            "Binary",
            "SHA-256",
            "Package signature",
            "On disk",
            "Recorded size",
            "Installed",
            "Actions",
        ],
        &rows,
    )
}

/// Whether the binary this record names is still where the record says it is.
///
/// The record is written once, at install time, and nothing re-checks it. A
/// directory removed by hand leaves a row that reads as an installed runtime
/// over a package this host no longer has.
fn disk_badge(state: &RuntimeBinaryState) -> String {
    let class = if state.is_present() {
        "badge running"
    } else {
        "badge error"
    };
    format!(
        r#"<span class="{class}">{}</span>"#,
        html::escape(&state.label())
    )
}

/// Records whose binary is gone or could not be confirmed are stated rather
/// than counted as installed.
fn missing_notice(missing: usize, unconfirmed: usize) -> String {
    let mut notices = Vec::new();
    if missing > 0 {
        notices.push(html::notice(
            "warn",
            &format!(
                "{missing} recorded installation(s) no longer have their binary at the path \
                 recorded for them. The counts above count what is on disk; remove the record \
                 when the package is gone for good."
            ),
        ));
    }
    if unconfirmed > 0 {
        notices.push(html::notice(
            "warn",
            &format!(
                "{unconfirmed} recorded installation(s) could not be confirmed on disk: the \
                 recorded path is not a regular file or could not be inspected. The counts above \
                 include only binaries confirmed on disk, and removing a record leaves that path \
                 untouched."
            ),
        ));
    }
    notices.concat()
}

fn profile_table(profiles: &[RuntimeCatalogProfile]) -> String {
    if profiles.is_empty() {
        return html::empty_state(
            "No runtime catalogues configured",
            "Register a runtime catalogue to give this workspace somewhere to install runtimes \
             from.",
            "",
        );
    }
    let rows = profiles
        .iter()
        .map(|profile| {
            let remove = format!(
                r#"<a class="btn small danger" href="/runtimes/catalog/{}/delete" title="Remove runtime catalog {}">Remove</a>"#,
                html::urlencoding_lite(&profile.id),
                html::escape(&profile.label),
            );
            html::row(&[
                html::cell(&profile.label),
                html::cell(&profile.id),
                html::cell(&profile.source),
                html::raw_cell(&enabled_badge(profile.enabled)),
                html::cell(profile.last_signature_verified.map_or("never", |verified| {
                    if verified {
                        "yes"
                    } else {
                        "failed"
                    }
                })),
                html::raw_cell(&time::time_cell(profile.last_loaded_at_unix)),
                html::cell(&profile.last_bytes.map_or("—".to_string(), format_bytes)),
                html::raw_cell(&remove),
            ])
        })
        .collect::<Vec<_>>();
    html::table(
        &[
            "Label",
            "Id",
            "Source",
            "Status",
            "Signature",
            "Last loaded",
            "Last size",
            "Actions",
        ],
        &rows,
    )
}

/// What the installation record actually holds: whether a detached signature
/// was fetched and verified for this package. `false` covers both a failed
/// check and an entry that published none, so the label says the check did
/// not happen rather than implying a signature was rejected.
fn verification_badge(verified: bool) -> String {
    badge(verified, "verified", "not checked")
}

fn enabled_badge(enabled: bool) -> String {
    badge(enabled, "enabled", "disabled")
}

fn badge(good: bool, good_label: &str, bad_label: &str) -> String {
    let (class, label) = if good {
        ("badge running", good_label)
    } else {
        ("badge stopped", bad_label)
    };
    format!(r#"<span class="{class}">{label}</span>"#)
}

/// A full digest is noise in a table; the prefix is enough to compare two rows,
/// and the complete value stays on disk in the installation manifest.
fn short_hash(digest: &str) -> String {
    let head = digest.chars().take(12).collect::<String>();
    if digest.chars().count() > head.chars().count() {
        format!("{head}…")
    } else {
        head
    }
}
