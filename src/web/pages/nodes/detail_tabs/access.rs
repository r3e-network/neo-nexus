//! The security, tags and IaC tabs.

use crate::web::pages::nodes::{
    binding::{signer_binding, wallet_binding},
    iac_spec::iac_spec_card,
};
use crate::{
    agents::HermesAgentAssociation,
    core::node::NodeConfig,
    roles::NodeRole,
    signing::{SignerBackendKind, SignerKeyRef},
    types::{node_workspace_path, NodeLabels, NodeType},
    web::{html, WebState},
};

/// Tab 5: Security & Signer Posture View
pub fn render_tab_security(
    state: &WebState,
    node: &NodeConfig,
    signer: Option<&SignerKeyRef>,
    new_token: Option<&str>,
    origin: Option<&str>,
) -> String {
    let repository = state.engine_state().repository;
    // A lab profile that could not be read is not a node outside the lab: the
    // fall-through below renders the ordinary posture — no duty, no bound
    // wallet — while a lab member disables external wallets and signer
    // bindings. The read failure is shown instead.
    let lab_profile = match repository.lab_profile(&node.id) {
        Ok(profile) => profile,
        Err(error) => {
            return unreadable(
                state,
                node,
                "the private lab profile",
                &error,
                new_token,
                origin,
            )
        }
    };
    if let Some(profile) = lab_profile {
        let key = repository.lab_validator_key(&node.id);
        let identity = match key {
            Ok(Some(key)) => format!("Validator public key <code>{}</code>. The encrypted test wallet and its unlock password are local to this node. Keep them off public networks.", html::escape(&key)),
            Ok(None) => "This lab member does not sign blocks.".to_owned(),
            // A stored profile that no longer parses, or a position outside
            // the committee, says nothing about whether this member signs.
            // Reading it as "does not sign" would state the opposite of the
            // fact this tab exists to show.
            Err(error) => format!(
                "Whether this lab member signs blocks could not be read: {}. Fix the stored lab profile before trusting this tab.",
                html::escape(&error.to_string())
            ),
        };
        return format!(
            r#"<h3>Private lab · {}</h3><p>{identity}</p><p>External wallets and signer bindings are disabled for this lab. <a href="/private-network">Manage the lab</a></p>{}"#,
            profile.network_magic,
            crate::web::pages::nodes::detail::hermes_agent_card(state, node, new_token, origin)
        );
    }
    // Both are rendered as absence — "no duty assigned", "no NEP-6 wallet
    // profile bound" — so a failed read would state the opposite of the fact
    // this tab exists to show.
    let role = match state.workspace.load_node_role(&node.id) {
        Ok(role) => role,
        Err(error) => return unreadable(state, node, "the node duty", &error, new_token, origin),
    };
    let bound_wallet = match state.workspace.load_node_wallet(&node.id) {
        Ok(wallet) => wallet,
        Err(error) => {
            return unreadable(
                state,
                node,
                "the bound wallet profile",
                &error,
                new_token,
                origin,
            )
        }
    };
    let posture_html = render_key_protection_posture(state, node, role, signer);
    let signer_html = signer_binding(state, node, signer);
    let wallet_html = wallet_binding(state, node, bound_wallet.as_deref());
    let hermes_html =
        crate::web::pages::nodes::detail::hermes_agent_card(state, node, new_token, origin);

    format!(
        r#"<div style="margin-top: 12px;">
            <div style="margin-bottom: 16px;">
                {posture_html}
            </div>
            <div style="margin-bottom: 16px;">
                {signer_html}
            </div>
            <div style="margin-bottom: 16px;">
                {wallet_html}
            </div>
            <div>
                {hermes_html}
            </div>
        </div>"#,
    )
}

