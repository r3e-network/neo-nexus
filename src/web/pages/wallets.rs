//! Wallets: the Neo wallet profiles this workspace has inspected. The repository
//! stores metadata only — address, account counts, and the digest of the wallet
//! file — never private keys, passwords, or wallet bytes, and this page shows
//! exactly that stored metadata so nothing sensitive is pulled toward a browser.

use axum::{
    extract::{Query, RawQuery, State},
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;

use crate::{
    core::security::{filter_neo_wallet_profiles, NeoWalletProfile, NeoWalletProfileFilter},
    wallet::{NeoWalletValidationReport, NeoWalletValidationStatus},
};

/// Result of an inline dry-run wallet validation from POST /wallets/validate.
pub struct WalletValidationPreview {
    pub file_path: String,
    pub report: Result<NeoWalletValidationReport, String>,
}

use super::super::{
    form_state::{self, FieldErrors, FormDraft},
    html, time, WebState,
};

/// The three fields the import form carries, named once so the page that draws
/// them and the handler that blames one cannot disagree.
pub const WALLET_PATH: &str = "file_path";
pub const WALLET_ID: &str = "id";
pub const WALLET_LABEL: &str = "label";

/// The import form as posted, every value still the text the browser sent.
///
/// A wallet that fails to validate used to cost all three fields — and the one
/// that takes longest to type is the path, which is exactly the field the
/// failure is usually about.
#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct WalletImportDraft {
    #[serde(default)]
    pub file_path: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
}

impl FormDraft for WalletImportDraft {
    fn value(&self, field: &str) -> &str {
        match field {
            WALLET_PATH => &self.file_path,
            WALLET_ID => &self.id,
            WALLET_LABEL => &self.label,
            _ => "",
        }
    }

    fn checked(&self, _field: &str) -> bool {
        false
    }
}

#[derive(Default, Deserialize)]
pub struct WalletQuery {
    #[serde(default)]
    used: String,
    #[serde(default)]
    q: String,
}

pub async fn wallets(
    State(state): State<WebState>,
    RawQuery(flash): RawQuery,
    Query(params): Query<WalletQuery>,
) -> Response {
    let body = match state.workspace.list_neo_wallet_profiles() {
        Ok(profiles) => {
            let bindings = load_wallet_bindings(&state.workspace);
            let known = bindings.as_ref().ok();
            // A usage filter cannot be answered when the leases could not be
            // read, so it is dropped rather than answered with a guess; the
            // notice below says why.
            let used = if known.is_some() {
                tri_state(&params.used)
            } else {
                None
            };
            let filter = NeoWalletProfileFilter::new(used, params.q.trim());
            render_body(
                &profiles,
                &filter_neo_wallet_profiles(&profiles, &filter, |profile| {
                    known.is_some_and(|known| known.contains_key(&profile.id))
                }),
                known,
                &params,
                None,
                None,
            )
        }
        Err(error) => html::note(&format!("failed to load wallet profiles: {error}")),
    };
    Html(html::layout(
        "Wallets",
        "wallets",
        html::flash(flash.as_deref()),
        &body,
    ))
    .into_response()
}

/// Which node holds which wallet — or the failure that says this page cannot
/// know. A read that fails must not render as "no node holds this key".
fn load_wallet_bindings(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
) -> anyhow::Result<std::collections::HashMap<String, (String, String)>> {
    let nodes = workspace.list_nodes()?;
    let pairs = workspace.list_all_node_wallets()?;
    Ok(pairs
        .into_iter()
        .map(|(node_id, wallet_id)| {
            let node_name = nodes
                .iter()
                .find(|n| n.id == node_id)
                .map_or_else(|| node_id.clone(), |n| n.name.clone());
            (wallet_id, (node_id, node_name))
        })
        .collect())
}

