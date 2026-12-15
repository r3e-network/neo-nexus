//! Wallet profile management operations for the web UI.
//! This module implements user-facing handlers for importing and deleting wallet profiles.
//! The handlers reuse existing repository methods and core wallet validation logic.

use axum::{
    extract::{Form, Path, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
};
use tokio::task::spawn_blocking;

use crate::core::operations::{EventKind, EventSeverity, NewRuntimeEvent};
use crate::web::{
    form_state::{FieldErrors, GENERAL},
    html,
    pages::wallets::{self, WalletImportDraft, WALLET_PATH},
    WebState,
};

/// What the import refused, and which control to point at.
///
/// A wallet file that will not validate is refused *about the file* — the path,
/// the bytes, the accounts inside it — so the path is the control to blame.
/// Failing to store a profile that did validate is a workspace problem and
/// belongs to no field at all.
struct Refusal {
    field: &'static str,
    message: String,
}

impl Refusal {
    fn at(field: &'static str, error: impl std::fmt::Display) -> Self {
        Self {
            field,
            message: error.to_string(),
        }
    }
}

fn canonicalize_under_data_dir(
    data_dir: &std::path::Path,
    raw_path: &str,
) -> Result<std::path::PathBuf, Refusal> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(Refusal::at(
            WALLET_PATH,
            "Give the path of the wallet file to validate.",
        ));
    }
    let path = std::path::Path::new(trimmed);
    // Security check: ensure the resolved wallet path is under the workspace
    // data directory. Canonicalize both sides so the comparison holds on
    // Windows, where `canonicalize` yields an extended-length prefix.
    let canonical_wallet = path.canonicalize().map_err(|error| {
        Refusal::at(
            WALLET_PATH,
            wallet_file_unresolved_message(raw_path, &error),
        )
    })?;
    let canonical_root = data_dir
        .canonicalize()
        .unwrap_or_else(|_| data_dir.to_path_buf());
    if !canonical_wallet.starts_with(&canonical_root) {
        return Err(Refusal::at(
            WALLET_PATH,
            format!("wallet path must be within the workspace directory: {raw_path}"),
        ));
    }
    Ok(canonical_wallet)
}

/// Why a wallet path could not be resolved.
///
/// `canonicalize` fails for a missing file and for everything else the system
/// refuses — permissions, a name it cannot resolve, a link that loops. Only the
/// first is "not found": telling an operator a file they can see is missing sent
/// them looking for a typo instead of at the path the console could not read.
fn wallet_file_unresolved_message(raw_path: &str, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        format!("wallet file not found: {raw_path}")
    } else {
        format!("wallet file could not be read: {raw_path}: {error}")
    }
}

/// POST /wallets/import — Import a new wallet profile from a local server-side file path.
/// This handler runs synchronously because workspace queries + validation don't block.
pub async fn import_wallet_profile(
    State(state): State<WebState>,
    Form(draft): Form<WalletImportDraft>,
) -> impl IntoResponse {
    // Validate inputs
    if draft.file_path.trim().is_empty() {
        // The page the operator came from, with the problem stated on it. A
        // bare `400` would take the navigation and the form away with it.
        return redraw(
            &state,
            &draft,
            WALLET_PATH,
            "Give the path of the wallet file to import.",
        );
    }

    // Run crypto ops in blocking task to avoid blocking the async runtime
    let input = draft.clone();
    // The blocking task needs its own handle: the request's is still needed
    // afterwards, to draw the page again if the import is refused.
    let state_for_task = state.clone();
    let outcome = spawn_blocking(
        move || -> Result<(crate::wallet::NeoWalletProfile, crate::wallet::NeoWalletValidationReport), Refusal> {
        let canonical_wallet =
            canonicalize_under_data_dir(&state_for_task.data_dir, &input.file_path)?;

        // Use NeoWalletValidator from wallet module
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|error| {
                Refusal::at(
                    GENERAL,
                    anyhow::anyhow!("system clock is before Unix epoch: {error}"),
                )
            })?
            .as_secs();
        let (profile, report) = crate::wallet::NeoWalletValidator::profile_with_report_from_path(
            &canonical_wallet,
            input.id.trim(),
            input.label.trim(),
            now,
        )
        .map_err(|error| Refusal::at(WALLET_PATH, error))?;

        // Persist via upsert_neo_wallet_profile
        state_for_task
            .commands
            .upsert_neo_wallet_profile(&profile)
            .map_err(|error| Refusal::at(GENERAL, error))?;

        // Record event immediately, before leaving the closure
        let _ = state_for_task.commands.record_event(NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::NeoWalletProfileImported,
            severity: EventSeverity::Info,
            message: format!(
                "wallet '{}' imported ({})",
                profile.label, profile.primary_address
            ),
        });

        Ok((profile, report))
    })
    .await;

    match outcome {
        Ok(Ok((profile, report))) => {
            let warnings: Vec<String> = report
                .checks
                .iter()
                .filter(|check| check.status == crate::wallet::NeoWalletValidationStatus::Warn)
                .map(|check| format!("{}: {}", check.label, check.message))
                .collect();
            let message = if warnings.is_empty() {
                format!("wallet '{}' imported successfully", profile.label)
            } else {
                format!(
                    "wallet '{}' imported successfully (warnings: {})",
                    profile.label,
                    warnings.join("; ")
                )
            };
            let flash = html::Flash::ok(message);
            Redirect::to(&flash.redirect("/wallets")).into_response()
        }
        Ok(Err(refusal)) => redraw(&state, &draft, refusal.field, &refusal.message),
        Err(joined) => redraw(
            &state,
            &draft,
            GENERAL,
            &format!("the import task did not finish: {joined}"),
        ),
    }
}