fn render_key_protection_posture(
    state: &WebState,
    node: &NodeConfig,
    role: Option<NodeRole>,
    signer: Option<&SignerKeyRef>,
) -> String {
    let backend_posture = match signer {
        None => r#"<span class="badge stopped">Unbound</span> No signer key bound; consensus/oracle signing duties are blocked."#.to_string(),
        Some(key_ref) => match state.custody().registry().backend(&key_ref.backend_id) {
            Ok(backend) => {
                let kind = backend.profile().kind;
                let enc_key = html::urlencoding_lite(&key_ref.key_id);
                match kind {
                    SignerBackendKind::NeoOsService => format!(
                        r#"<span class="badge running">Remote Custody (NeoOS Signer)</span> Keys remain isolated outside NeoNexus · <a href="/signer/keys/{enc_key}">Key policy</a> · <a href="/signer?tab=audit&key={enc_key}">Tx audit</a>"#
                    ),
                    SignerBackendKind::LocalSigner => {
                        r#"<span class="badge running">Local Signer Process</span> Private key handled by external local gRPC signer plugin."#.to_string()
                    }
                    SignerBackendKind::LocalWallet => {
                        r#"<span class="badge stopped">Local Encrypted Wallet</span> Development posture — decrypted key resides inside node process; prefer NeoOS Signer for production."#.to_string()
                    }
                }
            }
            Err(_) => format!(
                r#"<span class="badge error">Unavailable Backend</span> Profile <code>{}</code> missing from custody registry."#,
                html::escape(&key_ref.backend_id)
            ),
        },
    };

    let runtime_root_check = if node.node_type == NodeType::NeoCli {
        let working_dir = node_workspace_path(state.workspace_child_dir("nodes"), &node.id).ok();
        match working_dir.as_deref() {
            Some(dir) => match crate::core::node_signer::check_neo_cli_signing_runtime_root(
                node, role, dir,
            ) {
                Some(warning) => {
                    let remedy = if crate::core::node_signer::supports_per_node_runtime(role) {
                        format!(
                            r#"<div style="margin-top:8px;"><a class="btn small" href="/nodes/{}/runtime-root">Prepare per-node runtime</a></div>"#,
                            html::urlencoding_lite(&node.id)
                        )
                    } else {
                        String::new()
                    };
                    format!(
                        r#"<div style="margin-top:8px;">{}{remedy}</div>"#,
                        html::notice("warn", &warning)
                    )
                }
                None => r#"<div class="muted" style="font-size:12px; margin-top:6px;">Neo-CLI signing runtime root: matches isolated node working directory.</div>"#.to_string(),
            },
            None => String::new(),
        }
    } else {
        String::new()
    };

    let rows = vec![
        // This row claimed "Zero Key Ingress": that raw private keys, WIFs, NEP-2
        // payloads and passphrases are never accepted or persisted. Two of the
        // four were wrong. A signer wallet must carry an encrypted NEP-2 key —
        // that is what wallet validation requires — and a wallet's unlock
        // password is accepted for a node that signs with it and written into
        // that node's managed config, because the client reads it from there.
        html::row(&[
            html::cell("Key material this workspace accepts"),
            html::cell(
                "A wallet that carries a plaintext private key, a WIF, or any password, mnemonic or seed inside the file is refused by validation and cannot be imported. A signer wallet must carry an encrypted NEP-2 account key. Its unlock password is accepted when a node signs with that wallet and is written into that node's managed configuration file, which is owner-only, because the client reads it from there; the workspace database never stores it.",
            ),
        ]),
        html::row(&[
            html::cell("Lease Isolation Boundary"),
            html::raw_cell(
                r#"<span class="badge running">1:1 Exclusive</span> Every signer key and NEP-6 wallet binding is locked to at most one instance."#,
            ),
        ]),
        html::row(&[
            html::cell("Custody & Signer Posture"),
            html::raw_cell(&backend_posture),
        ]),
        html::row(&[
            html::cell("On-Disk & Output Redaction"),
            html::cell("Logs, API responses, and generated config previews redact secret tokens; sensitive workspace files enforce restrictive permissions."),
        ]),
    ];

    format!(
        r#"<div class="panel" style="padding: 14px; border: 1px solid var(--line); border-radius: 6px;">
            <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 8px; flex-wrap: wrap; gap: 8px;">
                <strong style="font-size: 14px;">Private Key Protection Posture</strong>
                <a class="btn small" href="/signer?tab=audit">Custody Audit</a>
            </div>
            {table}
            {runtime_root_check}
        </div>"#,
        table = html::table(&["Control", "Posture"], &rows),
    )
}

