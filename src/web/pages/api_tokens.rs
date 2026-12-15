//! API Token Management Page
//!
//! Allows operators to create, list, and delete API authentication tokens for
//! programmatic access to protected endpoints via Bearer token headers.

use axum::{
    extract::{Form, Path, RawQuery, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
};

use crate::wallet::TokenPermission;
use crate::web::{html, time, WebState};

pub async fn api_tokens_page(State(state): State<WebState>, RawQuery(flash): RawQuery) -> Response {
    let body = match render_body(&state.workspace) {
        Ok(b) => b,
        Err(_) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
        }
    };
    Html(html::layout(
        "API Tokens",
        "api-tokens",
        html::flash(flash.as_deref()),
        &body,
    ))
    .into_response()
}

/// Form POST handler for creating new API tokens
///
/// A rejected form comes back as the form again, with the problem marked on
/// the field that caused it. The alternative — a bare `400` with a sentence on
/// a blank page — threw away everything the operator had typed and took the
/// navigation with it.
pub async fn create_token(
    State(state): State<WebState>,
    Form(form_data): Form<TokenCreateForm>,
) -> Response {
    let name = form_data.name.trim();

    if name.is_empty() {
        return render_form(
            &state,
            &form_data,
            "Give the access key a name, so it can be told apart in the audit trail.",
        );
    }

    // Build permissions from form data
    let mut permissions = Vec::new();

    if is_checked(form_data.read_fleet.as_deref()) {
        permissions.push(TokenPermission::ReadFleet);
    }
    if is_checked(form_data.read_readiness.as_deref()) {
        permissions.push(TokenPermission::ReadReadiness);
    }
    if is_checked(form_data.admin_all.as_deref()) {
        permissions.push(TokenPermission::AdminAll);
    }

    // Require at least one permission
    if permissions.is_empty() {
        return render_form(
            &state,
            &form_data,
            "Select at least one permission. A key with no grants can authenticate \
             against nothing.",
        );
    }

    let expires_at_unix = match parse_token_expiry(&form_data.expires_days) {
        Ok(expires) => expires,
        Err(problem) => return render_form(&state, &form_data, &problem),
    };

    match state
        .commands
        .create_api_token(name, permissions, expires_at_unix)
    {
        Ok((token, secret)) => {
            let journal_warning = state
                .commands
                .record_event(crate::events::NewRuntimeEvent {
                    node_id: None,
                    node_name: None,
                    kind: crate::events::EventKind::ApiTokenCreated,
                    severity: crate::events::EventSeverity::Info,
                    message: format!("created API token '{}' ({})", token.name, token.id),
                })
                .err()
                .map(|error| {
                    log::warn!("API token creation was not journalled: {error}");
                    format!(
                        "the access key was created, but the journal entry could not be recorded: {error}"
                    )
                });
            // The secret is shown on a full page, not a bare fragment: the copy
            // button that reads it is driven by the bundled script, and the
            // script only exists on a rendered page.
            let mut body = render_with_token_secret(
                &state.workspace,
                &token,
                &secret,
                "✓ Access Key Created Successfully",
            );
            if let Some(warning) = journal_warning {
                body = format!("{}\n{body}", html::notice("warn", &warning));
            }
            Html(html::layout("API Tokens", "api-tokens", "", &body)).into_response()
        }
        Err(e) => render_form(
            &state,
            &form_data,
            &format!("The access key could not be created: {e}"),
        ),
    }
}

/// The form again, with the reason it was rejected.
///
/// The reason is a page-level notice rather than a field-level one for the
/// permission case: no single checkbox is at fault, the set is.
fn render_form(state: &WebState, form: &TokenCreateForm, reason: &str) -> Response {
    let body = match render_body_with_form(state, form) {
        Ok(body) => body,
        Err(error) => {
            let body = html::notice(
                "danger",
                &format!("failed to load the access key inventory: {error}"),
            );
            return Html(html::layout("API Tokens", "api-tokens", "", &body)).into_response();
        }
    };
    let notice = html::notice("danger", reason);
    let body = body.replacen(
        "<h2 style=\"margin-top: 0; font-size: 16px;\">Create Access Key</h2>",
        &format!("<h2 style=\"margin-top: 0; font-size: 16px;\">Create Access Key</h2>{notice}"),
        1,
    );
    Html(html::layout("API Tokens", "api-tokens", "", &body)).into_response()
}

