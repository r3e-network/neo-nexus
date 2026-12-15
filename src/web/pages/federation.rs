//! Federation: the peer NeoNexus deployments this workspace watches, and the
//! last probe recorded for each. The page reads the stored probe history rather
//! than reaching out on a page load — a browser refresh must not become a
//! traffic event against someone else's fleet.

use axum::{
    extract::{Path, Query, RawQuery, State},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;

use crate::core::operations::{
    filter_remote_server_profiles, RemoteProbeStatus, RemoteServerProfile,
    RemoteServerProfileFilter,
};

use super::super::{html, time, WebState};

const PROBE_WINDOW: usize = 12;

#[derive(Default, Deserialize)]
pub struct FederationQuery {
    #[serde(default)]
    enabled: String,
    #[serde(default)]
    q: String,
}

pub async fn federation(
    State(state): State<WebState>,
    RawQuery(flash): RawQuery,
    Query(params): Query<FederationQuery>,
) -> Response {
    let body = match render_body(&state, &params) {
        Ok(body) => body,
        Err(error) => html::note(&format!("failed to load federation profiles: {error}")),
    };
    Html(html::layout(
        "Federation",
        "federation",
        html::flash(flash.as_deref()),
        &body,
    ))
    .into_response()
}

fn render_body(state: &WebState, params: &FederationQuery) -> anyhow::Result<String> {
    let profiles = state.workspace.list_remote_servers()?;
    // The stored record is history: it stops being a statement about the peer
    // the moment the peer is switched off, its URL changes, the monitor stops,
    // or it simply ages out. Reading it as the peer's status would call a host
    // nobody is polling "healthy".
    let policy = state
        .workspace
        .load_remote_federation_monitor_policy()?
        .normalized();
    let now_unix = time::now_unix();
    let latest_probes = state.workspace.latest_remote_server_probes_by_id()?;
    let mut readings = std::collections::HashMap::with_capacity(profiles.len());
    for profile in &profiles {
        let record = latest_probes.get(&profile.id).cloned();
        readings.insert(
            profile.id.clone(),
            read_probe(profile, record, policy, now_unix),
        );
    }
    let requested_enabled = params.enabled.trim();
    let wanted_enabled = tri_state(requested_enabled);
    let enabled_problem = if !requested_enabled.is_empty() && wanted_enabled.is_none() {
        html::notice(
            "warn",
            &format!(
                "The federation enabled filter '{requested_enabled}' is not one this build knows (yes/true for enabled, no/false for disabled), so no server is listed."
            ),
        )
    } else {
        String::new()
    };
    let visible = if enabled_problem.is_empty() {
        filter_remote_server_profiles(
            &profiles,
            &RemoteServerProfileFilter::new(wanted_enabled, params.q.trim()),
        )
    } else {
        Vec::new()
    };
    Ok(format!(
        r#"<h1>Federation</h1>
{monitor_note}
{enabled_problem}
{tiles}
{filters}
{table}
{add_form}"#,
        add_form = add_form(),
        enabled_problem = enabled_problem,
        monitor_note = if policy.enabled {
            String::new()
        } else {
            html::notice(
                "warn",
                "The federation monitor is off, so no peer is being polled. What is shown \
                 below is the last thing recorded for each peer, not its state now.",
            )
        },
        tiles = html::cards(&[
            ("Servers", profiles.len().to_string()),
            (
                "Enabled",
                profiles
                    .iter()
                    .filter(|profile| profile.enabled)
                    .count()
                    .to_string(),
            ),
            (
                "Healthy",
                count_current(&readings, RemoteProbeStatus::Healthy)
            ),
            (
                "Unreachable",
                count_current(&readings, RemoteProbeStatus::Unreachable),
            ),
            // A peer with no record at all is not a stale reading, it is
            // the absence of one: counting it under "Not current" put a
            // server nobody had ever polled next to a server whose last
            // answer had aged out.
            (
                "Not current",
                readings
                    .values()
                    .filter(|reading| reading.not_current.is_some())
                    .count()
                    .to_string(),
            ),
            (
                "Never probed",
                readings
                    .values()
                    .filter(|reading| reading.record.is_none())
                    .count()
                    .to_string(),
            ),
        ]),
        filters = html::typed_filter_form(
            "/federation",
            &[],
            &[
                html::FilterControl::Select {
                    // This filters the profile switch, not the probe
                    // status the column beside it shows.
                    label: "Enabled",
                    name: "enabled",
                    selected: &params.enabled,
                    options: &[("", "All servers"), ("yes", "Enabled"), ("no", "Disabled")],
                },
                html::FilterControl::Search {
                    label: "Search",
                    name: "q",
                    value: &params.q,
                    placeholder: "Server, URL, or profile",
                },
            ],
        ),
        table = profile_table(&profiles, &visible, &readings),
    ))
}

/// A peer's newest stored probe, and whether it still describes the peer.
struct ProbeReading {
    record: Option<crate::federation::RemoteServerProbeRecord>,
    /// Set when the record is not a statement about the peer as configured now.
    not_current: Option<&'static str>,
}

impl ProbeReading {
    fn is_current(&self) -> bool {
        self.record.is_some() && self.not_current.is_none()
    }
}

/// Why the stored record cannot stand in for the peer's state.
fn read_probe(
    profile: &RemoteServerProfile,
    record: Option<crate::federation::RemoteServerProbeRecord>,
    policy: crate::federation::RemoteFederationMonitorPolicy,
    now_unix: u64,
) -> ProbeReading {
    let Some(record) = record else {
        return ProbeReading {
            record: None,
            not_current: None,
        };
    };
    // Three intervals: one missed probe is jitter, three is nobody polling.
    let not_current = policy.probe_freshness_reason(profile, &record, now_unix);
    ProbeReading {
        record: Some(record),
        not_current,
    }
}

fn count_current(
    readings: &std::collections::HashMap<String, ProbeReading>,
    wanted: RemoteProbeStatus,
) -> String {
    readings
        .values()
        .filter(|reading| reading.is_current())
        .filter(|reading| {
            reading
                .record
                .as_ref()
                .is_some_and(|record| record.status == wanted)
        })
        .count()
        .to_string()
}

fn reason_badge(reason: &str) -> String {
    format!(
        r#"<span class="badge stopped">{}</span>"#,
        html::escape(reason)
    )
}

fn profile_table(
    profiles: &[RemoteServerProfile],
    visible: &[RemoteServerProfile],
    readings: &std::collections::HashMap<String, ProbeReading>,
) -> String {
    if visible.is_empty() {
        if profiles.is_empty() {
            return html::empty_state(
                "No federation servers",
                "A federation server is another NeoNexus workspace whose fleet summary this one \
                 polls. Add its base URL below.",
                "",
            );
        }
        // A filter that matched nothing is not an unconfigured workspace.
        return html::empty_state(
            "No federation server matches these filters",
            "Federation servers are configured in this workspace, but none match the filters \
             above. Clear the filters to see them.",
            r#"<a class="btn" href="/federation">Clear the filters</a>"#,
        );
    }
    let rows = visible
        .iter()
        .map(|profile| {
            let reading = readings.get(&profile.id);
            let record = reading.and_then(|reading| reading.record.as_ref());
            let not_current = reading.and_then(|reading| reading.not_current);
            let enc_id = html::urlencoding_lite(&profile.id);
            // A record that no longer describes the peer keeps its own status
            // badge - it is still what was recorded - but carries a second badge
            // saying why it cannot be read as the peer's state now.
            let status = match (not_current, record) {
                (Some(reason), Some(record)) => {
                    format!("{} {}", status_badge(record.status), reason_badge(reason))
                }
                (Some(reason), None) => reason_badge(reason),
                (None, Some(record)) => status_badge(record.status),
                (None, None) => html::status_badge("Unknown"),
            };
            let message = match (not_current, record) {
                (Some(reason), Some(record)) => format!(
                    "Not current ({reason}). Last recorded message: {}",
                    record.message
                ),
                (_, Some(record)) => record.message.clone(),
                (_, None) => String::new(),
            };
            html::row(&[
                html::cell(&profile.name),
                html::cell(&profile.base_url),
                html::raw_cell(&enabled_badge(profile.enabled)),
                html::raw_cell(&status),
                html::raw_cell(&time::time_cell(record.map(|record| record.checked_at_unix))),
                html::cell(
                    &record
                        .and_then(|record| record.total_nodes)
                        .map(|nodes| nodes.to_string())
                        .unwrap_or_else(|| "—".to_string()),
                ),
                html::cell(
                    &record
                        .and_then(|record| record.running_nodes)
                        .map(|nodes| nodes.to_string())
                        .unwrap_or_else(|| "—".to_string()),
                ),
                html::cell(&message),
                html::raw_cell(&toggle_form(profile)),
                html::raw_cell(&format!(
                    r#"<a class="btn small" href="/federation/{id}/edit">Edit</a> <a class="btn small" href="/federation/{id}/probes">History</a> <a class="btn small danger" href="/federation/{id}/delete" title="Remove this server and its probe history">Remove</a>"#,
                    id = enc_id
                )),
            ])
        })
        .collect::<Vec<_>>();
    // The headers used to read "Status" over the profile's enabled badge and
    // "Last probe" over the probe's own status, so two columns were labelled
    // with something they do not contain and the enabled state had no header
    // at all. They now name the cells in order.
    html::table(
        &[
            "Server",
            "Base URL",
            "Enabled",
            "Probe status",
            "Checked",
            "Nodes",
            "Running",
            "Message",
            "Control",
            "Actions",
        ],
        &rows,
    )
}

/// The form that was missing.
///
/// Every neighbouring entity in this console has an in-page create form; this
/// page had a list, a toggle, and a sentence telling the operator to use the
/// Rust API.
fn add_form() -> String {
    r#"<div class="panel" style="margin-top: 18px; padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
  <h3 style="margin-top: 0;">Add a federation server</h3>
  <p class="muted" style="font-size: 12px;">
    Another NeoNexus workspace whose fleet summary this one polls. It publishes counts only —
    node names, heights and peers stay behind its own session.
  </p>
  <form method="post" action="/federation/new" class="filters">
    <label class="field"><span>Name</span><input name="name" placeholder="frankfurt" required></label>
    <label class="field"><span>Base URL</span><input name="base_url" placeholder="https://neonexus.example.com" required></label>
    <label class="field"><span>Description</span><input name="description" placeholder="optional"></label>
    <label class="field"><span>Poll it</span><input type="checkbox" name="enabled" value="on" checked></label>
    <button type="submit">Add</button>
  </form>
</div>"#
    .to_string()
}

/// The edit form for one federation server.
///
/// The route that saves it — `POST /federation/{id}` — existed and was
/// complete, but nothing in this console ever pointed at it: an operator
/// could add a peer and then not change a single thing about it. The form
/// reuses the same fields as the add form so the two cannot drift apart.
fn edit_form(profile: &RemoteServerProfile) -> String {
    format!(
        r#"<div class="panel" style="margin-top: 18px; padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
  <h3 style="margin-top: 0;">Edit {name}</h3>
  <form method="post" action="/federation/{id}" class="filters">
    <label class="field"><span>Name</span><input name="name" value="{name}" required></label>
    <label class="field"><span>Base URL</span><input name="base_url" value="{base_url}" required></label>
    <label class="field"><span>Description</span><input name="description" value="{description}"></label>
    <label class="field"><span>Poll it</span><input type="checkbox" name="enabled" value="on"{checked}></label>
    <button type="submit">Save</button>
    <a class="btn" href="/federation">Cancel</a>
  </form>
</div>"#,
        name = html::escape(&profile.name),
        id = html::urlencoding_lite(&profile.id),
        base_url = html::escape(&profile.base_url),
        description = html::escape(&profile.description),
        checked = if profile.enabled { " checked" } else { "" },
    )
}

/// The edit page for one federation server.
///
/// A GET, so the operator can reach it from the list, read what is stored
/// there, and change one thing without retyping the rest.
pub async fn edit(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    let body = (|| -> anyhow::Result<String> {
        let profile = state
            .workspace
            .list_remote_servers()?
            .into_iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| anyhow::anyhow!("federation server {id} was not found"))?;
        Ok(format!(
            r#"<h1>Edit federation server</h1>
{back}
{form}"#,
            back = html::breadcrumb(&[("Federation", "/federation"), ("Edit", "")]),
            form = edit_form(&profile),
        ))
    })();
    let body = match body {
        Ok(body) => body,
        Err(error) => html::notice("danger", &format!("{error}")),
    };
    Html(html::layout("Federation", "federation", "", &body)).into_response()
}

