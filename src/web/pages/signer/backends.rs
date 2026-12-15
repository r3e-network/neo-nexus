//! Signer profiles page: the loaded backends, the registry document they came
//! from, and the forms that add one without a restart.

use anyhow::{Context, Result};

use crate::web::{html, WebState};

pub(super) fn render(state: &WebState) -> String {
    let custody = state.custody();
    let profiles = custody.profiles();
    let registry = custody.registry();
    let mut unready = Vec::new();
    let rows = profiles
        .iter()
        .map(|profile| {
            let mut roles = Vec::new();
            if registry.console_backend_id() == Some(profile.id.as_str()) {
                roles.push("console");
            }
            if registry.relay_backend_id() == Some(profile.id.as_str()) {
                roles.push("public relay");
            }
            let route = if roles.is_empty() {
                "explicit node binding only".to_string()
            } else {
                roles.join(" + ")
            };
            let encoded = html::urlencoding_lite(&profile.id);
            let route_button = |role: &str, verb: &str, label: &str| {
                format!(
                    r#"<form method="post" action="/signer/backends/{encoded}/route" style="display:inline"><input type="hidden" name="role" value="{role}"><input type="hidden" name="action" value="{verb}"><button class="btn small" type="submit">{label}</button></form>"#
                )
            };
            let mut actions = vec![format!(
                r#"<a class="btn small danger" href="/signer/backends/{encoded}/remove">Remove</a>"#
            )];
            let console_eligible = matches!(
                profile.kind,
                crate::signing::SignerBackendKind::LocalWallet
                    | crate::signing::SignerBackendKind::NeoOsService
            );
            let relay_eligible =
                matches!(profile.kind, crate::signing::SignerBackendKind::NeoOsService);
            if registry.console_backend_id() == Some(profile.id.as_str()) {
                actions.push(route_button("console", "clear", "Clear console"));
            } else if console_eligible {
                actions.push(route_button("console", "set", "Use as console"));
            }
            if registry.relay_backend_id() == Some(profile.id.as_str()) {
                actions.push(route_button("relay", "clear", "Clear relay"));
            } else if relay_eligible {
                actions.push(route_button("relay", "set", "Use as relay"));
            }
            let ready = registry
                .backend(&profile.id)
                .map(|backend| backend.signing_ready())
                .unwrap_or(false);
            if !ready {
                unready.push(profile.id.clone());
            }
            let action = actions.join(" ");
            html::row(&[
                html::cell(&profile.label),
                html::cell(&profile.id),
                html::cell(profile.kind.slug()),
                html::cell(if ready { "ready" } else { "signing identity missing" }),
                html::cell(&route),
                html::raw_cell(&action),
            ])
        })
        .collect::<Vec<_>>();
    let table = if rows.is_empty() {
        html::notice(
            "warn",
            "No signer backend is loaded. Signing duties stay blocked until a backend is declared.",
        )
    } else {
        html::table(&["Label", "Id", "Kind", "Ready", "Route", "Action"], &rows)
    };
    let unready_notice = if unready.is_empty() {
        String::new()
    } else {
        html::notice(
            "warn",
            &format!(
                "Not ready to sign (restricted signing identity missing): {}",
                unready.join(", ")
            ),
        )
    };
    let header = format!(
        "{}{}",
        html::breadcrumb(&[("Signing keys", "/signer"), ("Signer profiles", "")]),
        html::page_head(
            "Signer profiles",
            "Named signing backends, their registry document, and how to extend it without a restart.",
            "",
        )
    );
    let Some(path) = custody.profiles_file() else {
        return format!(
            "{header}{table}{}",
            html::notice(
                "warn",
                "This workbench was not started with NEONEXUS_SIGNER_PROFILES_FILE, so there is no registry document this console can extend or reload. Signer backends are read from the process environment at startup; point NEONEXUS_SIGNER_PROFILES_FILE at a TOML registry document (see docs/signer-profiles.example.toml) and restart NeoNexus to manage profiles here."
            )
        );
    };
    let document = html::escape(&path.display().to_string());
    let reload = r#"<section class="surface"><div class="section-head"><h2>Registry document</h2></div><p class="muted">Reloading reads the document again. A document that no longer parses or opens is refused and the loaded backends stay in place.</p><form method="post" action="/signer/backends/reload"><button type="submit" class="btn">Reload registry</button></form></section>"#;
    let forms = [wallet_form(), local_signer_form(), service_form()].join("");
    format!(
        r#"{header}<p class="muted">Registry document: <code>{document}</code>. Relative paths in a profile resolve against the folder that holds this document.</p>{unready_notice}{table}{reload}{forms}"#
    )
}

