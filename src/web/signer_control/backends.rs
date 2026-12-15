//! Registering a signer backend profile and reloading the registry document
//! from the console.

use anyhow::{anyhow, bail, Context, Result};
use axum::{
    extract::{Form, Path, State},
    response::Response,
};
use serde::Deserialize;

use crate::{
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    signing::{SignerBackendDocument, SignerBackendKind},
    web::WebState,
};

use super::respond;

#[derive(Default, Deserialize)]
pub struct RegisterBackendForm {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub wallet_path: String,
    #[serde(default)]
    pub password_file: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub network: String,
    #[serde(default)]
    pub network_magic: String,
    #[serde(default)]
    pub allow_transaction: String,
    #[serde(default)]
    pub allow_consensus: String,
    #[serde(default)]
    pub allow_raw: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub public_key: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub timeout_seconds: String,
    #[serde(default)]
    pub admin_token_file: String,
    #[serde(default)]
    pub admin_caller_id: String,
    #[serde(default)]
    pub admin_workload_key_file: String,
    #[serde(default)]
    pub admin_workload_subject: String,
    #[serde(default)]
    pub admin_origin: String,
    #[serde(default)]
    pub signing_token_file: String,
    #[serde(default)]
    pub signing_caller_id: String,
    #[serde(default)]
    pub signing_workload_key_file: String,
    #[serde(default)]
    pub signing_workload_subject: String,
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn reject_filled(kind: &str, fields: &[(&str, &str)]) -> Result<()> {
    let filled = fields
        .iter()
        .filter(|(_, value)| !value.trim().is_empty())
        .map(|(name, _)| *name)
        .collect::<Vec<_>>();
    if !filled.is_empty() {
        bail!(
            "{kind} profiles do not use these fields: {}",
            filled.join(", ")
        );
    }
    Ok(())
}

fn parse_magic(value: &str, field: &str) -> Result<Option<u32>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<u32>()
        .map(Some)
        .with_context(|| format!("{field} must be a whole number"))
}

fn parse_timeout(value: &str) -> Result<Option<u64>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<u64>()
        .map(Some)
        .context("timeout_seconds must be a whole number of seconds")
}

fn parse_flag(value: &str, field: &str) -> Result<Option<bool>> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "true" | "on" | "1" | "yes" => Ok(Some(true)),
        "false" | "off" | "0" | "no" => Ok(Some(false)),
        _ => bail!("{field} must be true or false"),
    }
}

fn empty_document(id: String, label: String, kind: SignerBackendKind) -> SignerBackendDocument {
    SignerBackendDocument {
        id,
        label,
        kind: kind.slug().to_string(),
        wallet_path: None,
        password_file: None,
        account: None,
        network: None,
        network_magic: None,
        allow_transaction: None,
        allow_consensus: None,
        allow_raw: None,
        endpoint: None,
        public_key: None,
        url: None,
        timeout_seconds: None,
        admin_token_file: None,
        admin_caller_id: None,
        admin_workload_key_file: None,
        admin_workload_subject: None,
        admin_origin: None,
        signing_token_file: None,
        signing_caller_id: None,
        signing_workload_key_file: None,
        signing_workload_subject: None,
    }
}