/// The confirmation step before an access key is revoked.
///
/// Revoking takes effect immediately and has no undo: the secret is stored only
/// as a hash, so this key cannot be reissued — a replacement is a new
/// credential, and every caller holding the old one starts getting `401`. The
/// table's button used `data-confirm`, which is behaviour of the bundled
/// script; with scripting disabled the key was revoked on the first click, with
/// nothing in between to read.
pub async fn delete_form(State(state): State<WebState>, Path(token_id): Path<String>) -> Response {
    // `.ok()` collapsed a failed read into "no such key", which is the one
    // sentence this page must not say by accident: the operator is here
    // because a credential may be live, and a read that failed has not
    // established that it is not.
    let tokens = match state.workspace.list_api_tokens() {
        Ok(tokens) => tokens,
        Err(error) => {
            let flash = html::Flash::danger(format!(
                "The access keys could not be read ({error}), so this key was not confirmed to exist and nothing was revoked. Try again."
            ));
            return Redirect::to(&flash.redirect("/settings/api-tokens")).into_response();
        }
    };
    let Some(token) = tokens
        .into_iter()
        .find(|token| token.id.to_string() == token_id)
    else {
        let flash = html::Flash::danger(format!("no access key with id {token_id}"));
        return Redirect::to(&flash.redirect("/settings/api-tokens")).into_response();
    };

    let created = time::time_cell(u64::try_from(token.created_at_unix).ok());
    let expires = token.expires_at_unix.map_or_else(
        || "Never".to_string(),
        |ts| time::time_cell(u64::try_from(ts).ok()),
    );
    // What is being withdrawn matters more than the timestamps: an operator
    // revoking a key they cannot identify is exactly how a deploy breaks.
    let grants = if token.permissions.is_empty() {
        "none — the key authenticates against nothing".to_string()
    } else {
        token
            .permissions
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let detail = "Every program presenting this key starts receiving 401 as soon as it is revoked. \
                  The secret is stored only as a hash, so the key cannot be reissued — a replacement \
                  is a new credential with a new secret, and each caller has to be given it. \
                  The audit trail keeps the creation and the revocation; nothing else is retained.";
    let encoded = html::urlencoding_lite(&token.id.to_string());
    let body = format!(
        r#"{breadcrumb}
{head}
{detail}
<dl class="token-meta" style="display: grid; grid-template-columns: 140px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Access Key ID</dt>
    <dd class="mono">{id}</dd>
    <dt class="muted">Created</dt>
    <dd class="mono">{created}</dd>
    <dt class="muted">Expires</dt>
    <dd class="mono">{expires}</dd>
    <dt class="muted">Grants withdrawn</dt>
    <dd>{grants}</dd>
</dl>
<form method="post" action="/settings/api-tokens/{encoded}/delete">
<div class="form-actions">
<button class="danger" type="submit">Revoke {name}</button>
<a class="btn" href="/settings/api-tokens">Cancel</a>
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[
            ("Settings", "/settings"),
            ("API Tokens", "/settings/api-tokens"),
            ("Revoke", ""),
        ]),
        head = html::page_head(
            &format!("Revoke {}?", token.name),
            "This stops the key from authenticating. It cannot be undone.",
            "",
        ),
        detail = html::notice("danger", detail),
        id = html::escape(&token.display_id()),
        created = created,
        expires = expires,
        grants = html::escape(&grants),
        name = html::escape(&token.name),
    );
    Html(html::layout(
        "Revoke access key",
        "api-tokens",
        html::Flash::default(),
        &body,
    ))
    .into_response()
}