fn toggle_form(profile: &RemoteServerProfile) -> String {
    let label = if profile.enabled { "Disable" } else { "Enable" };
    let enc_id = html::urlencoding_lite(&profile.id);
    // Turning a peer off takes it out of the federation; turning it back on
    // puts it back. The two are not the same act and must not look the same.
    if profile.enabled {
        html::danger_control_form(&format!("/federation/{enc_id}/toggle"), &[], label)
    } else {
        html::control_form(&format!("/federation/{enc_id}/toggle"), &[], label)
    }
}

pub async fn toggle(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    let outcome = (|| -> anyhow::Result<String> {
        let profile = state
            .workspace
            .list_remote_servers()?
            .into_iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| anyhow::anyhow!("federation server {id} was not found"))?;
        let updated = state
            .commands
            .set_remote_server_enabled(&profile.id, !profile.enabled)?;
        let message = format!(
            "{} {}",
            updated.name,
            if updated.enabled {
                "enabled"
            } else {
                "disabled"
            }
        );
        let note = journal(
            &state,
            crate::events::EventKind::RemoteServerUpdated,
            format!("federation server {message}"),
        );
        Ok(with_journal_note(message, note))
    })();
    let flash = match outcome {
        Ok(message) => html::Flash::ok(message),
        Err(error) => html::Flash::danger(format!("not changed: {error}")),
    };
    Redirect::to(&flash.redirect("/federation")).into_response()
}

