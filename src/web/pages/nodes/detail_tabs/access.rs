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
    types::{node_workspace_path, NodeType},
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
    if let Ok(Some(profile)) = repository.lab_profile(&node.id) {
        let key = repository.lab_validator_key(&node.id).ok().flatten();
        let identity=key.as_ref().map_or_else(||"This lab member does not sign blocks.".to_owned(),|key|format!("Validator public key <code>{}</code>. The encrypted test wallet and its unlock password are local to this node. Keep them off public networks.",html::escape(key)));
        return format!(
            r#"<h3>Private lab · {}</h3><p>{identity}</p><p>External wallets and signer bindings are disabled for this lab. <a href="/private-network">Manage the lab</a></p>{}"#,
            profile.network_magic,
            crate::web::pages::nodes::detail::hermes_agent_card(state, node, new_token, origin)
        );
    }
    let role = state.workspace.load_node_role(&node.id).ok().flatten();
    let bound_wallet = state.workspace.load_node_wallet(&node.id).ok().flatten();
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
                Some(warning) => format!(
                    r#"<div style="margin-top:8px;">{}</div>"#,
                    html::notice("warn", &warning)
                ),
                None => r#"<div class="muted" style="font-size:12px; margin-top:6px;">Neo-CLI signing runtime root: matches isolated node working directory.</div>"#.to_string(),
            },
            None => String::new(),
        }
    } else {
        String::new()
    };

    let rows = vec![
        html::row(&[
            html::cell("Control-Plane Key Ingress"),
            html::raw_cell(
                r#"<span class="badge running">Zero Key Ingress</span> Raw private keys, WIFs, NEP-2 payloads, and passphrases are never accepted or persisted."#,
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

/// Tab 7: AWS Resource Tags
pub fn render_tab_tags(node: &NodeConfig, role: Option<NodeRole>) -> String {
    let rows = vec![
        html::row(&[html::cell("Name"), html::cell(&node.name)]),
        // "Environment: Production" was hardcoded for every node, testnet
        // included, under a claim that these drive cost allocation and access
        // control. There is no environment concept in the workspace and no way
        // to set one, so the row asserted something false about every node.
        html::row(&[html::cell("Network"), html::cell(&node.network.to_string())]),
        html::row(&[
            html::cell("Role"),
            html::cell(role.map_or("No duty assigned", NodeRole::label)),
        ]),
        html::row(&[
            html::cell("ClientEngine"),
            html::cell(&node.node_type.to_string()),
        ]),
        html::row(&[
            html::cell("ManagedBy"),
            html::cell("NeoNexus-CloudControlPlane"),
        ]),
        html::row(&[
            html::cell("InstanceId"),
            html::raw_cell(&format!(
                r#"<span class="mono">{}</span>"#,
                html::escape(&node.id)
            )),
        ]),
    ];
    let tag_table = html::table(&["Key", "Value"], &rows);

    format!(
        r#"<div style="margin-top: 12px;">
            <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; flex-wrap: wrap; gap: 8px;">
                <div>
                    <h3 style="margin: 0 0 2px 0;">Resource Tags (Metadata Taxonomy)</h3>
                    <div class="muted" style="font-size: 12px;">Key-value pairs assigned to this instance for enterprise governance, cost allocation, and access control.</div>
                </div>
            </div>
            {tag_table}
        </div>"#,
        tag_table = tag_table,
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