fn build_document(form: &RegisterBackendForm) -> Result<SignerBackendDocument> {
    let kind: SignerBackendKind = form.kind.trim().parse()?;
    let id = form.id.trim().to_string();
    let label = form.label.trim().to_string();
    let mut document = empty_document(id, label, kind);
    match kind {
        SignerBackendKind::LocalWallet => {
            reject_filled(
                "local-wallet",
                &[
                    ("endpoint", &form.endpoint),
                    ("public_key", &form.public_key),
                    ("url", &form.url),
                    ("timeout_seconds", &form.timeout_seconds),
                    ("admin_token_file", &form.admin_token_file),
                    ("admin_caller_id", &form.admin_caller_id),
                    ("admin_workload_key_file", &form.admin_workload_key_file),
                    ("admin_workload_subject", &form.admin_workload_subject),
                    ("admin_origin", &form.admin_origin),
                    ("signing_token_file", &form.signing_token_file),
                    ("signing_caller_id", &form.signing_caller_id),
                    ("signing_workload_key_file", &form.signing_workload_key_file),
                    ("signing_workload_subject", &form.signing_workload_subject),
                ],
            )?;
            document.wallet_path = non_empty(&form.wallet_path);
            document.password_file = non_empty(&form.password_file);
            document.account = non_empty(&form.account);
            document.network = non_empty(&form.network);
            document.network_magic = parse_magic(&form.network_magic, "network_magic")?;
            document.allow_transaction = parse_flag(&form.allow_transaction, "allow_transaction")?;
            document.allow_consensus = parse_flag(&form.allow_consensus, "allow_consensus")?;
            document.allow_raw = parse_flag(&form.allow_raw, "allow_raw")?;
        }
        SignerBackendKind::LocalSigner => {
            reject_filled(
                "local-signer",
                &[
                    ("wallet_path", &form.wallet_path),
                    ("password_file", &form.password_file),
                    ("account", &form.account),
                    ("network", &form.network),
                    ("allow_transaction", &form.allow_transaction),
                    ("allow_consensus", &form.allow_consensus),
                    ("allow_raw", &form.allow_raw),
                    ("url", &form.url),
                    ("timeout_seconds", &form.timeout_seconds),
                    ("admin_token_file", &form.admin_token_file),
                    ("admin_caller_id", &form.admin_caller_id),
                    ("admin_workload_key_file", &form.admin_workload_key_file),
                    ("admin_workload_subject", &form.admin_workload_subject),
                    ("admin_origin", &form.admin_origin),
                    ("signing_token_file", &form.signing_token_file),
                    ("signing_caller_id", &form.signing_caller_id),
                    ("signing_workload_key_file", &form.signing_workload_key_file),
                    ("signing_workload_subject", &form.signing_workload_subject),
                ],
            )?;
            document.endpoint = non_empty(&form.endpoint);
            document.public_key = non_empty(&form.public_key);
            document.network_magic = parse_magic(&form.network_magic, "network_magic")?;
        }
        SignerBackendKind::NeoOsService => {
            reject_filled(
                "neo-os-service",
                &[
                    ("wallet_path", &form.wallet_path),
                    ("password_file", &form.password_file),
                    ("account", &form.account),
                    ("network", &form.network),
                    ("allow_transaction", &form.allow_transaction),
                    ("allow_consensus", &form.allow_consensus),
                    ("allow_raw", &form.allow_raw),
                ],
            )?;
            document.url = non_empty(&form.url);
            document.timeout_seconds = parse_timeout(&form.timeout_seconds)?;
            document.admin_token_file = non_empty(&form.admin_token_file);
            document.admin_caller_id = non_empty(&form.admin_caller_id);
            document.admin_workload_key_file = non_empty(&form.admin_workload_key_file);
            document.admin_workload_subject = non_empty(&form.admin_workload_subject);
            document.admin_origin = non_empty(&form.admin_origin);
            document.signing_token_file = non_empty(&form.signing_token_file);
            document.signing_caller_id = non_empty(&form.signing_caller_id);
            document.signing_workload_key_file = non_empty(&form.signing_workload_key_file);
            document.signing_workload_subject = non_empty(&form.signing_workload_subject);
            document.endpoint = non_empty(&form.endpoint);
            document.public_key = non_empty(&form.public_key);
            document.network_magic = parse_magic(&form.network_magic, "network_magic")?;
        }
    }
    Ok(document)
}

fn register_blocking(state: &WebState, form: &RegisterBackendForm) -> Result<String> {
    let document = build_document(form)?;
    let id = document.id.clone();
    let profile = state.custody().register_backend(document)?;
    let mut message = format!(
        "signer backend {} ({}) registered as {} and loaded without a restart",
        profile.label,
        profile.id,
        profile.kind.slug()
    );
    if let Err(error) = state.commands.record_event(NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind: EventKind::SignerBackendRegistered,
        severity: EventSeverity::Info,
        message: format!(
            "Signer backend {} ({id}) of kind {} was added to the signer registry document and loaded.",
            profile.label,
            profile.kind.slug()
        ),
    }) {
        log::warn!("could not record the signer backend registration of {id}: {error}");
        message.push_str(&format!(
            " — the journal entry could not be recorded: {error}"
        ));
    }
    Ok(message)
}