/// The wallets page again, with the form as posted and the reason it was
/// refused.
fn redraw(
    state: &WebState,
    draft: &WalletImportDraft,
    field: &'static str,
    message: &str,
) -> Response {
    let mut errors = FieldErrors::new();
    errors.insert(field, message.to_string());
    match wallets::render_with_import_draft(&state.workspace, draft, &errors) {
        Ok(body) => Html(html::layout(
            "Wallets",
            "wallets",
            html::Flash::default(),
            &body,
        ))
        .into_response(),
        Err(error) => {
            let flash = html::Flash::danger(format!(
                "not imported: {message} — and the page could not be redrawn ({error}), so the \
                 form was lost"
            ));
            Redirect::to(&flash.redirect("/wallets")).into_response()
        }
    }
}

/// GET /wallets/{id}/delete — Show confirmation form for wallet deletion.
pub async fn show_delete_form(Path(id): Path<String>) -> Response {
    let enc_id = html::urlencoding_lite(&id);
    let body = format!(
        r#"<h1>Delete Wallet Profile</h1>
<p>You are about to delete wallet profile <strong>{name}</strong>.</p>
<p>This action cannot be undone.</p>
<form method="POST" action="/wallets/{enc_id}/delete">
<div class="form-actions">
<button class="danger" type="submit">Confirm Delete</button>
<a class="btn" href="/wallets">Cancel</a>
</div>
</form>"#,
        name = html::escape(&id),
    );

    Html(html::layout(
        "Delete Wallet",
        "wallets",
        html::Flash::danger("This will permanently remove the wallet profile from this workspace."),
        &body,
    ))
    .into_response()
}

/// POST /wallets/{id}/delete — Execute wallet profile deletion and record NeoWalletProfileDeleted.
pub async fn delete_wallet_profile(
    State(state): State<WebState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    // A delete against a wallet that is not there is a 404, not a redirect:
    // there is no listing row the operator could have clicked from, so the
    // request names something the workspace never held.
    let profiles = match state.workspace.list_neo_wallet_profiles() {
        Ok(profiles) => profiles,
        // A workspace that could not be read is not an answer about this
        // profile: saying it never existed sends the operator looking for a
        // typo instead of at the database.
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("wallet profiles could not be read: {error}"),
            )
                .into_response();
        }
    };
    if !profiles.iter().any(|profile| profile.id == id) {
        return (StatusCode::NOT_FOUND, "wallet profile not found").into_response();
    }

    // Execute synchronous delete (single row, small transaction).
    let flash = match state.commands.delete_neo_wallet_profile(&id) {
        Ok(()) => {
            let message = format!("deleted wallet '{id}'");
            // Record the deletion only once it has actually happened.
            let _ = state.commands.record_event(NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::NeoWalletProfileDeleted,
                severity: EventSeverity::Info,
                message: message.clone(),
            });
            html::Flash::ok(message)
        }
        Err(error) => html::Flash::danger(format!("failed to delete wallet: {error}")),
    };

    Redirect::to(&flash.redirect("/wallets")).into_response()
}

#[derive(Default, serde::Deserialize)]
pub struct WalletValidateDraft {
    #[serde(default)]
    pub file_path: String,
}

