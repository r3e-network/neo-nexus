//! The instance summary ribbon and the details tab.

use crate::{
    core::node::NodeConfig,
    roles::NodeRole,
    signing::SignerKeyRef,
    web::{html, WebState},
};

/// Node summary card renderer.
pub fn summary_banner(
    node: &NodeConfig,
    role: Option<NodeRole>,
    signer: Option<&SignerKeyRef>,
    // `None` when the stored lab profile could not be read.
    lab_validator: Option<bool>,
    restart_held: bool,
    quarantined: bool,
    p2p_bind: Option<crate::config::P2pBind>,
) -> String {
    let rpc_text = if node.rpc_port == 0 {
        "Disabled".to_string()
    } else {
        format!("http://127.0.0.1:{}", node.rpc_port)
    };
    let p2p_text = match p2p_bind {
        Some(crate::config::P2pBind::Loopback) => format!("127.0.0.1:{}", node.p2p_port),
        Some(crate::config::P2pBind::AllInterfaces) => {
            format!(":{} (all interfaces)", node.p2p_port)
        }
        Some(crate::config::P2pBind::ClientDefault) => {
            format!(":{} (client default bind)", node.p2p_port)
        }
        None => format!(":{} (bind unknown)", node.p2p_port),
    };
    // `None` is not `Observer`. Observer is a real, separately selectable duty
    // with real plugin effects, and substituting it for "no duty assigned"
    // meant an operator who chose the "P2P Gossip Relay" preset — which
    // resolves to no duty at all — saw a node described as an Observer, then
    // found the editor pre-selecting a different duty again on reopen.
    let role_label = role.map_or("No duty assigned", NodeRole::label);
    let instance_type = format!(
        "{}-{}",
        node.node_type,
        role.map(|r| r.slug()).unwrap_or("node")
    );
    let signer_text = match signer {
        Some(s) => format!("{}/{}", s.backend_id, s.key_id),
        None if lab_validator == Some(true) => "Private lab validator wallet".to_string(),
        None if lab_validator.is_none() => {
            "Could not be read — the stored lab profile is invalid".to_string()
        }
        None => "Unassigned".to_string(),
    };

    let status_class = match node.status {
        crate::types::NodeStatus::Running => "running",
        crate::types::NodeStatus::Starting => "starting",
        crate::types::NodeStatus::Stopped => "stopped",
        crate::types::NodeStatus::Error => "danger",
    };

    // The two badges beside the status pill named a zone and a VPC — the same
    // strings for every node, on a product that runs every node as a local
    // child process. There is no zone and no VPC; what there is, is a client
    // and a chain, so that is what they carry.
    format!(
        r#"<div class="panel aws-summary-card" style="margin-bottom: 16px; padding: 16px 20px; background: var(--panel-2); border: 1px solid var(--line); border-radius: 8px;">
            <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 14px; border-bottom: 1px solid var(--line); padding-bottom: 10px; flex-wrap: wrap; gap: 8px;">
                <div style="display: flex; align-items: center; gap: 10px;">
                    <span class="status-dot {status_class}" style="width: 10px; height: 10px;"></span>
                    <h2 style="margin: 0; font-size: 16px;">Instance Summary: <span class="mono" style="color: var(--jade);">{id}</span> ({name})</h2>
                </div>
                <div style="display: flex; gap: 6px; align-items: center; flex-wrap: wrap;">
                    <span class="badge {status_class}">● {status}</span>
                    {held_badge}{quarantined_badge}
                    <span class="badge" style="background: rgba(255,255,255,0.06);">{client}</span>
                    <span class="badge" style="background: rgba(255,255,255,0.06);">{network}</span>
                </div>
            </div>
            <div class="grid" style="grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 14px;">
                <div>
                    <div class="muted" style="font-size: 11px; text-transform: uppercase; font-weight: 600; margin-bottom: 4px;">Instance ID</div>
                    <div class="mono" style="font-size: 13px; font-weight: 500;">{id}</div>
                </div>
                <div>
                    <div class="muted" style="font-size: 11px; text-transform: uppercase; font-weight: 600; margin-bottom: 4px;">Profile Signature</div>
                    <div style="font-size: 13px; font-weight: 500;">{instance_type}</div>
                </div>
                <div>
                    <div class="muted" style="font-size: 11px; text-transform: uppercase; font-weight: 600; margin-bottom: 4px;">Role Profile</div>
                    <div style="font-size: 13px; font-weight: 500;">{role_label}</div>
                </div>
                <div>
                    <div class="muted" style="font-size: 11px; text-transform: uppercase; font-weight: 600; margin-bottom: 4px;">Local RPC</div>
                    <div class="mono" style="font-size: 12px;">{rpc_text}</div>
                </div>
                <div>
                    <div class="muted" style="font-size: 11px; text-transform: uppercase; font-weight: 600; margin-bottom: 4px;">Local P2P</div>
                    <div class="mono" style="font-size: 12px;">{p2p_text}</div>
                </div>
                <div>
                    <div class="muted" style="font-size: 11px; text-transform: uppercase; font-weight: 600; margin-bottom: 4px;">Signing identity</div>
                    <div class="mono" style="font-size: 12px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;" title="{signer_title}">{signer_text}</div>
                </div>
            </div>
        </div>"#,
        id = html::escape(&node.id),
        name = html::escape(&node.name),
        status_class = status_class,
        status = node.status.label(),
        held_badge = if restart_held {
            r#"<span class="badge stopped">Restart held</span>"#
        } else {
            ""
        },
        quarantined_badge = if quarantined {
            r#"<span class="badge error">Quarantined</span>"#
        } else {
            ""
        },
        client = html::escape(&node.node_type.to_string()),
        network = html::escape(&node.network.to_string()),
        instance_type = html::escape(&instance_type),
        role_label = html::escape(role_label),
        rpc_text = html::escape(&rpc_text),
        p2p_text = html::escape(&p2p_text),
        signer_title = html::escape(&signer_text),
        signer_text = html::escape(&signer_text),
    )
}

