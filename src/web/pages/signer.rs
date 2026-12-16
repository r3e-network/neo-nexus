//! Capability-aware signer surface for local wallets and Rust signer services.

mod backends;
mod caller;
mod key;
mod overview;

pub(crate) use backends::removal_blocker;
pub(crate) use overview::{inventory as signer_inventory, AUDIT_ROWS as SIGNER_AUDIT_ROWS};

use axum::{
    extract::{Path, RawQuery, State},
    http::{header, HeaderValue},
    response::{Html, IntoResponse, Response},
};

use super::super::{form_state::FieldErrors, html, signer_form::PolicyForm, WebState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SignerTab {
    Overview,
    Keys,
    Callers,
    Audit,
}

impl SignerTab {
    fn from_query(query: Option<&str>) -> Self {
        match html::query_value(query, "tab").as_deref() {
            Some("keys") => Self::Keys,
            Some("callers") => Self::Callers,
            Some("audit") => Self::Audit,
            _ => Self::Overview,
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Keys => "keys",
            Self::Callers => "callers",
            Self::Audit => "audit",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Keys => "Keys",
            Self::Callers => "Callers",
            Self::Audit => "Audit",
        }
    }
}

pub async fn signer(State(state): State<WebState>, RawQuery(query): RawQuery) -> Response {
    let flash = html::flash(query.as_deref());
    let audit_filter = overview::AuditFilter::from_query(query.as_deref());
    let tab = SignerTab::from_query(query.as_deref());
    let notice = tab_notice(query.as_deref(), tab);
    render_tab(&state, &flash, None, tab, &audit_filter, &notice).await
}

/// Why an unknown tab query was replaced by the Overview tab, if it was.
fn tab_notice(query: Option<&str>, tab: SignerTab) -> String {
    let requested = html::query_value(query, "tab").unwrap_or_default();
    let trimmed = requested.trim();
    if trimmed.is_empty() || trimmed == tab.slug() {
        return String::new();
    }
    format!(
        "The tab '{trimmed}' is not one this build knows (overview, keys, callers, audit), so the {} tab is shown.",
        tab.label()
    )
}

/// The signer profiles page: loaded backends, their document, and the forms
/// that add one or reload the document.
pub async fn backends_page(State(state): State<WebState>, RawQuery(query): RawQuery) -> Response {
    let flash = html::flash(query.as_deref());
    let body = backends::render(&state);
    Html(html::layout("Signer profiles", "signer", flash, &body)).into_response()
}

/// The confirmation step before one signer backend table leaves the document.
pub async fn backend_remove_form(
    State(state): State<WebState>,
    Path(id): Path<String>,
) -> Response {
    let body = match backends::remove_confirmation(&state, &id) {
        Ok(body) => body,
        Err(error) => {
            let flash = html::Flash::danger(format!("not removed: {error}"));
            return axum::response::Redirect::to(&flash.redirect("/signer/backends"))
                .into_response();
        }
    };
    Html(html::layout(
        "Remove signer backend",
        "signer",
        html::Flash::default(),
        &body,
    ))
    .into_response()
}

pub async fn key_detail(
    State(state): State<WebState>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
) -> Response {
    key::render(&state, &id, &html::flash(query.as_deref()), None).await
}

/// Render the caller-management surface after minting or rotating a token.
/// The signature is retained for `signer_control`; direct control responses
/// land on Callers, where the one-time value belongs.
pub(crate) async fn render(
    state: &WebState,
    flash: &html::Flash,
    secret: Option<&str>,
) -> Response {
    render_tab(
        state,
        flash,
        secret,
        SignerTab::Callers,
        &overview::AuditFilter::default(),
        "",
    )
    .await
}

/// Render the key page with the boundary an operator posted still in its form.
///
/// The signature is retained for `signer_control`. Unlike the other control
/// responses this one does not redirect: a boundary that did not save *is* the
/// page, with the text still on it and the refusal beside the field it belongs
/// to. The caller gets the read failure back rather than a rendered apology,
/// because the caller is the one still holding the operator's text.
pub(crate) async fn render_with_policy_draft(
    state: &WebState,
    id: &str,
    draft: &PolicyForm,
    errors: &FieldErrors,
) -> anyhow::Result<Response> {
    key::render_with_policy_draft(state, id, draft, errors).await
}

async fn render_tab(
    state: &WebState,
    flash: &html::Flash,
    secret: Option<&str>,
    tab: SignerTab,
    audit_filter: &overview::AuditFilter,
    tab_notice: &str,
) -> Response {
    let banner = overview::custody_notice(state.custody());
    let local_wallet = state
        .custody()
        .with_local_wallet_signer(|signer| overview::render_local_wallet(&banner, signer, tab));
    let body = match local_wallet {
        Some(body) => body,
        None => match state.custody().ask(overview::inventory).await {
            Ok(inventory) => overview::render_body(&banner, &inventory, secret, tab, audit_filter),
            Err(error) => overview::closed_page(&banner, &error, secret, tab),
        },
    };
    let body = if tab_notice.is_empty() {
        body
    } else {
        format!("{}{body}", html::notice("warn", tab_notice))
    };
    let mut response = Html(html::layout("Signing keys", "signer", flash, &body)).into_response();
    if secret.is_some() {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

pub async fn delete_form(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    key::delete_form(&state, &id).await
}

pub async fn caller_rotate_form(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    caller::confirmation(&state, &id, caller::CallerAction::Rotate).await
}

pub async fn caller_delete_form(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    caller::confirmation(&state, &id, caller::CallerAction::Delete).await
}

pub(super) fn tabs(active: SignerTab) -> String {
    let items = [
        SignerTab::Overview,
        SignerTab::Keys,
        SignerTab::Callers,
        SignerTab::Audit,
    ]
    .into_iter()
    .map(|tab| {
        let aria = if tab == active {
            r#" class="current" aria-current="page""#
        } else {
            ""
        };
        format!(
            r#"<a href="/signer?tab={}"{}>{}</a>"#,
            tab.slug(),
            aria,
            tab.label()
        )
    })
    .collect::<Vec<_>>()
    .join("");
    format!(r#"<nav class="subnav" aria-label="Signer sections">{items}</nav>"#)
}

#[cfg(test)]
#[path = "../../../tests/unit/web/signer/tests.rs"]
mod tests;