/// POST handler for deleting a token
pub async fn delete_token(State(state): State<WebState>, Path(token_id): Path<String>) -> Response {
    let outcome = (|| -> anyhow::Result<(usize, Option<String>)> {
        let deleted = state.commands.delete_api_token(&token_id)?;
        let mut warning = None;
        if deleted > 0 {
            if let Err(error) = state.commands.record_event(crate::events::NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: crate::events::EventKind::ApiTokenDeleted,
                severity: crate::events::EventSeverity::Info,
                message: format!("deleted API token '{token_id}'"),
            }) {
                log::warn!("API token deletion was not journalled: {error}");
                warning = Some(format!(
                    " — the journal entry could not be recorded: {error}"
                ));
            }
        }
        Ok((deleted, warning))
    })();

    let flash = match outcome {
        Ok((0, _)) => html::Flash::danger(format!("API token {token_id} was not found")),
        Ok((_, warning)) => html::Flash::ok(format!(
            "API token {token_id} deleted{}",
            warning.unwrap_or_default()
        )),
        Err(e) => html::Flash::danger(format!("failed to delete token: {e}")),
    };

    Redirect::to(&flash.redirect("/settings/api-tokens")).into_response()
}

/// The confirmation step before an access key's secret is replaced.
///
/// Rotation keeps the key's name, grants and expiry but issues a new secret:
/// the old one stops authenticating the moment the replacement is stored, and
/// the new one is shown once on the next page. Like revocation, this has its
/// own page so one click cannot discard a credential someone still needs.
pub async fn rotate_form(State(state): State<WebState>, Path(token_id): Path<String>) -> Response {
    let tokens = match state.workspace.list_api_tokens() {
        Ok(tokens) => tokens,
        Err(error) => {
            let flash = html::Flash::danger(format!(
                "The access keys could not be read ({error}), so this key was not confirmed to exist and nothing was rotated. Try again."
            ));
            return Redirect::to(&flash.redirect("/settings/api-tokens")).into_response();
        }
    };
    let Some(token) = tokens
        .into_iter()
        .find(|token| token.id.to_string() == token_id)
    else {
        let flash = html::Flash::danger(format!("no access key with id {token_id}"));
        return Redirect::to(&flash.redirect("/settings/api-tokens")).into_response();
    };
    if token.is_expired() {
        let flash = html::Flash::danger(format!(
            "API token '{}' has expired; create a new access key instead of rotating it.",
            token.name
        ));
        return Redirect::to(&flash.redirect("/settings/api-tokens")).into_response();
    }
    let created = time::time_cell(u64::try_from(token.created_at_unix).ok());
    let expires = token.expires_at_unix.map_or_else(
        || "Never".to_string(),
        |ts| time::time_cell(u64::try_from(ts).ok()),
    );
    let grants = if token.permissions.is_empty() {
        "none — the key authenticates against nothing".to_string()
    } else {
        token
            .permissions
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let detail = "Rotating issues a new secret immediately. The old secret stops working \
                  immediately; every caller holding it starts receiving 401, and the new secret is \
                  shown only once on the next page. The key's name, grants and expiry stay the same, \
                  and the audit trail keeps the rotation.";
    let encoded = html::urlencoding_lite(&token.id.to_string());
    let body = format!(
        r#"{breadcrumb}
{head}
{detail}
<dl class="token-meta" style="display: grid; grid-template-columns: 140px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Access Key ID</dt>
    <dd class="mono">{id}</dd>
    <dt class="muted">Created</dt>
    <dd class="mono">{created}</dd>
    <dt class="muted">Expires</dt>
    <dd class="mono">{expires}</dd>
    <dt class="muted">Grants kept</dt>
    <dd>{grants}</dd>
</dl>
<form method="post" action="/settings/api-tokens/{encoded}/rotate">
<div class="form-actions">
<button class="primary" type="submit">Rotate {name}</button>
<a class="btn" href="/settings/api-tokens">Cancel</a>
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[
            ("Settings", "/settings"),
            ("API Tokens", "/settings/api-tokens"),
            ("Rotate", ""),
        ]),
        head = html::page_head(
            &format!("Rotate {}?", token.name),
            "This replaces the secret. The old one stops working immediately.",
            "",
        ),
        detail = html::notice("warn", detail),
        id = html::escape(&token.display_id()),
        created = created,
        expires = expires,
        grants = html::escape(&grants),
        name = html::escape(&token.name),
    );
    Html(html::layout(
        "Rotate access key",
        "api-tokens",
        html::Flash::default(),
        &body,
    ))
    .into_response()
}