/// The recorded probe trail for one server, newest first.
pub async fn probes(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    let body = (|| -> anyhow::Result<String> {
        let profile = state
            .workspace
            .list_remote_servers()?
            .into_iter()
            .find(|profile| profile.id == id);
        let Some(profile) = profile else {
            return Ok(html::note(&format!(
                "Federation server {id} is no longer configured."
            )));
        };
        let history = state
            .workspace
            .list_remote_server_probes(&profile.id, PROBE_WINDOW)?;
        let rows = history
            .iter()
            .map(|record| {
                html::row(&[
                    html::raw_cell(&time::time_cell(Some(record.checked_at_unix))),
                    html::raw_cell(&status_badge(record.status)),
                    html::cell(&number(record.total_nodes)),
                    html::cell(&number(record.running_nodes)),
                    html::cell(&number(record.syncing_nodes)),
                    html::cell(&number(record.error_nodes)),
                    html::cell(&number(record.total_blocks)),
                    html::cell(&number(record.total_peers)),
                    html::cell(&record.message),
                ])
            })
            .collect::<Vec<_>>();
        Ok(format!(
            r#"<h1>{name} probe history</h1>
{back}
{window_note}
{table}"#,
            name = html::escape(&profile.name),
            back = html::breadcrumb(&[("Federation", "/federation"), ("Probe history", "")]),
            window_note = if rows.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<p class="muted">Newest first; the latest {PROBE_WINDOW} probes are shown here. The workspace keeps up to 100 probes per server.</p>"#
                )
            },
            table = if rows.is_empty() {
                html::empty_state(
                    "No probes recorded yet",
                    "This federation server has not been polled yet. Probe history appears here \
                     once the federation monitor checks it.",
                    "",
                )
            } else {
                html::table(
                    &[
                        "Checked", "Status", "Nodes", "Running", "Syncing", "Error", "Blocks",
                        "Peers", "Message",
                    ],
                    &rows,
                )
            },
        ))
    })();
    let body = body.unwrap_or_else(|error| html::note(&error.to_string()));
    Html(html::layout("Federation", "federation", "", &body)).into_response()
}