pub async fn register_backend(
    State(state): State<WebState>,
    Form(form): Form<RegisterBackendForm>,
) -> Response {
    let outcome = tokio::task::spawn_blocking(move || register_blocking(&state, &form))
        .await
        .unwrap_or_else(|joined| {
            Err(anyhow!(
                "the signer profile registration thread did not finish: {joined}"
            ))
        });
    respond("/signer/backends", outcome)
}

fn reload_blocking(state: &WebState) -> Result<String> {
    state.custody().reload()?;
    Ok(format!(
        "signer registry reloaded: {} backend(s) loaded",
        state.custody().profiles().len()
    ))
}

pub async fn reload_registry(State(state): State<WebState>) -> Response {
    let outcome = tokio::task::spawn_blocking(move || reload_blocking(&state))
        .await
        .unwrap_or_else(|joined| {
            Err(anyhow!(
                "the signer registry reload thread did not finish: {joined}"
            ))
        });
    respond("/signer/backends", outcome)
}

fn remove_blocking(state: &WebState, id: &str) -> Result<String> {
    if let Some(blocker) = crate::web::pages::signer::removal_blocker(state, id)? {
        bail!("{blocker}");
    }
    let profile = state.custody().remove_backend(id)?;
    let mut message = format!(
        "signer backend {} ({}) removed from the registry document and unloaded without a restart",
        profile.label, profile.id
    );
    if let Err(error) = state.commands.record_event(NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind: EventKind::SignerBackendRemoved,
        severity: EventSeverity::Info,
        message: format!(
            "Signer backend {} ({}) of kind {} was removed from the signer registry document and unloaded.",
            profile.label,
            profile.id,
            profile.kind.slug()
        ),
    }) {
        log::warn!("could not record the signer backend removal of {id}: {error}");
        message.push_str(&format!(
            " — the journal entry could not be recorded: {error}"
        ));
    }
    Ok(message)
}

pub async fn remove_backend(State(state): State<WebState>, Path(id): Path<String>) -> Response {
    let outcome = tokio::task::spawn_blocking(move || remove_blocking(&state, &id))
        .await
        .unwrap_or_else(|joined| {
            Err(anyhow!(
                "the signer backend removal thread did not finish: {joined}"
            ))
        });
    respond("/signer/backends", outcome)
}

#[derive(Default, Deserialize)]
pub struct RouteForm {
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub action: String,
}

fn route_blocking(state: &WebState, id: &str, form: &RouteForm) -> Result<String> {
    let (route, label) = match form.role.trim() {
        "console" => ("console_backend", "console"),
        "relay" => ("relay_backend", "public relay"),
        _ => bail!("choose console or relay"),
    };
    let (mut message, journal) = match form.action.trim() {
        "set" => {
            if !state
                .custody()
                .profiles()
                .iter()
                .any(|profile| profile.id == id)
            {
                bail!("signer backend {id} is not loaded");
            }
            state.custody().set_route(route, Some(id))?;
            (
                format!("{label} route set to {id} and loaded without a restart"),
                format!("Signer {label} route set to {id}."),
            )
        }
        "clear" => {
            let registry = state.custody().registry();
            let current = if route == "console_backend" {
                registry.console_backend_id()
            } else {
                registry.relay_backend_id()
            };
            if current != Some(id) {
                bail!("signer backend {id} is not the {label} route");
            }
            state.custody().set_route(route, None)?;
            (
                format!("{label} route cleared and unloaded without a restart"),
                format!("Signer {label} route cleared."),
            )
        }
        _ => bail!("choose set or clear"),
    };
    if let Err(error) = state.commands.record_event(NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind: EventKind::SignerRouteChanged,
        severity: EventSeverity::Info,
        message: journal,
    }) {
        log::warn!("could not record the signer {label} route change: {error}");
        message.push_str(&format!(
            " — the journal entry could not be recorded: {error}"
        ));
    }
    Ok(message)
}

pub async fn set_route(
    State(state): State<WebState>,
    Path(id): Path<String>,
    Form(form): Form<RouteForm>,
) -> Response {
    let outcome = tokio::task::spawn_blocking(move || route_blocking(&state, &id, &form))
        .await
        .unwrap_or_else(|joined| {
            Err(anyhow!(
                "the signer route change thread did not finish: {joined}"
            ))
        });
    respond("/signer/backends", outcome)
}