/// POST handler for rotating one token's secret in place.
pub async fn rotate_token(State(state): State<WebState>, Path(token_id): Path<String>) -> Response {
    let outcome = (|| -> anyhow::Result<(crate::wallet::ApiToken, String, Option<String>)> {
        let (token, secret) = state.commands.rotate_api_token(&token_id)?;
        let mut warning = None;
        if let Err(error) = state.commands.record_event(crate::events::NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: crate::events::EventKind::ApiTokenRotated,
            severity: crate::events::EventSeverity::Info,
            message: format!("rotated API token '{}' ({})", token.name, token.id),
        }) {
            log::warn!("API token rotation was not journalled: {error}");
            warning = Some(format!(
                "the access key was rotated, but the journal entry could not be recorded: {error}"
            ));
        }
        Ok((token, secret, warning))
    })();
    match outcome {
        Ok((token, secret, warning)) => {
            let mut body = render_with_token_secret(
                &state.workspace,
                &token,
                &secret,
                "✓ Access Key Rotated Successfully",
            );
            if let Some(warning) = warning {
                body = format!("{}\n{body}", html::notice("warn", &warning));
            }
            Html(html::layout("API Tokens", "api-tokens", "", &body)).into_response()
        }
        Err(error) => {
            let flash = html::Flash::danger(format!("failed to rotate token: {error}"));
            Redirect::to(&flash.redirect("/settings/api-tokens")).into_response()
        }
    }
}

fn is_checked(val: Option<&str>) -> bool {
    match val {
        Some(s) => {
            let s = s.trim().to_ascii_lowercase();
            s == "on" || s == "true" || s == "1" || s == "yes"
        }
        None => false,
    }
}

#[derive(serde::Deserialize)]
pub struct TokenCreateForm {
    #[serde(default)]
    name: String,
    #[serde(default)]
    read_fleet: Option<String>,
    #[serde(default)]
    read_readiness: Option<String>,
    #[serde(default)]
    admin_all: Option<String>,
    #[serde(default)]
    expires_days: String,
}

/// How long the access key lives, in days from now. Blank means it never
/// expires; anything else must be a whole number between 1 and 3650.
pub(crate) fn parse_token_expiry(raw: &str) -> Result<Option<i64>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    const MAX_DAYS: u64 = 3_650;
    let days = trimmed.parse::<u64>().map_err(|_| {
        "Enter the expiry as a whole number of days (1 to 3650), or leave it blank to never expire."
            .to_string()
    })?;
    if !(1..=MAX_DAYS).contains(&days) {
        return Err(
            "Enter the expiry as a whole number of days (1 to 3650), or leave it blank to never expire."
                .to_string(),
        );
    }
    let now = i64::try_from(crate::web::time::now_unix()).unwrap_or(i64::MAX);
    Ok(Some(
        now.saturating_add((days as i64).saturating_mul(86_400)),
    ))
}

fn render_body(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
) -> anyhow::Result<String> {
    render_body_with_form_values(workspace, None)
}

/// The same page, with the form filled in from what the operator had typed.
///
/// A rejected form comes back with the name they entered still in the field,
/// so the fix is one checkbox away rather than a page of retyping.
fn render_body_with_form(state: &WebState, form: &TokenCreateForm) -> anyhow::Result<String> {
    let name = form.name.trim().to_string();
    render_body_with_form_values(
        &state.workspace,
        Some((
            name,
            is_checked(form.read_fleet.as_deref()),
            is_checked(form.read_readiness.as_deref()),
            is_checked(form.admin_all.as_deref()),
            form.expires_days.trim().to_string(),
        )),
    )
}

type FormValues = (String, bool, bool, bool, String);