fn number(value: Option<u64>) -> String {
    value.map_or_else(|| "—".to_string(), |value| value.to_string())
}

fn status_badge(status: RemoteProbeStatus) -> String {
    let class = match status {
        RemoteProbeStatus::Healthy => "badge running",
        RemoteProbeStatus::Degraded => "badge starting",
        RemoteProbeStatus::Unreachable => "badge error",
        RemoteProbeStatus::Disabled => "badge stopped",
    };
    format!(
        r#"<span class="{class}">{}</span>"#,
        html::escape(status.label())
    )
}

fn enabled_badge(enabled: bool) -> String {
    let class = if enabled {
        "badge running"
    } else {
        "badge stopped"
    };
    format!(
        r#"<span class="{class}">{}</span>"#,
        if enabled { "enabled" } else { "disabled" }
    )
}

/// Whether this peer is being polled right now, for the removal review.
///
/// The list page warns when the federation monitor is off; the removal page
/// used to look only at the peer's own switch and promised polling that a
/// stopped monitor was not doing.
fn polling_description(enabled: bool, monitor_enabled: bool) -> &'static str {
    if !enabled {
        "Not polled — recorded, but disabled"
    } else if !monitor_enabled {
        "Not polled — the federation monitor is off"
    } else {
        "Polled for its public status on the federation interval"
    }
}

fn tri_state(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" => Some(true),
        "no" | "false" => Some(false),
        _ => None,
    }
}

