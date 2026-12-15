//! Node-to-signer routing configuration and persistence.

use axum::{
    extract::{Form, Path, State},
    response::{IntoResponse, Redirect, Response},
};

use crate::{
    core::{
        node::NodeConfig,
        operations::{EventKind, EventSeverity, NewRuntimeEvent},
    },
    signing::SignerKeyRef,
    web::{html, WebState},
};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub struct SignerBindingForm {
    pub backend_id: String,
    pub key_id: String,
}

/// Persist one complete signer route for a stopped node. A blank pair clears
/// the route (and therefore disables signing-duty launches); a partial pair is
/// always an error.
pub async fn save_signer_binding(
    State(state): State<WebState>,
    Path(id): Path<String>,
    Form(input): Form<SignerBindingForm>,
) -> Response {
    let backend_id = input.backend_id.trim();
    let key_id = input.key_id.trim();
    let result = (|| -> anyhow::Result<String> {
        let node = state
            .workspace
            .list_nodes()?
            .into_iter()
            .find(|node| node.id == id)
            .ok_or_else(|| anyhow::anyhow!("node {id} was not found"))?;
        if node.status.is_active() || node.pid.is_some() {
            anyhow::bail!(
                "stop {} and confirm its process exited before changing its signer binding",
                node.name
            );
        }
        let key = plan_signer_binding(&state, &node, backend_id, key_id)?;
        state.commands.set_node_signer_key(&node.id, key.as_ref())?;
        let mut message = key.as_ref().map_or_else(
            || format!("{} signer binding cleared", node.name),
            |key| {
                format!(
                    "{} signer bound to {} / {}",
                    node.name, key.backend_id, key.key_id
                )
            },
        );
        if let Some(key) = key.as_ref() {
            let ready = state
                .custody()
                .registry()
                .backend(&key.backend_id)
                .map(|backend| backend.signing_ready())
                .unwrap_or(true);
            if !ready {
                message.push_str(
                    " — this backend is loaded but has no restricted signing identity, so the node cannot sign until one is configured",
                );
            }
        }
        if let Err(error) = state.commands.record_event(NewRuntimeEvent {
            node_id: Some(node.id),
            node_name: Some(node.name),
            kind: EventKind::NodeSignerBound,
            severity: EventSeverity::Info,
            message: message.clone(),
        }) {
            log::warn!("signer binding change was not journalled: {error}");
            message.push_str(&format!(
                " — the journal entry could not be recorded: {error}"
            ));
        }
        Ok(message)
    })();
    let flash = result.map_or_else(
        |error| html::Flash::danger(format!("signer binding not saved: {error}")),
        html::Flash::ok,
    );
    Redirect::to(&flash.redirect(&format!(
        "/nodes/{}?tab=tab-security",
        html::urlencoding_lite(&id)
    )))
    .into_response()
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub struct WalletBindingForm {
    pub wallet_id: String,
}

/// Persist or clear the NEP-6 wallet profile bound to a stopped node.
pub async fn save_wallet_binding(
    State(state): State<WebState>,
    Path(id): Path<String>,
    Form(input): Form<WalletBindingForm>,
) -> Response {
    let wallet_id = input.wallet_id.trim();
    let result = (|| -> anyhow::Result<String> {
        let node = state
            .workspace
            .list_nodes()?
            .into_iter()
            .find(|node| node.id == id)
            .ok_or_else(|| anyhow::anyhow!("node {id} was not found"))?;
        if node.status.is_active() || node.pid.is_some() {
            anyhow::bail!(
                "stop {} and confirm its process exited before changing its wallet binding",
                node.name
            );
        }
        let target_wallet = plan_wallet_binding(&state, &node, wallet_id)?;
        state
            .commands
            .set_node_wallet(&node.id, target_wallet.as_deref())?;
        let (kind, mut message) = match &target_wallet {
            Some(wid) => (
                EventKind::NeoWalletProfileUsed,
                format!("{} bound to NEP-6 wallet profile {}", node.name, wid),
            ),
            None => (
                EventKind::NodeUpdated,
                format!("{} NEP-6 wallet binding cleared", node.name),
            ),
        };
        if let Err(error) = state.commands.record_event(NewRuntimeEvent {
            node_id: Some(node.id),
            node_name: Some(node.name),
            kind,
            severity: EventSeverity::Info,
            message: message.clone(),
        }) {
            log::warn!("wallet binding change was not journalled: {error}");
            message.push_str(&format!(
                " — the journal entry could not be recorded: {error}"
            ));
        }
        Ok(message)
    })();
    let flash = result.map_or_else(
        |error| html::Flash::danger(format!("wallet binding not saved: {error}")),
        html::Flash::ok,
    );
    Redirect::to(&flash.redirect(&format!(
        "/nodes/{}?tab=tab-security",
        html::urlencoding_lite(&id)
    )))
    .into_response()
}

/// A binding control whose inputs could not be read.
///
/// The control exists to show which profiles and keys are free and which are
/// already leased to another instance. Drawn from an empty list it would offer
/// a profile or key the workspace may already have leased, so a failed read
/// says so instead of rendering a form nobody can trust.
fn unreadable_binding(subject: &str, error: &anyhow::Error) -> String {
    html::notice(
        "warn",
        &format!(
            "{subject} could not be read: {error}. This control is not rendered from a failed \
             read, because an empty list would offer a profile or key the workspace may already \
             have leased to another instance."
        ),
    )
}

pub fn wallet_binding(state: &WebState, node: &NodeConfig, selected: Option<&str>) -> String {
    if node.node_type.family() == crate::types::ChainFamily::NeoX && selected.is_none() {
        return html::note(
            "NEP-6 profiles are for Neo N3. Configure Neo X custody using the signer settings.",
        );
    }
    let profiles = match state.workspace.list_neo_wallet_profiles() {
        Ok(profiles) => profiles,
        Err(error) => return unreadable_binding("The NEP-6 wallet profile catalogue", &error),
    };
    let current = match selected {
        Some(wid) => profiles.iter().find(|p| p.id == wid).map_or_else(
            || format!("Bound to wallet profile {wid} (metadata missing from catalog)"),
            |p| format!("{} ({}) · {}", p.label, p.id, p.primary_address),
        ),
        None => "No NEP-6 wallet profile bound.".to_string(),
    };
    if node.status.is_active() || node.pid.is_some() {
        return format!(
            "<h2>NEP-6 wallet profile binding</h2>{}{}",
            html::note(&current),
            super::stop_first(
                node,
                "Stop this node before associating or changing its NEP-6 wallet profile.",
            )
        );
    }
    let all_bindings = match state.workspace.list_all_node_wallets() {
        Ok(bindings) => bindings,
        Err(error) => return unreadable_binding("Which instances hold a wallet profile", &error),
    };
    let fleet = match state.workspace.list_nodes() {
        Ok(nodes) => nodes,
        Err(error) => return unreadable_binding("The instance list", &error),
    };
    let name_of = crate::web::fleet::instance_namer(&fleet);
    let options = std::iter::once(r#"<option value="">No wallet bound</option>"#.to_string())
        .chain(profiles.iter().map(|profile| {
            let is_selected = selected == Some(profile.id.as_str());
            if let Some((owner_id, _)) = all_bindings
                .iter()
                .find(|(nid, wid)| nid != &node.id && wid == &profile.id)
            {
                format!(
                    r#"<option value="{}" disabled>{} · {} (bound to {})</option>"#,
                    html::escape(&profile.id),
                    html::escape(&profile.label),
                    html::escape(&profile.primary_address),
                    html::escape(&name_of(owner_id)),
                )
            } else {
                let chosen = if is_selected { " selected" } else { "" };
                format!(
                    r#"<option value="{}"{chosen}>{} · {} ({})</option>"#,
                    html::escape(&profile.id),
                    html::escape(&profile.label),
                    html::escape(&profile.primary_address),
                    html::escape(&profile.id),
                )
            }
        }))
        .collect::<String>();
    let empty_hint = if profiles.is_empty() {
        r#"<div class="muted" style="font-size:12px; margin-bottom:8px;">No validated wallet profiles yet. Import one on <a href="/wallets">Wallets</a>.</div>"#
    } else {
        ""
    };
    format!(
        r#"<h2>NEP-6 wallet profile binding</h2>
{current}
{empty_hint}
<form method="post" action="/nodes/{id}/wallet"><div class="panel"><div class="grid">
<label class="field" for="node-wallet-id"><span>NEP-6 Wallet Profile</span><select id="node-wallet-id" name="wallet_id">{options}</select><span class="help">Metadata reference only: private keys and NEP-6 passphrases are never copied or stored here.</span></label>
</div><div class="form-actions"><button type="submit">Save wallet binding</button></div></div></form>"#,
        current = html::note(&current),
        id = html::urlencoding_lite(&node.id),
    )
}

pub fn signer_binding(
    state: &WebState,
    node: &NodeConfig,
    selected: Option<&SignerKeyRef>,
) -> String {
    let profiles = state.custody().profiles();
    let selected_backend = selected.map(|key| key.backend_id.as_str()).unwrap_or("");
    let selected_key = selected.map(|key| key.key_id.as_str()).unwrap_or("");
    let current = selected.map_or_else(
        || "Unbound — signing duties cannot start.".to_string(),
        |key| match state.custody().registry().backend(&key.backend_id) {
            Ok(backend) => format!(
                "{} ({}) · key {}{}",
                backend.profile().label,
                backend.profile().kind,
                key.key_id,
                if backend.signing_ready() {
                    ""
                } else {
                    " · signing identity missing"
                }
            ),
            Err(_) => format!(
                "Unavailable backend {} · key {} (no fallback)",
                key.backend_id, key.key_id
            ),
        },
    );
    if node.status.is_active() || node.pid.is_some() {
        return format!(
            "<h2>Node signer</h2>{}{}",
            html::note(&current),
            super::stop_first(
                node,
                "A running node has already read its signer identity, so this can only change while it is stopped.",
            )
        );
    }
    let all_leases = match state.workspace.list_all_signer_bindings() {
        Ok(leases) => leases,
        Err(error) => return unreadable_binding("Which instances hold a signer key", &error),
    };
    let fleet = match state.workspace.list_nodes() {
        Ok(nodes) => nodes,
        Err(error) => return unreadable_binding("The instance list", &error),
    };
    let name_of = crate::web::fleet::instance_namer(&fleet);
    let registry = state.custody().registry();
    let sole_keys = registry.sole_key_ids();
    let effective_key = if selected_key.is_empty() {
        sole_keys
            .get(selected_backend)
            .map(String::as_str)
            .unwrap_or("")
    } else {
        selected_key
    };
    let options = std::iter::once(
        r#"<option value="">No signer (signing duties disabled)</option>"#.to_string(),
    )
    .chain(profiles.iter().map(|profile| {
        let is_selected = profile.id == selected_backend;
        let ready_note = if registry
            .backend(&profile.id)
            .map(|backend| backend.signing_ready())
            .unwrap_or(false)
        {
            ""
        } else {
            " · signing identity missing"
        };
        // Only disable the whole profile when its sole key is already leased
        // to another node; multi-key custody services stay selectable.
        let other_owner = sole_keys.get(&profile.id).and_then(|sole| {
            all_leases
                .iter()
                .find(|(nid, b)| nid != &node.id && b.backend_id == profile.id && &b.key_id == sole)
        });
        if let Some((owner_id, _)) = other_owner {
            format!(
                r#"<option value="{}" disabled>🔒 {} · {} (leased to {}){ready_note}</option>"#,
                html::escape(&profile.id),
                html::escape(&profile.label),
                html::escape(profile.kind.label()),
                html::escape(&name_of(owner_id)),
            )
        } else {
            let chosen = if is_selected { " selected" } else { "" };
            format!(
                r#"<option value="{}"{chosen}>{} · {} ({}){ready_note}</option>"#,
                html::escape(&profile.id),
                html::escape(&profile.label),
                html::escape(profile.kind.label()),
                html::escape(&profile.id),
            )
        }
    }))
    .collect::<String>();
    let datalist_options = profiles
        .iter()
        .filter_map(|profile| {
            sole_keys.get(&profile.id).map(|sole| {
                format!(
                    r#"<option value="{}">{} ({})</option>"#,
                    html::escape(sole),
                    html::escape(&profile.label),
                    html::escape(&profile.id),
                )
            })
        })
        .collect::<String>();
    let datalist =
        format!(r#"<datalist id="signer-key-suggestions">{datalist_options}</datalist>"#);
    let key_help = match sole_keys.get(selected_backend) {
        Some(sole) => format!(
            "Leave blank to use {selected_backend}'s only key ({sole}).",
        ),
        None => "The key owned by that backend (leave blank for single-key backends; both values form one durable route).".to_string(),
    };
    // The empty state used to say "configure the signer registry" and stop there:
    // no form, no link, no named mechanism. It now names the setting that
    // declares backends and links the page that manages the registry document.
    let availability = if profiles.is_empty() {
        r#"<div class="notice warn" style="margin-bottom: 16px;">
<strong>No signer backend is available.</strong>
<p class="muted" style="margin: 6px 0 0 0;">NeoNexus reads signer backends from its own process environment or a registry document declared by <code>NEONEXUS_SIGNER_PROFILES_FILE</code> when it starts. Open <a href="/signer/backends">Signer profiles</a> to add a profile to that document and reload it without a restart, or see the loaded backends on <a href="/signer">Security &amp; Signer</a>. This node can be bound to one below.</p>
</div>"#
            .to_string()
    } else {
        String::new()
    };
    format!(
        r#"<h2>Node signer</h2>
{current}
{availability}
<div class="notice" style="border-left: 3px solid #2ec274; background: rgba(46, 194, 116, 0.08); margin-bottom: 16px; padding: 12px;">
    <strong>🔒 Signer Key Isolation Boundary</strong>
    <div class="help" style="margin-top: 4px;">Signer identities are leased exclusively to exactly one node instance. Cross-node key usage, usurpation, and concurrent consensus signing are strictly blocked.</div>
</div>
<form method="post" action="/nodes/{id}/signer"><div class="panel"><div class="grid">
<label class="field" for="node-signer-backend"><span>Signer backend</span><select id="node-signer-backend" name="backend_id">{options}</select><span class="help">Exactly one local wallet, local signer, or NeoOS signer profile. Unavailable/locked profiles are disabled, and profiles marked signing identity missing cannot sign until configured.</span></label>
<label class="field" for="node-signer-key"><span>Key id</span><input class="mono" id="node-signer-key" name="key_id" list="signer-key-suggestions" value="{key}"><span class="help">{key_help}</span></label>
{datalist}
</div><div class="form-actions"><button type="submit">Save signer binding</button></div></div></form>"#,
        current = html::note(&current),
        id = html::urlencoding_lite(&node.id),
        key = html::escape(effective_key),
        key_help = html::escape(&key_help),
    )
}

pub(crate) fn plan_signer_binding(
    state: &WebState,
    node: &NodeConfig,
    backend_id: &str,
    key_id: &str,
) -> anyhow::Result<Option<SignerKeyRef>> {
    anyhow::ensure!(
        state
            .engine_state()
            .repository
            .lab_profile(&node.id)?
            .is_none(),
        "Private labs cannot use external signer bindings"
    );
    let key = match (backend_id.is_empty(), key_id.is_empty()) {
        (true, true) => None,
        (false, _) => {
            let registry = state.custody().registry();
            let backend = registry.backend(backend_id)?;
            let resolved_key_id = if key_id.is_empty() {
                backend.sole_key_id().ok_or_else(|| {
                    anyhow::anyhow!(
                        "signer backend {backend_id} holds multiple keys; specify the key id"
                    )
                })?
            } else {
                key_id.to_string()
            };
            let key = SignerKeyRef::new(backend_id, &resolved_key_id)?;
            // A process-local wallet has exactly one key. Reject a typo at
            // save time; service keys are authoritatively checked by the
            // service on the first dispatch.
            if let Some(local) = backend.local_wallet_signer() {
                let actual = local.key_info();
                if actual.key_id != key.key_id {
                    anyhow::bail!(
                        "local wallet profile {} owns key {}, not {}",
                        key.backend_id,
                        actual.key_id,
                        key.key_id
                    );
                }
            }
            if let Some(local) = backend.local_signer_config() {
                if local.public_key() != key.key_id {
                    anyhow::bail!(
                        "local signer profile {} owns public key {}, not {}",
                        key.backend_id,
                        local.public_key(),
                        key.key_id
                    );
                }
            }
            Some(key)
        }
        (true, false) => {
            anyhow::bail!("signer backend and key id must be set or cleared together")
        }
    };
    if let Some(ref k) = key {
        let all_leases = state.workspace.list_all_signer_bindings()?;
        let fleet = state.workspace.list_nodes()?;
        if let Err(violation) = crate::signing::check_signer_binding_allowed(
            &node.id,
            k,
            &all_leases,
            crate::web::fleet::instance_namer(&fleet),
        ) {
            anyhow::bail!("{violation}");
        }
    }
    Ok(key)
}

pub(crate) fn plan_wallet_binding(
    state: &WebState,
    node: &NodeConfig,
    wallet_id: &str,
) -> anyhow::Result<Option<String>> {
    anyhow::ensure!(
        state
            .engine_state()
            .repository
            .lab_profile(&node.id)?
            .is_none(),
        "Private labs cannot use external wallet profiles"
    );
    anyhow::ensure!(
        wallet_id.is_empty() || node.node_type.family() == crate::types::ChainFamily::NeoN3,
        "NEP-6 profiles require a Neo N3 node"
    );
    let target_wallet = if wallet_id.is_empty() {
        None
    } else {
        let profiles = state.workspace.list_neo_wallet_profiles()?;
        let selected = profiles
            .iter()
            .find(|p| p.id == wallet_id)
            .ok_or_else(|| anyhow::anyhow!("wallet profile {wallet_id} was not found"))?;
        let bindings = state.workspace.list_all_node_wallets()?;
        let fleet = state.workspace.list_nodes()?;
        if let Some((owner_id, _)) = bindings.iter().find(|(nid, wid)| {
            nid != &node.id
                && (wid == wallet_id
                    || profiles.iter().any(|p| {
                        p.id == *wid
                            && (p.primary_address == selected.primary_address
                                || p.wallet_sha256
                                    .eq_ignore_ascii_case(&selected.wallet_sha256))
                    }))
        }) {
            let owner_name = fleet
                .iter()
                .find(|n| &n.id == owner_id)
                .map_or_else(|| owner_id.as_str(), |n| n.name.as_str());
            anyhow::bail!("wallet profile {wallet_id} is already leased to {owner_name}");
        }
        Some(wallet_id.to_string())
    };
    Ok(target_wallet)
}