fn render_body_with_form_values(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
    values: Option<FormValues>,
) -> anyhow::Result<String> {
    let tokens = workspace.list_api_tokens()?;
    let token_table = render_token_table(&tokens);
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("API tokens", "")]);
    let head = html::page_head(
        "API Tokens & Security Credentials",
        "Manage programmatic API tokens and least-privilege bearer permission boundaries.",
        r#"<a class="btn" href="/signer">Signing Keys</a>"#,
    );

    Ok(format!(
        r#"{breadcrumb}
{head}
<div class="cards" style="margin-bottom: 20px;">
    <div class="card"><div class="stat-label">Active Access Keys</div><div class="stat-value">{}</div><div class="stat-detail">Programmatic service credentials</div></div>
    <div class="card"><div class="stat-label">Permission Enforcement</div><div class="stat-value" style="color: var(--jade);">Strict RBAC</div><div class="stat-detail">Signed Bearer token verification</div></div>
    <div class="card"><div class="stat-label">Cryptographic Storage</div><div class="stat-value" style="color: var(--cyan);">SHA-256</div><div class="stat-detail">Zero raw secrets in persistent store</div></div>
</div>
<div class="grid" style="grid-template-columns: minmax(300px, 1fr) minmax(420px, 2fr); gap: 20px;">
    <section class="panel" style="padding: 18px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 8px;">
        <h2 style="margin-top: 0; font-size: 16px;">Create Access Key</h2>
        <div class="muted" style="font-size: 12px; margin-bottom: 14px;">Issue a new API credential with scoped capabilities for automation and CI/CD pipelines.</div>
        {creation_form}
    </section>
    <section class="panel" style="padding: 18px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 8px;">
        <h2 style="margin-top: 0; font-size: 16px;">Access Keys Inventory</h2>
        <div class="muted" style="font-size: 12px; margin-bottom: 14px;">Existing cryptographic access credentials authorized for RPC endpoints.</div>
        {token_table}
    </section>
</div>"#,
        tokens.iter().filter(|t| !t.is_expired()).count(),
        creation_form = create_token_form(values),
        token_table = token_table
    ))
}

fn render_with_token_secret(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
    token: &crate::wallet::ApiToken,
    secret: &str,
    heading: &str,
) -> String {
    // The secret is shown on this page and nowhere else, so a failed read of
    // the inventory must not cost the operator the secret: the page still
    // renders and says the inventory could not be read, rather than showing
    // an empty table that claims there are no other credentials.
    let token_table = match workspace.list_api_tokens() {
        Ok(tokens) => render_token_table(&tokens),
        Err(error) => format!(
            r#"<div class="notice warn">The access key inventory could not be read, so the other credentials are not listed here: {}</div>"#,
            html::escape(&error.to_string())
        ),
    };
    let breadcrumb = html::breadcrumb(&[("NeoNexus", "/"), ("API tokens", "")]);
    let head = html::page_head(
        "API Tokens & Security Credentials",
        "Manage programmatic API tokens and least-privilege bearer permission boundaries.",
        r#"<a class="btn" href="/signer">Signing Keys</a>"#,
    );

    format!(
        r#"{breadcrumb}
{head}
<div class="panel" style="margin-bottom: 20px; padding: 20px; background: rgba(59, 209, 132, 0.08); border: 1px solid var(--jade); border-radius: 8px;">
    <div style="display: flex; align-items: center; gap: 10px; margin-bottom: 8px;">
        <span class="badge running" style="font-size: 12px;">{heading}</span>
        <span class="muted mono" style="font-size: 12px;">{id}</span>
    </div>
    <p style="font-size: 13px; color: #fff; margin: 6px 0 12px 0;">This is the only time your secret access token can be viewed or downloaded. You cannot recover it later.</p>
    <div style="display: flex; align-items: center; gap: 12px; background: rgba(0,0,0,0.4); padding: 12px 16px; border-radius: 6px; border: 1px solid var(--line); flex-wrap: wrap;">
        <code id="new-token-secret" class="mono" style="font-size: 14px; font-weight: 600; color: var(--jade); word-break: break-all;">{secret}</code>
        <button type="button" class="btn small primary" data-copy-target="new-token-secret">Copy Secret Key</button>
    </div>
    <div class="notice warn" style="margin-top: 12px; font-size: 12px;"><strong>Security Best Practice:</strong> Treat this token like a root password. Never commit secrets to public version control or insecure logs.</div>
</div>
<div class="grid" style="grid-template-columns: minmax(300px, 1fr) minmax(420px, 2fr); gap: 20px;">
    <section class="panel" style="padding: 18px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 8px;">
        <h2 style="margin-top: 0; font-size: 16px;">Access Key Specifications</h2>
        {details}
    </section>
    <section class="panel" style="padding: 18px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 8px;">
        <h2 style="margin-top: 0; font-size: 16px;">Access Keys Inventory</h2>
        {token_table}
    </section>
</div>"#,
        breadcrumb = breadcrumb,
        head = head,
        id = html::escape(&token.id.to_string()),
        heading = html::escape(heading),
        secret = html::escape(secret),
        details = render_token_details(token),
        token_table = token_table
    )
}