/// Register, edit or forget a federation peer.
///
/// `create_remote_server` / `update_remote_server` / `delete_remote_server`
/// were complete and called only from tests; the only production insert was
/// backup import. So the page listed peers, let an operator toggle them, and
/// told them to "add one through the Rust API" — while every neighbouring
/// entity in this console has an in-page create form.
#[derive(serde::Deserialize)]
pub struct RemoteServerForm {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub enabled: String,
}

impl RemoteServerForm {
    fn to_input(&self) -> crate::federation::NewRemoteServerProfile {
        crate::federation::NewRemoteServerProfile {
            name: self.name.trim().to_string(),
            base_url: self.base_url.trim().to_string(),
            description: self.description.trim().to_string(),
            // Absent checkbox means unchecked; a browser posts nothing for one.
            enabled: matches!(
                self.enabled.trim().to_ascii_lowercase().as_str(),
                "on" | "1" | "true" | "yes"
            ),
        }
    }
}

pub async fn create(
    State(state): State<WebState>,
    axum::Form(form): axum::Form<RemoteServerForm>,
) -> Response {
    let outcome = (|| -> anyhow::Result<String> {
        let profile = state.commands.create_remote_server(form.to_input())?;
        let note = journal(
            &state,
            crate::events::EventKind::RemoteServerCreated,
            format!(
                "federation server {} added ({})",
                profile.name, profile.base_url
            ),
        );
        Ok(with_journal_note(format!("added {}", profile.name), note))
    })();
    redirect(outcome)
}

pub async fn update(
    State(state): State<WebState>,
    axum::extract::Path(id): axum::extract::Path<String>,
    axum::Form(form): axum::Form<RemoteServerForm>,
) -> Response {
    let outcome = (|| -> anyhow::Result<String> {
        let profile = state.commands.update_remote_server(&id, form.to_input())?;
        let note = journal(
            &state,
            crate::events::EventKind::RemoteServerUpdated,
            format!(
                "federation server {} updated ({})",
                profile.name, profile.base_url
            ),
        );
        Ok(with_journal_note(format!("updated {}", profile.name), note))
    })();
    match outcome {
        Ok(message) => {
            let flash = html::Flash::ok(message);
            Redirect::to(&flash.redirect("/federation")).into_response()
        }
        Err(error) => {
            // The operator typed a base URL the domain would not take. Send
            // them back to the form with what they wrote still in it, so the
            // fix is one edit rather than a retype.
            let body = format!(
                r#"<h1>Edit federation server</h1>
{back}
{danger}
{form}"#,
                back = html::breadcrumb(&[("Federation", "/federation"), ("Edit", "")]),
                danger = html::notice("danger", &format!("not saved: {error}")),
                form = edit_form_from_form(&id, &form),
            );
            Html(html::layout("Federation", "federation", "", &body)).into_response()
        }
    }
}

/// The edit form filled with what the operator submitted, rather than with
/// what is stored.
///
/// The two differ exactly when the save failed, which is the only time this
/// form is rendered.
fn edit_form_from_form(id: &str, form: &RemoteServerForm) -> String {
    let enabled = matches!(
        form.enabled.trim().to_ascii_lowercase().as_str(),
        "on" | "1" | "true" | "yes"
    );
    format!(
        r#"<div class="panel" style="margin-top: 18px; padding: 16px; border: 1px solid var(--line); border-radius: 8px;">
  <h3 style="margin-top: 0;">Edit federation server</h3>
  <form method="post" action="/federation/{id}" class="filters">
    <label class="field"><span>Name</span><input name="name" value="{name}" required></label>
    <label class="field"><span>Base URL</span><input name="base_url" value="{base_url}" required></label>
    <label class="field"><span>Description</span><input name="description" value="{description}"></label>
    <label class="field"><span>Poll it</span><input type="checkbox" name="enabled" value="on"{checked}></label>
    <button type="submit">Save</button>
    <a class="btn" href="/federation">Cancel</a>
  </form>
</div>"#,
        id = html::urlencoding_lite(id),
        name = html::escape(form.name.trim()),
        base_url = html::escape(form.base_url.trim()),
        description = html::escape(form.description.trim()),
        checked = if enabled { " checked" } else { "" },
    )
}

