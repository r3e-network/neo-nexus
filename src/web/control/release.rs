//! Verifying a release package from the browser.
//!
//! The CLI has always been able to check a downloaded build. The console could
//! not, so the operator who had just downloaded one needed a shell on the host
//! to find out whether it was intact — the same shape as the support bundle,
//! which exists to be handed to someone who has no shell at all.
//!
//! The verification itself is unchanged: `ReleasePackageVerifier` reads the
//! package, bounds every file it opens, and writes nothing. This module only
//! decides which mode the operator asked for and journals what came back.

use axum::{
    extract::State,
    response::{Html, IntoResponse, Response},
};

use crate::core::operations::{EventKind, EventSeverity, NewRuntimeEvent};

use super::super::{html, WebState};
use crate::web::pages::operations::{ReleaseVerifyDraft, ReleaseVerifyOutcome};

#[derive(Debug, Default, serde::Deserialize)]
pub struct ReleaseVerifyForm {
    #[serde(default)]
    pub package_path: String,
    #[serde(default)]
    pub trusted_public_key: String,
    #[serde(default)]
    pub signature_path: String,
}

/// Answer with the page itself rather than a redirect: a refused package has to
/// come back with the paths as typed, beside the reason, because a path with a
/// typo in it is the one thing a flash line cannot put back.
pub async fn verify_release_package(
    State(state): State<WebState>,
    axum::Form(form): axum::Form<ReleaseVerifyForm>,
) -> Response {
    let draft = ReleaseVerifyDraft {
        package_path: form.package_path.trim().to_string(),
        trusted_public_key: form.trusted_public_key.trim().to_string(),
        signature_path: form.signature_path.trim().to_string(),
    };
    let state_for_task = state.clone();
    super::blocking(move || {
        let outcome = verify(&draft);
        // Only a package that verified is journalled as verified. A refusal
        // leaves no entry claiming otherwise.
        let mut journal_warning = None;
        if let Ok(verification) = &outcome {
            let mode = if verification.publisher_authenticated {
                "publisher-authenticated"
            } else {
                "integrity only"
            };
            if let Err(error) = state_for_task.commands.record_event(NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::ReleasePackageVerified,
                severity: EventSeverity::Info,
                message: format!(
                    "release package {} verified ({mode}) — archive sha256 {}, binary {} sha256 {}",
                    verification.package_id,
                    verification.archive_sha256,
                    verification.binary_name,
                    verification.binary_sha256,
                ),
            }) {
                log::warn!("release verification was not journalled: {error}");
                journal_warning = Some(format!(
                    "the release package was verified, but the journal entry could not be recorded: {error}"
                ));
            }
        }
        let mut body =
            match crate::web::pages::operations::render(&state_for_task, &draft, Some(&outcome)) {
                Ok(body) => body,
                Err(error) => {
                    return Html(html::layout(
                        "Operations",
                        "operations",
                        html::Flash::danger(format!("failed to load operations data: {error}")),
                        "",
                    ))
                    .into_response();
                }
            };
        if let Some(warning) = journal_warning {
            body = format!("{}\n{body}", html::notice("warn", &warning));
        }
        Html(html::layout(
            "Operations",
            "operations",
            html::Flash::default(),
            &body,
        ))
        .into_response()
    })
    .await
}

fn verify(draft: &ReleaseVerifyDraft) -> ReleaseVerifyOutcome {
    if draft.package_path.is_empty() {
        return Err("a release package path on this host is required".to_string());
    }
    let key = draft.trusted_public_key.as_str();
    let signature = draft.signature_path.as_str();
    let result: anyhow::Result<crate::release_pack::ReleasePackageVerification> =
        match (key.is_empty(), signature.is_empty()) {
        (true, true) => {
            crate::release_pack::ReleasePackageVerifier::verify_integrity(&draft.package_path)
        }
        (false, false) => crate::release_pack::ReleasePackageVerifier::verify_authenticated(
            &draft.package_path,
            key,
            signature,
        ),
        // Not `bail!`: these arms produce a value the match yields, and
        // `bail!` would return from this function with the wrong error type.
        (false, true) => Err(anyhow::anyhow!(
            "publisher authentication needs a detached signature path as well as the trusted public key"
        )),
        (true, false) => Err(anyhow::anyhow!(
            "publisher authentication needs the trusted Ed25519 public key as well as the signature path"
        )),
    };
    result.map_err(|error| format!("{error:#}"))
}