fn render_token_details(token: &crate::wallet::ApiToken) -> String {
    let id_display = token.display_id();
    let created_at = time::time_cell(u64::try_from(token.created_at_unix).ok());
    let expires = token.expires_at_unix.map_or_else(
        || "Never".to_string(),
        |ts| time::time_cell(u64::try_from(ts).ok()),
    );

    let permissions_str = token
        .permissions
        .iter()
        .map(|p| p.to_string())
        .collect::<Vec<_>>()
        .join(", ");

    let status_class = if token.is_expired() {
        "expired"
    } else {
        "active"
    };

    format!(
        r#"<dl class="token-meta" style="display: grid; grid-template-columns: 100px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Access Key ID</dt>
    <dd><code class="mono" style="color: var(--cyan);">{id_display}</code></dd>
    
    <dt class="muted">Token Name</dt>
    <dd><strong>{name}</strong></dd>
    
    <dt class="muted">Created</dt>
    <dd class="mono">{created_at}</dd>
    
    <dt class="muted">Expires</dt>
    <dd class="mono">{expires}</dd>
    
    <dt class="muted">Permissions</dt>
    <dd>{permissions_str}</dd>
    
    <dt class="muted">Status</dt>
    <dd><span class="badge {status_class}">{status}</span></dd>
</dl>"#,
        id_display = html::escape(&id_display),
        name = html::escape(&token.name),
        created_at = created_at,
        expires = expires,
        permissions_str = html::escape(&permissions_str),
        status_class = status_class,
        status = if token.is_expired() {
            "Expired"
        } else {
            "Active"
        }
    )
}

fn create_token_form(values: Option<FormValues>) -> String {
    let (name, read_fleet, read_readiness, admin_all, expires_days) =
        values.unwrap_or_else(|| (String::new(), false, false, false, String::new()));
    let checked = |value: bool| if value { " checked" } else { "" };
    format!(
        r#"<form method="post" action="/settings/api-tokens/create" class="filters" style="display: flex; flex-direction: column; gap: 14px;">
    <div class="form-group">
        <label for="token-name" style="font-weight: 600; font-size: 13px; display: block; margin-bottom: 4px;">Access Key Name</label>
        <input type="text" id="token-name" name="name" value="{name}" placeholder="e.g. CI-CD-Deployer or Hermes-Autonomic" required style="width: 100%;">
        <div class="muted" style="font-size: 11px; margin-top: 4px;">Descriptive identifier for IAM audit tracking in CloudTrail.</div>
    </div>

    <div class="form-group">
        <label for="token-expires-days" style="font-weight: 600; font-size: 13px; display: block; margin-bottom: 4px;">Expires in days</label>
        <input type="number" id="token-expires-days" name="expires_days" min="1" max="3650" value="{expires_days}" placeholder="Blank = never expires" style="width: 100%;">
        <div class="muted" style="font-size: 11px; margin-top: 4px;">Leave blank for a key that never expires; otherwise 1 to 3650 days from now.</div>
    </div>

    <div class="form-group">
        <fieldset style="border: 1px solid var(--line); border-radius: 6px; padding: 10px 12px;">
        <legend style="font-weight: 600; font-size: 13px; padding: 0 6px;">IAM Permission Boundary Policies</legend>
        <div style="display: flex; flex-direction: column; gap: 8px;">
            <label class="checkbox-label" style="display: flex; align-items: center; gap: 8px; font-size: 12px; cursor: pointer;">
                <input type="checkbox" name="read_fleet" value="true"{read_fleet}> <code>read_fleet</code> — every node's configuration and state, read only
            </label>
            <label class="checkbox-label" style="display: flex; align-items: center; gap: 8px; font-size: 12px; cursor: pointer;">
                <input type="checkbox" name="read_readiness" value="true"{read_readiness}> <code>read_readiness</code> — the readiness report, read only
            </label>
            <label class="checkbox-label" style="display: flex; align-items: center; gap: 8px; font-size: 12px; cursor: pointer;">
                <input type="checkbox" name="admin_all" value="true"{admin_all}> <code>admin_all</code> — everything, including starting and stopping nodes
            </label>
        </div>
        <div class="muted" style="font-size: 11px; margin-top: 4px;">Assign least-privilege permission grants required for programmatic caller.</div>
        </fieldset>
    </div>

    <button type="submit" class="btn primary" style="align-self: flex-start; margin-top: 4px;">+ Create Access Key</button>
</form>"#,
        name = html::escape(&name),
        expires_days = html::escape(&expires_days),
        read_fleet = checked(read_fleet),
        read_readiness = checked(read_readiness),
        admin_all = checked(admin_all),
    )
}