/// The page again, with the import form holding what was posted and the reason
/// it was refused.
///
/// The profile table above is still what the workspace holds: nothing was
/// stored, and the page says so rather than looking like a save that quietly did
/// not happen.
pub(crate) fn render_with_import_draft(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
    draft: &WalletImportDraft,
    errors: &FieldErrors,
) -> anyhow::Result<String> {
    let profiles = workspace.list_neo_wallet_profiles()?;
    let bindings = load_wallet_bindings(workspace);
    // A redraw has no query string, so the table is unfiltered. Narrowing is a
    // view concern; losing it costs a click, while losing the form costs three
    // fields.
    let params = WalletQuery::default();
    let known = bindings.as_ref().ok();
    let filter = NeoWalletProfileFilter::new(tri_state(&params.used), params.q.trim());
    Ok(render_body(
        &profiles,
        &filter_neo_wallet_profiles(&profiles, &filter, |profile| {
            known.is_some_and(|known| known.contains_key(&profile.id))
        }),
        known,
        &params,
        Some((draft, errors)),
        None,
    ))
}

pub(crate) fn render_with_validation(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
    preview: &WalletValidationPreview,
) -> anyhow::Result<String> {
    let profiles = workspace.list_neo_wallet_profiles()?;
    let bindings = load_wallet_bindings(workspace);
    let params = WalletQuery::default();
    let known = bindings.as_ref().ok();
    let filter = NeoWalletProfileFilter::new(tri_state(&params.used), params.q.trim());
    Ok(render_body(
        &profiles,
        &filter_neo_wallet_profiles(&profiles, &filter, |profile| {
            known.is_some_and(|known| known.contains_key(&profile.id))
        }),
        known,
        &params,
        None,
        Some(preview),
    ))
}

fn tri_state(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" => Some(true),
        "no" | "false" => Some(false),
        _ => None,
    }
}

fn render_body(
    all: &[NeoWalletProfile],
    visible: &[NeoWalletProfile],
    bindings: Option<&std::collections::HashMap<String, (String, String)>>,
    params: &WalletQuery,
    import: Option<(&WalletImportDraft, &FieldErrors)>,
    validation: Option<&WalletValidationPreview>,
) -> String {
    let usage_invalid =
        bindings.is_some() && !params.used.trim().is_empty() && tri_state(&params.used).is_none();
    let filter_problem = if usage_invalid {
        html::notice(
            "warn",
            &format!(
                "The wallet usage filter '{}' is not one this build knows (yes/true for in use, no/false for not in use), so no profile is listed.",
                params.used.trim()
            ),
        )
    } else {
        String::new()
    };
    let visible: &[NeoWalletProfile] = if usage_invalid { &[] } else { visible };
    format!(
        r#"<h1>Wallets</h1>
<div style="display:flex; gap:16px; align-items:flex-start; flex-wrap:wrap; margin-bottom:24px;">
{import_form}
{validate_form}
</div>
{validation_panel}
{filter_problem}
{binding_notice}
{tiles}
{filters}
{table}
{privacy}"#,
        import_form = render_import_form(import),
        validate_form = render_validate_form(validation.map(|v| v.file_path.as_str()).unwrap_or("")),
        validation_panel = validation.map_or_else(String::new, render_validation_panel),
        filter_problem = filter_problem,
        binding_notice = if bindings.is_none() {
            html::notice(
                "warn",
                "Which nodes hold these wallets could not be read, so this page cannot say whether a profile is bound. Deleting a bound profile is refused by the workspace itself.",
            )
        } else {
            String::new()
        },
        tiles = html::cards(&[
            ("Profiles", all.len().to_string()),
            (
                "Bound",
                bindings.map_or_else(|| "unknown".to_string(), |known| known.len().to_string()),
            ),
            (
                "Accounts",
                all.iter()
                    .map(|profile| profile.account_count)
                    .sum::<usize>()
                    .to_string(),
            ),
            (
                "Encrypted",
                all.iter()
                    .map(|profile| profile.encrypted_account_count)
                    .sum::<usize>()
                    .to_string(),
            ),
        ]),
        filters = html::typed_filter_form(
            "/wallets",
            &[],
            &[
                html::FilterControl::Select {
                    label: "Usage",
                    name: "used",
                    selected: &params.used,
                    options: &[("", "All wallets"), ("yes", "In use"), ("no", "Not in use")],
                },
                html::FilterControl::Search {
                    label: "Search",
                    name: "q",
                    value: &params.q,
                    placeholder: "Wallet, node, or path",
                },
            ],
        ),
        table = wallet_table(visible, bindings, all.len()),
        privacy = html::note(
            "Only validation metadata is stored: no private keys, passwords, or wallet bytes ever reach this page.",
        ),
    )
}