/// What stops `id` from being removed from the console, or `None` when it can.
pub(crate) fn removal_blocker(state: &WebState, id: &str) -> Result<Option<String>> {
    let custody = state.custody();
    let profiles = custody.profiles();
    if !profiles.iter().any(|profile| profile.id == id) {
        anyhow::bail!("signer backend {id} is not loaded");
    }
    let registry = custody.registry();
    if registry.console_backend_id() == Some(id) {
        return Ok(Some(format!(
            "{id} is the console route; move the console route in the registry document before removing it"
        )));
    }
    if registry.relay_backend_id() == Some(id) {
        return Ok(Some(format!(
            "{id} is the public relay route; move the relay route in the registry document before removing it"
        )));
    }
    let bindings = state.workspace.list_all_signer_bindings()?;
    let bound = bindings
        .iter()
        .filter(|(_, key)| key.backend_id == id)
        .map(|(node_id, _)| node_id.clone())
        .collect::<Vec<_>>();
    if !bound.is_empty() {
        let nodes = state.workspace.list_nodes()?;
        let names = bound
            .iter()
            .map(|node_id| {
                nodes
                    .iter()
                    .find(|node| &node.id == node_id)
                    .map_or_else(|| node_id.clone(), |node| node.name.clone())
            })
            .collect::<Vec<_>>();
        return Ok(Some(format!(
            "{} node(s) still bind a key from {id}: {}; unbind them before removing this backend",
            bound.len(),
            names.join(", ")
        )));
    }
    if profiles.len() == 1 {
        return Ok(Some(
            "this is the only loaded signer backend; the registry document must keep at least one"
                .to_string(),
        ));
    }
    Ok(None)
}

/// The confirmation step before one signer backend table leaves the document.
pub(super) fn remove_confirmation(state: &WebState, id: &str) -> Result<String> {
    let custody = state.custody();
    let profiles = custody.profiles();
    let profile = profiles
        .iter()
        .find(|profile| profile.id == id)
        .with_context(|| format!("signer backend {id} is not loaded"))?;
    let document = custody.profiles_file().map_or_else(
        || "the registry document".to_string(),
        |path| path.display().to_string(),
    );
    let blocker = removal_blocker(state, id)?;
    let encoded = html::urlencoding_lite(id);
    let detail = format!(
        "Removing {} ({}, {}) deletes its [[backends]] table from {}. Every other table, comment and layout choice is kept; wallet, key and credential files are not touched. Once removed, nodes bound to this backend cannot sign until they are rebound.",
        profile.label,
        profile.id,
        profile.kind.slug(),
        document
    );
    let blocked =
        blocker.map(|reason| html::notice("warn", &format!("Removal is refused: {reason}")));
    let actions = if blocked.is_some() {
        r#"<a class="btn" href="/signer/backends">Back to signer profiles</a>"#.to_string()
    } else {
        format!(
            r#"<form method="post" action="/signer/backends/{encoded}/remove"><button class="danger" type="submit">Remove this backend</button> <a class="btn" href="/signer/backends">Cancel</a></form>"#
        )
    };
    Ok(format!(
        "{}{}{}{}{}",
        html::breadcrumb(&[
            ("Signing keys", "/signer"),
            ("Signer profiles", "/signer/backends"),
            ("Remove", ""),
        ]),
        html::page_head(
            &format!("Remove {}?", profile.label),
            "Nothing has been changed yet.",
            "",
        ),
        html::notice("warn", &detail),
        blocked.unwrap_or_default(),
        actions,
    ))
}