/// Tab 1: General Details View
pub fn render_tab_details(state: &WebState, node: &NodeConfig, role: Option<NodeRole>) -> String {
    let rpc_value = if node.rpc_port == 0 {
        "Disabled in managed configuration".to_string()
    } else {
        node.rpc_port.to_string()
    };
    // WebSocket does not depend on the HTTP RPC port: Neo X clients open a
    // configured WS listener even when HTTP RPC is disabled. Reporting the
    // configured WS port as Disabled whenever the RPC port is zero hid a real
    // listener from the details tab.
    let ws_value = node
        .ws_port
        .map_or_else(|| "Not configured".to_string(), |port| port.to_string());
    // The same redaction the launch log and the support bundle apply to this
    // exact expression. Node arguments are operator-supplied, so a `--password`
    // or `--wif` lands here, and this page is served to any session.
    let command = crate::argv::format_command(
        &node.binary_path,
        &crate::redaction::redact_sensitive_args(&node.args),
    );
    // A custom --datadir or an operator-supplied config file decides where the
    // chain lives; showing the path this workspace resolves makes a misdirected
    // snapshot or backup visible before it happens, and says plainly when the
    // path belongs to a file NeoNexus does not read.
    let data_directory =
        match crate::types::node_workspace_path(state.workspace_child_dir("nodes"), &node.id) {
            Ok(workspace) if crate::snapshots::node_data_dir_is_known(node) => {
                crate::snapshots::resolve_node_data_dir(node, &workspace)
                    .display()
                    .to_string()
            }
            Ok(_) => "Defined by an external config file; NeoNexus cannot resolve it".to_string(),
            Err(error) => format!("could not be resolved ({error})"),
        };

    let facts = [
        ("Instance Identifier", node.id.clone()),
        ("Instance Name", node.name.clone()),
        ("Client Engine", node.node_type.to_string()),
        ("Network Topology", node.network.to_string()),
        ("Chain Data Directory", data_directory),
        ("Storage Engine Driver", node.storage_engine.to_string()),
        ("Binary Image Path", node.binary_path.display().to_string()),
        (
            "Client Release Version",
            if node.runtime_version.is_empty() {
                "native-latest".to_string()
            } else {
                node.runtime_version.clone()
            },
        ),
        ("JSON-RPC 2.0 Port", rpc_value),
        ("P2P Mesh Port", node.p2p_port.to_string()),
        ("WebSocket Port", ws_value),
        (
            "Host Process ID (PID)",
            node.pid
                .map_or_else(|| "Not running / Supervised".to_string(), |p| p.to_string()),
        ),
        // These read "x86_64 Native Sandbox" and "NeoNexus Workbench Daemon"
        // over a plain `Command::new(binary_path)`. There is no sandbox and no
        // hypervisor — the client runs as a child process with this user's
        // privileges — and on an arm64 host the architecture was also simply
        // wrong. That combination materially changes an operator's threat model
        // for an untrusted client binary, which is the one place a console must
        // not flatter itself.
        (
            "How it runs",
            format!(
                "child process of NeoNexus on this host, {}, with this user's privileges",
                std::env::consts::ARCH
            ),
        ),
    ];
    let rows = facts
        .iter()
        .map(|(label, value)| html::row(&[html::cell(label), html::cell(value)]))
        .collect::<Vec<_>>();
    let table = html::table(&["Attribute", "Configuration Value"], &rows);

    let preflight_section = render_preflight_section(node);
    let runtime_switch_section = render_runtime_switch_section(state, node);
    let identity_duty_section = render_identity_duty_section(node, role);

    format!(
        r#"<div style="margin-top: 12px;">
            <h3>Instance Attributes</h3>
            {table}
            <h3 style="margin-top: 18px;">Binary Preflight &amp; Version Control</h3>
            {preflight_section}
            {runtime_switch_section}
            <h3 style="margin-top: 18px;">Identity &amp; Duty Control</h3>
            {identity_duty_section}
            <h3 style="margin-top: 18px;">Host Process Launch Command</h3>
            {command}
        </div>"#,
        table = table,
        preflight_section = preflight_section,
        runtime_switch_section = runtime_switch_section,
        identity_duty_section = identity_duty_section,
        command = html::text_block(&command),
    )
}