/// The security tab when a read it depends on failed.
///
/// The tab's whole job is to say what is bound to this node, and it renders
/// absence as a fact. A read that failed is therefore not an absence, and the
/// tab says so instead of rendering a posture nobody observed.
fn unreadable(
    state: &WebState,
    node: &NodeConfig,
    subject: &str,
    error: &anyhow::Error,
    new_token: Option<&str>,
    origin: Option<&str>,
) -> String {
    format!(
        r#"<div class="panel"><h3>Security &amp; Signer Posture</h3><p>{} could not be read: {}. This tab reports absence as a fact, so it is not rendered from a read that failed. Reload once the workspace can be read.</p>{}</div>"#,
        html::escape(subject),
        html::escape(&error.to_string()),
        crate::web::pages::nodes::detail::hermes_agent_card(state, node, new_token, origin)
    )
}

/// Tab 7: grouping labels stored in the workspace.
///
/// Environment, owner and tags are real operator-supplied metadata now. The
/// tab used to show a hardcoded "Production" environment and a borrowed
/// cloud control-plane name for every node, neither of which existed.
pub fn render_tab_tags(node: &NodeConfig, role: Option<NodeRole>, labels: &NodeLabels) -> String {
    let environment = if labels.environment.is_empty() {
        "<span class=\"muted\">Not set</span>".to_string()
    } else {
        html::escape(&labels.environment)
    };
    let owner = if labels.owner.is_empty() {
        "<span class=\"muted\">Not set</span>".to_string()
    } else {
        html::escape(&labels.owner)
    };
    let tags = if labels.tags.is_empty() {
        "<span class=\"muted\">None</span>".to_string()
    } else {
        labels
            .tags
            .iter()
            .map(|tag| {
                format!(
                    r#"<span class="badge" style="background: rgba(255,255,255,0.06);">#{}</span>"#,
                    html::escape(tag)
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let rows = vec![
        html::row(&[html::cell("Name"), html::cell(&node.name)]),
        html::row(&[html::cell("Network"), html::cell(&node.network.to_string())]),
        html::row(&[
            html::cell("Role"),
            html::cell(role.map_or("No duty assigned", NodeRole::label)),
        ]),
        html::row(&[
            html::cell("ClientEngine"),
            html::cell(&node.node_type.to_string()),
        ]),
        html::row(&[html::cell("Environment"), html::raw_cell(&environment)]),
        html::row(&[html::cell("Owner"), html::raw_cell(&owner)]),
        html::row(&[html::cell("Tags"), html::raw_cell(&tags)]),
        html::row(&[
            html::cell("InstanceId"),
            html::raw_cell(&format!(
                r#"<span class="mono">{}</span>"#,
                html::escape(&node.id)
            )),
        ]),
    ];
    let tag_table = html::table(&["Key", "Value"], &rows);
    let encoded = html::urlencoding_lite(&node.id);

    format!(
        r#"<div style="margin-top: 12px;">
            <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; flex-wrap: wrap; gap: 8px;">
                <div>
                    <h3 style="margin: 0 0 2px 0;">Grouping Labels</h3>
                    <div class="muted" style="font-size: 12px;">Stored in this workspace and shown on the instance list. Labels group and filter instances; they do not change runtime flags, permissions or budgets.</div>
                </div>
            </div>
            <form method="post" action="/nodes/{encoded}/labels" style="display: flex; align-items: flex-end; gap: 12px; flex-wrap: wrap; margin-bottom: 14px;">
                <label style="display: flex; flex-direction: column; gap: 4px; font-size: 12px;">Environment
                    <input name="environment" maxlength="64" value="{environment_value}" placeholder="production" style="min-width: 160px;">
                </label>
                <label style="display: flex; flex-direction: column; gap: 4px; font-size: 12px;">Owner
                    <input name="owner" maxlength="64" value="{owner_value}" placeholder="team-name" style="min-width: 160px;">
                </label>
                <label style="display: flex; flex-direction: column; gap: 4px; font-size: 12px;">Tags
                    <input name="tags" maxlength="600" value="{tags_value}" placeholder="validator, eu-west" style="min-width: 220px;">
                </label>
                <button class="btn primary" type="submit">Save labels</button>
            </form>
            {tag_table}
        </div>"#,
        tag_table = tag_table,
        environment_value = html::escape(&labels.environment),
        owner_value = html::escape(&labels.owner),
        tags_value = html::escape(&labels.tags_text()),
    )
}

/// Tab 8: Launch Templates & IaC Export
pub fn render_tab_iac(
    node: &NodeConfig,
    role: Option<NodeRole>,
    signer: Option<&SignerKeyRef>,
    assoc: &HermesAgentAssociation,
) -> String {
    iac_spec_card(node, role, signer, Some(assoc))
}