fn render_validate_form(value: &str) -> String {
    format!(
        r#"<form method="POST" action="/wallets/validate" class="panel" style="flex:1; min-width:300px; max-width:440px; padding:16px;">
          <div style="font-weight:600; margin-bottom:8px;">Validate file (dry run)</div>
          <div class="muted" style="font-size:12px; margin-bottom:10px;">Inspect a NEP-6 wallet file under the workspace directory without importing or saving a profile.</div>
          <div style="margin-bottom: 12px;">{path_field}</div>
          <button type="submit" class="btn">Validate File</button>
        </form>"#,
        path_field = html::TextField {
            label: "Wallet File Path",
            name: WALLET_PATH,
            value,
            placeholder: Some("/path/to/wallet.json"),
            monospace: true,
            required: true,
            full_width: true,
            error: None,
            ..html::TextField::default()
        }
        .render(),
    )
}

fn render_validation_panel(preview: &WalletValidationPreview) -> String {
    match &preview.report {
        Ok(report) => {
            let badge = if !report.is_success() {
                r#"<span class="badge error">Failed</span>"#
            } else if report.warning_count > 0 {
                r#"<span class="badge stopped">Passed with warnings</span>"#
            } else {
                r#"<span class="badge running">Passed</span>"#
            };
            let rows = report
                .checks
                .iter()
                .map(|c| {
                    let st = match c.status {
                        NeoWalletValidationStatus::Pass => {
                            r#"<span class="badge running">Pass</span>"#
                        }
                        NeoWalletValidationStatus::Warn => {
                            r#"<span class="badge stopped">Warn</span>"#
                        }
                        NeoWalletValidationStatus::Fail => {
                            r#"<span class="badge error">Fail</span>"#
                        }
                    };
                    html::row(&[
                        html::cell(&c.category),
                        html::cell(&c.label),
                        html::raw_cell(st),
                        html::cell(&c.message),
                    ])
                })
                .collect::<Vec<_>>();
            format!(
                r#"<div class="panel" style="padding:14px; margin-bottom:18px; border:1px solid var(--line); border-radius:6px;">
                    <div style="display:flex; justify-content:space-between; align-items:center; flex-wrap:wrap; gap:8px; margin-bottom:8px;">
                        <strong>Dry-Run Validation Report</strong> {badge}
                        <span class="muted" style="font-size:12px;">accounts: {} · encrypted: {} · watch-only: {} · warnings: {} · failed: {}</span>
                    </div>
                    {}
                </div>"#,
                report.account_count,
                report.encrypted_account_count,
                report.watch_only_account_count,
                report.warning_count,
                report.failed_count,
                html::table(&["Category", "Check", "Status", "Detail"], &rows),
            )
        }
        Err(err) => html::notice("danger", &format!("Dry-run validation refused: {err}")),
    }
}

fn render_import_form(import: Option<(&WalletImportDraft, &FieldErrors)>) -> String {
    let (values, errors) = match import {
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
                "Nothing was imported. The profiles above are unchanged; the form holds what \
                 you typed and what it would not accept."
            ),
        ),
        _ => String::new(),
    };
    // The console is a dark surface. A hand-written light form on it is
    // unreadable, and the inline colours here were not the palette the rest
    // of the product uses.
    format!(
        r#"<form method="POST" action="/wallets/import" class="panel" style="min-width:300px; max-width: 420px; padding: 16px;">
          {summary}
          <div style="margin-bottom: 12px;">{path_field}</div>
          <div style="margin-bottom: 12px;">{id_field}</div>
          <div style="margin-bottom: 12px;">{label_field}</div>
          <button type="submit" class="btn primary">Import Wallet</button>
        </form>"#,
        path_field = html::TextField {
            label: "Wallet File Path",
            name: WALLET_PATH,
            value: value(WALLET_PATH),
            placeholder: Some("/path/to/wallet.json"),
            monospace: true,
            required: true,
            full_width: true,
            error: error(WALLET_PATH),
            ..html::TextField::default()
        }
        .render(),
        id_field = html::TextField {
            label: "ID (optional)",
            name: WALLET_ID,
            value: value(WALLET_ID),
            placeholder: Some("auto-generated if empty"),
            full_width: true,
            error: error(WALLET_ID),
            ..html::TextField::default()
        }
        .render(),
        label_field = html::TextField {
            label: "Label (optional)",
            name: WALLET_LABEL,
            value: value(WALLET_LABEL),
            placeholder: Some("Descriptive name"),
            full_width: true,
            error: error(WALLET_LABEL),
            ..html::TextField::default()
        }
        .render(),
    )
}