fn render_preflight_section(node: &NodeConfig) -> String {
    let report = crate::preflight::inspect_node_binary(node);
    let badge_cls = if report.has_blockers() {
        "error"
    } else if report.has_warnings() {
        "stopped"
    } else {
        "running"
    };
    let resolved = report.resolved_path.as_ref().map_or_else(
        || "Not resolved on PATH or disk".to_string(),
        |p| p.display().to_string(),
    );
    let rows = report
        .checks
        .iter()
        .map(|check| {
            let sev_cls = match check.severity {
                crate::preflight::PreflightSeverity::Critical => "error",
                crate::preflight::PreflightSeverity::Warning => "stopped",
                crate::preflight::PreflightSeverity::Info
                | crate::preflight::PreflightSeverity::Pass => "running",
            };
            html::row(&[
                html::cell(check.title),
                html::raw_cell(&format!(
                    r#"<span class="badge {sev_cls}">{}</span>"#,
                    html::escape(check.severity.label())
                )),
                html::cell(&check.detail),
            ])
        })
        .collect::<Vec<_>>();
    let checks_table = html::table(&["Check", "Status", "Detail"], &rows);
    format!(
        r#"<div class="panel" style="padding: 14px; border: 1px solid var(--line); border-radius: 6px; margin-bottom: 14px;">
            <div style="display: flex; justify-content: space-between; align-items: center; flex-wrap: wrap; gap: 8px; margin-bottom: 10px;">
                <div><strong>Binary preflight:</strong> <span class="badge {badge_cls}">{status}</span></div>
                <span class="mono muted" style="font-size: 11px;">{resolved}</span>
            </div>
            {checks_table}
        </div>"#,
        status = html::escape(report.status_label()),
        resolved = html::escape(&resolved),
    )
}