fn wallet_form() -> String {
    r#"<section class="surface"><div class="section-head"><h2>Register a local encrypted wallet</h2><span class="muted">NEP-6 wallet opened by this process. Neo N3 signing only unless a capability is enabled.</span></div>
<form method="post" action="/signer/backends"><input type="hidden" name="kind" value="local-wallet">
<div class="grid">
<label class="field"><span>Backend id</span><input name="id" required placeholder="validator-wallet"></label>
<label class="field"><span>Label</span><input name="label" required placeholder="Validator wallet"></label>
<label class="field"><span>Wallet path</span><input name="wallet_path" required placeholder="wallets/validator.json"></label>
<label class="field"><span>Password file</span><input name="password_file" required placeholder="wallets/validator.txt"></label>
<label class="field"><span>Account (optional)</span><input name="account"></label>
<label class="field"><span>Network</span><input name="network" required placeholder="N3TestNet"></label>
<label class="field"><span>Network magic</span><input name="network_magic" required inputmode="numeric" placeholder="894710606"></label>
<label class="field"><span>Transaction signing</span><select name="allow_transaction"><option value="">enabled (default)</option><option value="false">disabled</option><option value="true">enabled</option></select></label>
<label class="field"><span>Consensus signing</span><select name="allow_consensus"><option value="">disabled (default)</option><option value="true">enabled</option><option value="false">disabled</option></select></label>
<label class="field"><span>Raw signing</span><select name="allow_raw"><option value="">disabled (default)</option><option value="true">enabled</option><option value="false">disabled</option></select></label>
</div>
<button type="submit">Add local wallet backend</button>
</form></section>"#
        .to_string()
}

fn local_signer_form() -> String {
    r#"<section class="surface"><div class="section-head"><h2>Register a locally deployed signer</h2><span class="muted">Native Neo SecureSign gRPC signer on this host. Loopback only.</span></div>
<form method="post" action="/signer/backends"><input type="hidden" name="kind" value="local-signer">
<div class="grid">
<label class="field"><span>Backend id</span><input name="id" required placeholder="local-grpc"></label>
<label class="field"><span>Label</span><input name="label" required placeholder="Local signer"></label>
<label class="field"><span>Endpoint</span><input name="endpoint" required placeholder="http://127.0.0.1:9991"></label>
<label class="field"><span>Public key</span><input name="public_key" required placeholder="03..."></label>
<label class="field"><span>Network magic</span><input name="network_magic" required inputmode="numeric" placeholder="894710606"></label>
</div>
<button type="submit">Add local signer backend</button>
</form></section>"#
        .to_string()
}

fn service_form() -> String {
    r#"<section class="surface"><div class="section-head"><h2>Register a NeoOS signer service</h2><span class="muted">Remote custody over HTTPS. Credential files are paths, never their contents.</span></div>
<form method="post" action="/signer/backends"><input type="hidden" name="kind" value="neo-os-service">
<div class="grid">
<label class="field"><span>Backend id</span><input name="id" required placeholder="custody-eu"></label>
<label class="field"><span>Label</span><input name="label" required placeholder="Custody (EU)"></label>
<label class="field"><span>Service URL</span><input name="url" required placeholder="https://signer.example"></label>
<label class="field"><span>Timeout seconds (optional)</span><input name="timeout_seconds" inputmode="numeric" placeholder="10"></label>
<label class="field"><span>Admin token file</span><input name="admin_token_file" placeholder="secrets/admin.token"></label>
<label class="field"><span>Admin caller id</span><input name="admin_caller_id" placeholder="console"></label>
<label class="field"><span>Admin workload key file</span><input name="admin_workload_key_file" placeholder="secrets/admin.key"></label>
<label class="field"><span>Admin workload subject</span><input name="admin_workload_subject"></label>
<label class="field"><span>Admin origin</span><input name="admin_origin"></label>
<label class="field"><span>Signing token file</span><input name="signing_token_file" placeholder="secrets/signing.token"></label>
<label class="field"><span>Signing caller id</span><input name="signing_caller_id" placeholder="neonexus-signing"></label>
<label class="field"><span>Signing workload key file</span><input name="signing_workload_key_file" placeholder="secrets/signing.key"></label>
<label class="field"><span>Signing workload subject</span><input name="signing_workload_subject"></label>
<label class="field"><span>Node bridge endpoint (optional)</span><input name="endpoint" placeholder="http://127.0.0.1:9991"></label>
<label class="field"><span>Node bridge public key (optional)</span><input name="public_key" placeholder="03..."></label>
<label class="field"><span>Node bridge network magic (optional)</span><input name="network_magic" inputmode="numeric" placeholder="894710606"></label>
</div>
<button type="submit">Add signer service backend</button>
</form></section>"#
        .to_string()
}