/// POST /wallets/validate — Dry-run NEP-6 wallet file inspection under workspace `data_dir` without importing.
pub async fn validate_wallet_file(
    State(state): State<WebState>,
    Form(draft): Form<WalletValidateDraft>,
) -> impl IntoResponse {
    let data_dir = state.data_dir.clone();
    let raw_path = draft.file_path.clone();
    let report = spawn_blocking(move || {
        let canonical = canonicalize_under_data_dir(&data_dir, &raw_path).map_err(|r| r.message)?;
        crate::wallet::NeoWalletValidator::validate_path(&canonical).map_err(|e| e.to_string())
    })
    .await
    .unwrap_or_else(|e| Err(format!("validation task failed: {e}")));

    let preview = wallets::WalletValidationPreview {
        file_path: draft.file_path,
        report,
    };
    match wallets::render_with_validation(&state.workspace, &preview) {
        Ok(body) => Html(html::layout(
            "Wallets",
            "wallets",
            html::Flash::default(),
            &body,
        ))
        .into_response(),
        Err(error) => Redirect::to(
            &html::Flash::danger(format!("validation preview failed: {error}"))
                .redirect("/wallets"),
        )
        .into_response(),
    }
}

/// POST /wallets/{id}/verify — Re-validate stored wallet profile on disk and compare SHA-256.
pub async fn verify_wallet_profile(
    State(state): State<WebState>,
    Path(id): Path<String>,
) -> impl IntoResponse {
    let profiles = match state.workspace.list_neo_wallet_profiles() {
        Ok(profiles) => profiles,
        Err(error) => {
            return Redirect::to(
                &html::Flash::danger(format!("failed to load wallets: {error}"))
                    .redirect("/wallets"),
            )
            .into_response();
        }
    };
    let Some(profile) = profiles.into_iter().find(|p| p.id == id) else {
        return (StatusCode::NOT_FOUND, "wallet profile not found").into_response();
    };
    let data_dir = state.data_dir.clone();
    let source = profile.source_path.clone();
    let expected_sha = profile.wallet_sha256.clone();
    let pid = profile.id.clone();
    let label = profile.label.clone();
    let last_used = profile.last_used_at_unix;
    let state_for_task = state.clone();
    let flash = spawn_blocking(move || {
        let canonical = match canonicalize_under_data_dir(&data_dir, &source) {
            Ok(path) => path,
            Err(refusal) => {
                return html::Flash::danger(format!(
                    "verify failed for '{label}': {}",
                    refusal.message
                ))
            }
        };
        let now = u64::try_from(crate::wallet::current_unix_timestamp()).unwrap_or(0);
        match crate::wallet::NeoWalletValidator::profile_with_report_from_path(
            &canonical, &pid, &label, now,
        ) {
            Ok((fresh, report)) => {
                if fresh.wallet_sha256 != expected_sha {
                    html::Flash::danger(format!(
                        "SHA-256 mismatch for wallet '{label}': stored {}, disk {}",
                        expected_sha.chars().take(12).collect::<String>(),
                        fresh.wallet_sha256.chars().take(12).collect::<String>(),
                    ))
                } else if !report.is_success() {
                    html::Flash::danger(format!(
                        "wallet '{label}' failed {} validation check(s) on disk",
                        report.failed_count
                    ))
                } else {
                    // A successful verify is evidence from now, not from the
                    // import. Storing the fresh profile keeps the verification
                    // time current while preserving when the wallet was last
                    // held by a node.
                    let updated = crate::wallet::NeoWalletProfile {
                        validated_at_unix: now,
                        last_used_at_unix: last_used,
                        ..fresh
                    };
                    if let Err(error) = state_for_task
                        .commands
                        .upsert_neo_wallet_profile(&updated)
                    {
                        return html::Flash::danger(format!(
                            "wallet '{label}' matches the disk but its verification time could not be saved: {error}"
                        ));
                    }
                    let warnings: Vec<String> = report
                        .checks
                        .iter()
                        .filter(|check| {
                            check.status == crate::wallet::NeoWalletValidationStatus::Warn
                        })
                        .map(|check| format!("{}: {}", check.label, check.message))
                        .collect();
                    if warnings.is_empty() {
                        html::Flash::ok(format!(
                            "verified wallet '{label}': SHA-256 matches and all checks passed"
                        ))
                    } else {
                        html::Flash::ok(format!(
                            "verified wallet '{label}': SHA-256 matches with {} warning(s): {}",
                            report.warning_count,
                            warnings.join("; ")
                        ))
                    }
                }
            }
            Err(error) => html::Flash::danger(format!("verify failed for '{label}': {error}")),
        }
    })
    .await
    .unwrap_or_else(|error| html::Flash::danger(format!("verify task failed: {error}")));
    Redirect::to(&flash.redirect("/wallets")).into_response()
}

#[cfg(test)]
#[path = "../../tests/unit/web/wallet_ops.rs"]
mod tests;