fn render_token_table(tokens: &[crate::wallet::ApiToken]) -> String {
    if tokens.is_empty() {
        return html::empty_state(
            "No access keys yet",
            "No IAM access key credentials have been generated yet. Create one above to \
             let a program authenticate against this workspace.",
            r##"<a class="btn primary" href="#token-name">Create an access key</a>"##,
        );
    }

    let rows: Vec<String> = tokens
        .iter()
        .map(|token| {
            let id_display = token.display_id();
            let created_at = time::time_cell(u64::try_from(token.created_at_unix).ok());
            let expires = token.expires_at_unix.map_or_else(
                || "Never".to_string(),
                |ts| time::time_cell(u64::try_from(ts).ok()),
            );
            let perms = token.permissions.iter().map(|p| format!(r#"<span class="badge">{}</span>"#, html::escape(&p.to_string()))).collect::<Vec<_>>().join(" ");

            let status_badge = if token.is_expired() {
                r#"<span class="badge error">Expired</span>"#
            } else {
                r#"<span class="badge running">Active</span>"#
            };

            let encoded = html::urlencoding_lite(&token.id.to_string());
            // An expired key cannot be rotated back to life, so the action is
            // not offered and the archive stays available through Revoke.
            let actions = if token.is_expired() {
                format!(
                    r#"<a class="btn small danger" href="/settings/api-tokens/{encoded}/delete">Revoke</a>"#
                )
            } else {
                format!(
                    r#"<a class="btn small" href="/settings/api-tokens/{encoded}/rotate">Rotate</a> <a class="btn small danger" href="/settings/api-tokens/{encoded}/delete">Revoke</a>"#
                )
            };
            html::row(&[
                // The name is operator-supplied, so it is escaped here; the
                // surrounding markup is the page's own.
                html::raw_cell(&format!("<strong>{}</strong>", html::escape(&token.name))),
                html::raw_cell(&format!(
                    r#"<code class="mono" style="color: var(--cyan);">{}</code>"#,
                    html::escape(&id_display)
                )),
                html::raw_cell(&created_at),
                html::raw_cell(&expires),
                html::raw_cell(&perms),
                html::raw_cell(status_badge),
                // The irreversible step has a page of its own. A prompt drawn
                // by the bundled script is not a guard: with scripting
                // disabled there is nothing between the click and the
                // revocation.
                html::raw_cell(&actions),
            ])
        })
        .collect();

    html::table(
        &[
            "Key Name",
            "Access Key ID",
            "Created",
            "Expires",
            "Policy Grants",
            "Status",
            "Actions",
        ],
        &rows,
    )
}