fn wallet_table(
    profiles: &[NeoWalletProfile],
    bindings: Option<&std::collections::HashMap<String, (String, String)>>,
    stored: usize,
) -> String {
    if profiles.is_empty() {
        if stored == 0 {
            return html::empty_state(
                "No wallet profiles",
                "No wallet has been validated in this workspace yet. Import one to see the metadata \
                 this workspace keeps about it.",
                r#"<a class="btn" href="/wallets">Import a wallet</a>"#,
            );
        }
        // A filter that matched nothing is not a workspace with no wallets,
        // and saying so contradicted the tiles above it.
        return html::empty_state(
            "No wallet matches this filter",
            &format!(
                "{stored} wallet profiles are stored and none of them matches the usage or search \
                 filter in use."
            ),
            r#"<a class="btn" href="/wallets">Clear the filter</a>"#,
        );
    }
    let rows = profiles
        .iter()
        .map(|profile| {
            let enc_id = html::urlencoding_lite(&profile.id);
            // A binding list that could not be read says nothing about this
            // profile, so the page must not call it unbound or offer to delete it.
            let (delete, bound_cell) = match bindings {
                Some(bindings) => (
                    if bindings.contains_key(&profile.id) {
                        "<span class=\"muted\">Unbind before deleting</span>".to_owned()
                    } else {
                        format!(r#"<a class="btn small danger" href="/wallets/{enc_id}/delete">Delete</a>"#)
                    },
                    match bindings.get(&profile.id) {
                        Some((nid, nname)) => html::raw_cell(&format!(
                            r#"<a href="/nodes/{}?tab=tab-security">{}</a>"#,
                            html::urlencoding_lite(nid),
                            html::escape(nname)
                        )),
                        None => html::cell("Unbound"),
                    },
                ),
                None => (
                    "<span class=\"muted\">binding unknown</span>".to_owned(),
                    html::cell("could not be read"),
                ),
            };
            html::row(&[
                html::cell(&profile.label),
                html::cell(&profile.primary_address),
                bound_cell,
                html::cell(&profile.source_path),
                html::cell(profile.wallet_version.as_deref().unwrap_or("unknown")),
                html::cell(&profile.account_count.to_string()),
                html::cell(&profile.encrypted_account_count.to_string()),
                html::cell(&profile.watch_only_account_count.to_string()),
                html::cell(&profile.contract_public_keys.len().to_string()),
                html::cell(&profile.wallet_sha256.chars().take(12).collect::<String>()),
                html::raw_cell(&time::time_cell(Some(profile.validated_at_unix))),
                html::raw_cell(&format!(
                    r#"<div style="display:flex; gap:6px; flex-wrap:wrap;"><form method="post" action="/wallets/{enc_id}/verify" style="display:inline;"><button class="btn small" type="submit">Verify</button></form>{delete}</div>"#,
                )),
            ])
        })
        .collect::<Vec<_>>();
    html::table(
        &[
            "Label",
            "Primary address",
            "Bound node",
            "Source",
            "Version",
            "Accounts",
            "Encrypted",
            "Watch-only",
            "Keys",
            "File SHA-256",
            "Validated",
            "Actions",
        ],
        &rows,
    )
}
