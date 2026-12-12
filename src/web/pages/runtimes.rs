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
    runtime::{RuntimeCatalogProfile, RuntimeInstallation, RuntimePackageManager, RuntimePlatform},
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
            let flash = html::Flash::ok(format!("catalog \"{}\" saved", profile.label));
            Redirect::to(&flash.redirect("/runtimes")).into_response()
        }
        // The domain states what a usable catalogue is — a source it can read, a
        // signature pair given together, a key of exactly 32 bytes. Those are
        // sentences about the combination, so they go above the form rather than
        // being guessed onto one of three controls.
        Err(error) => redraw_catalog(&state, &draft, GENERAL, &format!("{error:#}")),
    }
}

/// Remove a saved runtime catalogue profile from the workspace.
pub async fn delete_catalog(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    let flash = match state.commands.delete_runtime_catalog_profile(&id) {
        Ok(()) => {
            let message = format!("runtime catalog \"{id}\" removed");
            let _ = state.commands.record_event(crate::events::NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: crate::events::EventKind::RuntimeUpgradePolicyUpdated,
                severity: crate::events::EventSeverity::Info,
                message: message.clone(),
            });
            html::Flash::ok(message)
        }
        Err(error) => html::Flash::danger(format!("catalog not removed: {error:#}")),
    };
    Redirect::to(&flash.redirect("/runtimes")).into_response()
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
            ("Installed AMIs", installations.len().to_string()),
            ("Signature Verified", verified.to_string()),
            ("Catalogs", profiles.len().to_string()),
            (
                "On Disk Storage",
                format_bytes(
                    installations
                        .iter()
                        .map(|installation| installation.bytes)
                        .sum(),
                ),
            ),
        ]),
        callout = callout,
        jobs = job_panel(state),
        installations = installation_table(&installations),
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
        return html::note("That catalog profile no longer exists.");
    };
    let header = format!("<h2>Catalogue: {}</h2>", html::escape(&profile.label));
    let Ok(load) = RuntimePackageManager::load_release_catalog(&profile.load_request()) else {
        return format!(
            "{header}\n{}",
            html::notice(
                "danger",
                &format!(
                    "The catalogue at {} could not be read. Nothing was downloaded.",
                    profile.source
                )
            ),
        );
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
    let note = html::note(
        "The package is downloaded, its digest and signature checked, and only then copied into the workspace. A verification failure writes nothing.",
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
            html::row(&[
                html::cell(&installation.label),
                html::cell(&installation.node_type.to_string()),
                html::cell(&installation.version),
                html::cell(&installation.platform.to_string()),
                html::cell(&installation.binary_path.display().to_string()),
                html::cell(&short_hash(&installation.sha256)),
                html::raw_cell(&verification_badge(installation.signature_verified)),
                html::cell(&format_bytes(installation.bytes)),
                html::raw_cell(&time::time_cell(Some(installation.installed_at_unix))),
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
            "Signature",
            "Size",
            "Installed",
        ],
        &rows,
    )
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
                r#"<form method="post" action="/runtimes/catalog/{}/delete" data-confirm="Remove runtime catalog '{}'?" style="display:inline;"><button type="submit" class="btn small danger">Remove</button></form>"#,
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

fn verification_badge(verified: bool) -> String {
    badge(verified, "verified", "unverified")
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