/// The confirmation step before a federation peer is removed.
///
/// This used to be a bare POST behind the row's "Remove" button: one click
/// removed the peer and every probe recorded for it, with nothing in between.
/// What is removed is a local record — the peer's own deployment is untouched —
/// but the history cannot be recovered, and readding the peer means typing its
/// name and base URL again.
pub async fn delete_form(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    // Every other consumer of this read in this file propagates with `?`.
    // `.ok()` collapsed a failed read into "no longer configured", which
    // would tell an operator a peer is gone when this process could not look.
    let profiles = match state.workspace.list_remote_servers() {
        Ok(profiles) => profiles,
        Err(error) => {
            let flash = html::Flash::danger(format!(
                "The federation servers could not be read ({error}), so {id} was not confirmed to exist and nothing was removed. Try again."
            ));
            return Redirect::to(&flash.redirect("/federation")).into_response();
        }
    };
    let Some(profile) = profiles.into_iter().find(|profile| profile.id == id) else {
        let flash = html::Flash::danger(format!("federation server {id} is no longer configured"));
        return Redirect::to(&flash.redirect("/federation")).into_response();
    };

    let monitor = match state.workspace.load_remote_federation_monitor_policy() {
        Ok(policy) => policy.normalized(),
        Err(error) => {
            let flash = html::Flash::danger(format!(
                "The federation monitor policy could not be read ({error}), so it is unknown whether {id} is being polled; nothing was removed. Try again."
            ));
            return Redirect::to(&flash.redirect("/federation")).into_response();
        }
    };
    let detail = "The probe history stored for this peer is deleted with it. The peer's own \
                  deployment is not touched and nothing is sent to it, but the record of what it \
                  reported cannot be recovered: adding it back means entering its name and base URL \
                  again, and its history starts empty.";
    let polling = polling_description(profile.enabled, monitor.enabled);
    let description = if profile.description.trim().is_empty() {
        "—".to_string()
    } else {
        profile.description.clone()
    };
    let encoded = html::urlencoding_lite(&profile.id);
    let body = format!(
        r#"{breadcrumb}
{head}
{detail}
<dl class="token-meta" style="display: grid; grid-template-columns: 110px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Base URL</dt>
    <dd class="mono">{base_url}</dd>
    <dt class="muted">Description</dt>
    <dd>{description}</dd>
    <dt class="muted">Polling</dt>
    <dd>{polling}</dd>
</dl>
<form method="post" action="/federation/{encoded}/delete">
<div class="form-actions">
<button class="danger" type="submit">Remove {name}</button>
<a class="btn" href="/federation">Cancel</a>
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[("Federation", "/federation"), ("Remove", "")]),
        head = html::page_head(
            &format!("Remove {}?", profile.name),
            "This removes the peer from this workspace, with its probe history.",
            "",
        ),
        detail = html::notice("danger", detail),
        base_url = html::escape(&profile.base_url),
        description = html::escape(&description),
        polling = polling,
        name = html::escape(&profile.name),
    );
    Html(html::layout(
        "Remove federation server",
        "federation",
        html::Flash::default(),
        &body,
    ))
    .into_response()
}

pub async fn delete(
    State(state): State<WebState>,
    axum::extract::Path(id): axum::extract::Path<String>,
) -> Response {
    let outcome = (|| -> anyhow::Result<String> {
        let name = state
            .workspace
            .list_remote_servers()?
            .into_iter()
            .find(|profile| profile.id == id)
            .map_or_else(|| id.clone(), |profile| profile.name);
        state.commands.delete_remote_server(&id)?;
        let note = journal(
            &state,
            crate::events::EventKind::RemoteServerDeleted,
            format!("federation server {name} removed, with its probe history"),
        );
        Ok(with_journal_note(format!("removed {name}"), note))
    })();
    redirect(outcome)
}

/// Record a federation change and answer the note to append when it could not
/// be journalled: the change itself has already happened.
fn journal(state: &WebState, kind: crate::events::EventKind, message: String) -> Option<String> {
    match state.commands.record_event(crate::events::NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind,
        severity: crate::events::EventSeverity::Info,
        message,
    }) {
        Ok(_) => None,
        Err(error) => {
            log::warn!("federation change was not journalled: {error}");
            Some(format!("the journal entry could not be recorded: {error}"))
        }
    }
}

fn with_journal_note(mut message: String, note: Option<String>) -> String {
    if let Some(note) = note {
        message.push_str(&format!(" — {note}"));
    }
    message
}

#[cfg(test)]
#[path = "../../../tests/unit/web/federation/tests.rs"]
mod tests;

fn redirect(outcome: anyhow::Result<String>) -> Response {
    let flash = match outcome {
        Ok(message) => html::Flash::ok(message),
        Err(error) => html::Flash::danger(format!("federation change failed: {error:#}")),
    };
    axum::response::Redirect::to(&flash.redirect("/federation")).into_response()
}