fn render_runtime_switch_section(state: &WebState, node: &NodeConfig) -> String {
    // A failed read is not an empty list. The panel's own sentence — "no
    // compatible runtime is installed" — would send an operator to reinstall
    // a package that is already there, and the switch dropdown would vanish.
    // The schedule note below already models the right answer for its own
    // failed read.
    let all_installations = match state.workspace.list_runtime_installations() {
        Ok(installations) => installations,
        Err(error) => {
            return format!(
                r#"<div class="panel" style="padding: 14px; border: 1px solid var(--line); border-radius: 6px;">
                <strong>Installed Runtimes</strong>
                <div class="muted" style="font-size: 12px; margin-top: 4px;">{note}</div>
            </div>"#,
                note = html::notice(
                    "warn",
                    &format!(
                        "The installed runtimes could not be read ({error}), so this panel cannot say which of them are compatible with this instance or offer to switch to one. It does not mean none is installed."
                    ),
                ),
            );
        }
    };
    let platform = crate::runtime::RuntimePlatform::current();
    let upgrade_plan = crate::runtime::RuntimePackageManager::plan_node_upgrade(
        node,
        &all_installations,
        &platform,
    );
    // A schedule that could not be read is not an absent schedule: the note
    // says so instead of rendering nothing.
    let policy = state.workspace.load_runtime_upgrade_policy();
    let mut policy_note = match &policy {
        Ok(policy) => format!(
            r#"<div class="muted" style="font-size: 11px; margin-top: 6px;">Fleet upgrade schedule: {} · <a href="/settings">Settings</a> · <a href="/runtimes">Manage runtimes</a></div>"#,
            html::escape(&policy.describe())
        ),
        Err(error) => format!(
            r#"<div class="muted" style="font-size: 11px; margin-top: 6px;">Fleet upgrade schedule could not be read ({error}), so this panel cannot say whether scheduled upgrades would apply.</div>"#,
            error = html::escape(&format!("{error:#}"))
        ),
    };
    let repo = state.engine_state().repository;
    let review = repo.upgrade_review(&node.id);
    match &review {
        Ok(Some(review)) => policy_note.push_str(&format!(
            r#"<p role="status">{}</p>"#,
            html::escape(&review.summary())
        )),
        Err(_) => policy_note.push_str("<p>Upgrade verification status unavailable.</p>"),
        Ok(None) => {}
    }
    // An unfinished acceptance holds scheduled upgrades for the whole network,
    // so the panel that reports the hold has to offer the way out of it too.
    let awaiting = matches!(&review, Ok(Some(review)) if review.pending());
    let abandon = if awaiting {
        r#"<button class="btn small" name="question" value="abandon upgrade review">Abandon upgrade checks</button>"#
    } else {
        ""
    };
    let pin = repo.runtime_pin(&node.id);
    let (pin_label, pin_action, pin_button) = match &pin {
        Ok(Some(_)) => (
            "Version pinned · excluded from scheduled upgrades",
            "unpin version",
            "Review unpin",
        ),
        Ok(None) => ("Version unpinned", "pin version", "Review pin"),
        Err(_) => ("Pin status unavailable", "version history", "Check status"),
    };
    policy_note.push_str(&format!(r#"<form method="post" action="/assistant" style="display:flex;flex-wrap:wrap;align-items:center;gap:8px;margin-top:10px">
        <input type="hidden" name="node" value="{}">
        <strong>{pin_label}</strong>
        <button class="btn small" name="question" value="upgrade review">Upgrade checks</button>
        <button class="btn small" name="question" value="version history">Version history</button>
        <button class="btn small" name="question" value="plan rollback">Preview rollback</button>
        <button class="btn small" name="question" value="{pin_action}">{pin_button}</button>
        {abandon}
        </form><div class="muted">Review changes in Assistant. Downgrades and rollbacks pin the version. Switching binaries does not restore chain data.</div>"#,html::escape(&node.id)));
    if awaiting {
        policy_note.push_str(r#"<div class="muted">An unfinished acceptance holds scheduled upgrades for this network. Abandoning it releases that hold and keeps the evidence; it does not verify the new runtime.</div>"#);
    }
    // A newer compatible package being installed is a fact; that it will be
    // applied is not. A pinned node, a node held back by another node's
    // unfinished acceptance and a workspace with the schedule off all have the
    // package and none of them will be upgraded, so the badge said the
    // opposite of what the rest of this panel states.
    let held = crate::core::chain_comparison::upgrade::report(&repo, node, false)
        .ok()
        .map(|report| report["network_hold"].is_object());
    let upgrade_banner = upgrade_plan
        .as_ref()
        .map_or_else(String::new, |plan| {
            let versions = format!(
                "{} → {}",
                html::escape(&plan.from_version),
                html::escape(&plan.to_version)
            );
            let why = match (&pin, held, policy.as_ref().ok().map(|policy| policy.enabled)) {
                (Ok(Some(_)), _, _) => Some(
                    "This node's version is pinned, so no scheduled upgrade will apply it. Unpin it or switch the runtime yourself.",
                ),
                (_, Some(true), _) => Some(
                    "Another node on this network has not finished its upgrade acceptance, so this node's scheduled upgrade is held back.",
                ),
                (_, _, Some(false)) => Some(
                    "The fleet upgrade schedule is off, so nothing will apply it automatically.",
                ),
                (Err(_), _, _) | (_, None, _) | (_, _, None) => Some(
                    "Whether a scheduled upgrade would apply it could not be determined.",
                ),
                _ => None,
            };
            match why {
                Some(why) => format!(
                    r#"<div style="margin-bottom: 8px;"><span class="badge">Newer package installed: {versions}</span><div class="muted" style="font-size: 11px; margin-top: 4px;">{why}</div></div>"#
                ),
                None => format!(
                    r#"<div style="margin-bottom: 8px;"><span class="badge running">Upgrade available: {versions}</span></div>"#
                ),
            }
        });
    let compatible: Vec<_> = all_installations
        .into_iter()
        .filter(|inst| {
            inst.node_type == node.node_type
                && inst.platform == platform
                && crate::config::check_public_runtime(node.node_type, node.network, &inst.version)
                    .is_ok()
        })
        .collect();
    if compatible.is_empty() {
        return format!(
            r#"<div class="panel" style="padding: 14px; border: 1px solid var(--line); border-radius: 6px;">
                <strong>Installed Runtimes ({node_type})</strong>
                <div class="muted" style="font-size: 12px; margin-top: 4px;">No compatible {node_type} runtime is installed for this network. <a href="/runtimes">Install one on Runtimes</a>.</div>
                {policy_note}
            </div>"#,
            node_type = html::escape(&node.node_type.to_string()),
        );
    }
    let options = compatible
        .iter()
        .map(|inst| {
            // Only the package this node is actually registered to is a no-op.
            // A reinstall can leave the same path holding a different file, and
            // hiding that option is what turns a repairable node into a dead end.
            // An unreadable history enables the option rather than guessing: the
            // server re-checks the binding when the switch is applied.
            let selected = if matches!(
                crate::core::runtime_change::already_bound(&repo, node, inst),
                Ok(true)
            ) {
                " disabled"
            } else {
                ""
            };
            format!(
                r#"<option value="{id}"{selected}>{version} · {id} · {signature}</option>"#,
                signature = if inst.signature_verified {
                    "Package signature verified"
                } else {
                    "Package signature unverified"
                },
                id = html::escape(&inst.package_id),
                version = html::escape(&inst.version),
            )
        })
        .collect::<Vec<_>>()
        .join("");
    let enc_id = html::urlencoding_lite(&node.id);
    let disabled_attr = if node.status.is_active() || node.pid.is_some() {
        " disabled"
    } else {
        ""
    };
    let stop_hint = if disabled_attr.is_empty() {
        String::new()
    } else {
        r#" <span class="muted" style="font-size: 11px;">(Stop node before switching runtime)</span>"#.to_string()
    };
    format!(
        r#"<div class="panel" style="padding: 14px; border: 1px solid var(--line); border-radius: 6px;">
            {upgrade_banner}
            <form method="post" action="/nodes/{enc_id}/rebind-runtime" style="display: flex; gap: 10px; align-items: center; flex-wrap: wrap;">
                <label style="font-size: 12px; font-weight: 600;">Switch installed runtime:</label>
                <select name="installation_id" aria-label="Installed runtime" required><option value="" selected disabled>Choose a package</option>{options}</select>
                <button type="submit" class="btn small primary"{disabled_attr}>Apply runtime</button>{stop_hint}
            </form>
            {policy_note}
        </div>"#
    )
}

fn render_identity_duty_section(node: &NodeConfig, current_role: Option<NodeRole>) -> String {
    let enc_id = html::urlencoding_lite(&node.id);
    let disabled_attr = if node.status.is_active() || node.pid.is_some() {
        " disabled"
    } else {
        ""
    };
    let stop_hint = if disabled_attr.is_empty() {
        String::new()
    } else {
        r#" <span class="muted" style="font-size: 11px;">(Stop node before changing duty)</span>"#
            .to_string()
    };
    let options = NodeRole::ALL
        .iter()
        .map(|candidate| {
            let selected = if current_role == Some(*candidate) {
                " selected"
            } else {
                ""
            };
            let availability =
                crate::core::workspace::role_availability(node.node_type, *candidate);
            let launch = crate::roles::node_launch_support(node, *candidate);
            let note = if !availability.is_supported() {
                " [unsupported]"
            } else if !launch.is_launchable() {
                " [cannot auto-configure]"
            } else {
                ""
            };
            format!(
                r#"<option value="{key}"{selected}>{label}{note}</option>"#,
                key = html::escape(candidate.persist_key()),
                label = html::escape(candidate.label()),
            )
        })
        .collect::<Vec<_>>()
        .join("");

    format!(
        r#"<div class="panel" style="padding: 14px; border: 1px solid var(--line); border-radius: 6px;">
            <form method="post" action="/nodes/{enc_id}/role" style="display: flex; gap: 10px; align-items: center; flex-wrap: wrap;">
                <input type="hidden" name="return_to" value="/nodes/{enc_id}?tab=tab-details">
                <label style="font-size: 12px; font-weight: 600;">Assign node duty:</label>
                <select name="role">{options}</select>
                <button type="submit" class="btn small primary"{disabled_attr}>Apply duty</button>{stop_hint}
                <a class="btn small" href="/roles?node={enc_id}">Compare plugins &amp; matrix</a>
            </form>
        </div>"#
    )
}
