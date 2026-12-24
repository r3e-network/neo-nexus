//! The config tab and the networking tab.

use crate::{
    catalog::PluginCatalog,
    config::{
        ConfigDriftDetector, ConfigDriftStatus, ConfigExporter, ConfigGenerator, GenerationContext,
    },
    core::node::{Network, NodeConfig},
    core::node_chain::{
        GovernanceSnapshot, MempoolTelemetry, PeerTelemetry, RoleDesignation,
        NEOX_READ_ONLY_RPC_METHODS, NEO_N3_READ_ONLY_RPC_METHODS,
    },
    events::{EventKind, RuntimeEvent, RuntimeEventFilter},
    types::{node_workspace_path, ChainFamily, MAX_NODE_PORT, MIN_NODE_PORT},
    web::{html, WebState},
};

/// Result of an on-demand read-only JSON-RPC console query on Tab 4.
pub struct RpcConsoleResult<'a> {
    pub source: &'a NodeConfig,
    pub current: &'a dyn Fn() -> bool,
    pub method: String,
    pub params_json: String,
    pub output: Result<String, String>,
}

/// Optional on-demand live chain telemetry collected via `?probe=chain`.
pub struct LiveChainProbe<'a> {
    pub source: &'a NodeConfig,
    pub current: &'a dyn Fn() -> bool,
    pub peers: Result<PeerTelemetry, String>,
    pub mempool: Result<MempoolTelemetry, String>,
    pub governance: Option<Result<GovernanceSnapshot, String>>,
    pub designation: Option<Result<RoleDesignation, String>>,
    pub bound_public_key: Option<String>,
    /// Why the signing key is unknown when the node has a key but it could
    /// not be read. `None` with `bound_public_key` `None` means the node has
    /// no key; `Some` means the key is unknown rather than absent.
    pub bound_public_key_error: Option<String>,
}

/// The managed config, as text, redacted, with live drift detection.
pub fn render_tab_config(
    state: &WebState,
    node: &NodeConfig,
    plugins: &[crate::catalog::PluginState],
) -> String {
    // The preview and the drift panel both describe the file a launch writes,
    // so they resolve the same signer values the launch path uses. Without them
    // a signer-bound node previewed as a relay and read as permanently drifted.
    let context =
        match node_workspace_path(state.workspace_child_dir("nodes"), &node.id).and_then(|dir| {
            let engine = state.engine_state();
            let signer_registry = engine.signer_registry();
            crate::core::node_signer::expected_config_context(
                &engine.repository,
                Some(&signer_registry),
                node,
                &ConfigExporter::managed_target_path(dir, node),
            )
        }) {
            Ok(value) => value,
            Err(err) => return html::notice("warn", &err.to_string()),
        };
    let mut preview = context.clone();
    if let Some(wallet) = preview.wallet.as_mut() {
        wallet.password = Some(crate::redaction::REDACTED_VALUE.to_owned());
    }
    let rendered = ConfigGenerator::render_for_node_with_context(node, plugins, None, &preview);
    let enc_id = html::urlencoding_lite(&node.id);
    let drift_panel = render_drift_panel(state, node, plugins, &context, &enc_id);
    let plugins_panel = render_inline_plugins_panel(state, node, plugins, &enc_id);
    let body = match rendered {
        Ok(rendered) => format!(
            r#"<p class="muted">This is what NeoNexus writes for {name} — {format} — with secrets masked. It is written on every start, so an edit made by hand here is replaced the next time this node launches.</p>
{text}"#,
            name = html::escape(&node.name),
            format = html::escape(rendered.format.label()),
            text = html::text_block(&rendered.text.lines().map(|line| {
                let cleaned=crate::redaction::redact_sensitive_text(line);
                if cleaned.contains(crate::redaction::REDACTED_VALUE){cleaned}else{line.to_owned()}
            }).collect::<Vec<_>>().join("\n")),
        ),
        Err(error) => html::notice(
            "warn",
            &format!(
                "This node's config cannot be rendered, which is also why it cannot start: {error:#}"
            ),
        ),
    };
    format!(
        r#"<div>{plugins_panel}<h3>Managed configuration</h3>{drift_panel}{body}<div><a class="btn small" href="/config?node={enc_id}">Every node's config</a></div></div>"#,
    )
}

fn render_inline_plugins_panel(
    state: &WebState,
    node: &NodeConfig,
    plugins: &[crate::catalog::PluginState],
    enc_id: &str,
) -> String {
    let applicable = PluginCatalog.for_node_type(node.node_type);
    if applicable.is_empty() {
        return format!(
            r#"<div class="panel">
                <strong>Plugins &amp; Extensions ({node_type})</strong>
                <div class="muted">{}</div>
            </div>"#,
            html::escape(crate::plugins::plugin_support_guidance(node.node_type)),
            node_type = html::escape(&node.node_type.to_string()),
        );
    }
    // A package list that could not be read says nothing about which packages
    // are present, so it must not render as "none" beside a live toggle.
    let installations = match state.workspace.list_plugin_installations(&node.id) {
        Ok(installations) => installations,
        Err(error) => {
            return format!(
                r#"<div class="panel">
            <div><strong>Plugins &amp; Sidecars</strong></div>
            {}
        </div>"#,
                html::notice(
                    "warn",
                    &format!("Installed plugin packages could not be read: {error}")
                ),
            );
        }
    };
    let is_active = node.status.is_active() || node.pid.is_some();
    let rows = applicable
        .iter()
        .map(|def| {
            let toggles = crate::plugins::plugin_toggle_changes_launch(node.node_type, def.id);
            let enabled = if toggles {
                plugins.iter().any(|p| p.plugin_id == def.id && p.enabled)
            } else {
                node.rpc_port > 0
            };
            let pkg = installations
                .iter()
                .find(|pkg| pkg.plugin_id == def.id)
                .map_or_else(
                    || r#"<span class="muted">none</span>"#.to_string(),
                    |pkg| {
                        let short: String = pkg.sha256.chars().take(10).collect();
                        let files = pkg.files_state();
                        if files.is_installed() {
                            format!(r#"<span class="badge running">installed ({short})</span>"#)
                        } else {
                            format!(
                                r#"<span class="badge stopped">record only ({short}) — {}</span>"#,
                                html::escape(&files.label())
                            )
                        }
                    },
                );
            let status = if !toggles {
                if node.rpc_port > 0 {
                    format!(
                        r#"<span class="badge running">served on port {}</span>"#,
                        node.rpc_port
                    )
                } else {
                    r#"<span class="badge stopped">off: no RPC port</span>"#.to_string()
                }
            } else if enabled {
                r#"<span class="badge running">in launch configuration</span>"#.to_string()
            } else {
                r#"<span class="badge stopped">not in launch configuration</span>"#.to_string()
            };
            let btn = if !toggles {
                format!(
                    r#"<span class="muted">No switch: {} serves JSON-RPC whenever it has an RPC port.</span> <a class="btn small" href="/nodes/{enc_id}/edit">Change the RPC port</a>"#,
                    html::escape(&node.node_type.to_string()),
                )
            } else if is_active {
                format!(
                    r#"<button type="button" class="btn small" disabled title="Stop node before toggling plugins">{}</button>"#,
                    if enabled { "Disable" } else { "Enable" }
                )
            } else {
                format!(
                    r#"<form method="post" action="/plugins/{enc_id}/toggle"><input type="hidden" name="plugin" value="{id}"><input type="hidden" name="enable" value="{intent}"><input type="hidden" name="return_to" value="/nodes/{enc_id}?tab=tab-storage"><button type="submit" class="btn small">{label}</button></form>"#,
                    id = html::escape(&def.id.to_string()),
                    intent = if enabled { "false" } else { "true" },
                    label = if enabled { "Disable" } else { "Enable" },
                )
            };
            html::row(&[
                html::cell(def.name),
                html::raw_cell(&pkg),
                html::raw_cell(&status),
                html::raw_cell(&btn),
            ])
        })
        .collect::<Vec<_>>();
    let table = html::table(&["Plugin", "Installed Package", "State", "Control"], &rows);
    format!(
        r#"<div class="panel">
            <div class="section-head">
                <div><strong>Plugins &amp; Sidecars</strong><div class="muted">Toggle launch plugins directly or upload ZIP assemblies pinned to a SHA-256 digest.</div></div>
                <a class="btn small" href="/plugins?node={enc_id}">Upload / Manage ZIP Packages</a>
            </div>
            {table}
        </div>"#
    )
}

fn render_drift_panel(
    state: &WebState,
    node: &NodeConfig,
    plugins: &[crate::catalog::PluginState],
    context: &GenerationContext,
    enc_id: &str,
) -> String {
    let Ok(work_dir) = node_workspace_path(state.workspace_child_dir("nodes"), &node.id) else {
        return String::new();
    };
    let managed_path = ConfigExporter::managed_target_path(&work_dir, node);
    let path_str = html::escape(&managed_path.display().to_string());
    match ConfigDriftDetector::check_with_context(node, plugins, context, &managed_path) {
        Ok(report) => match report.status {
            ConfigDriftStatus::InSync => format!(
                r#"<div class="panel section-head">
                    <div><span class="badge running">Matches</span> <span class="mono muted">{path_str}</span></div>
                </div>"#
            ),
            ConfigDriftStatus::Drifted => {
                let diffs = report
                    .differences
                    .iter()
                    .take(5)
                    .map(|diff| {
                        format!(
                            "<li><strong>{}</strong>: {}</li>",
                            html::escape(&diff.category),
                            html::escape(&diff.detail)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("");
                let extra = if report.differences.len() > 5 {
                    format!(
                        "<div class=\"muted\">+{} more difference(s)</div>",
                        report.differences.len() - 5
                    )
                } else {
                    String::new()
                };
                format!(
                    r#"<div class="notice warn">
                        <div class="section-head">
                            <div><span class="badge error">Drifted</span> <span class="mono">{path_str}</span></div>
                            <form method="post" action="/nodes/{enc_id}/config/reconcile">
                                <input type="hidden" name="return_to" value="/nodes/{enc_id}">
                                <button type="submit" class="btn small primary">Put it back</button>{pending}
                            </form>
                        </div>
                        <ul>{diffs}</ul>{extra}
                    </div>"#,
                    pending = html::pending_marker("Rewriting…"),
                )
            }
            ConfigDriftStatus::Missing => format!(
                r#"<div class="panel section-head">
                    <div><span class="badge stopped">Not written yet</span> <span class="mono muted">{path_str}</span></div>
                    <form method="post" action="/nodes/{enc_id}/config/reconcile">
                        <input type="hidden" name="return_to" value="/nodes/{enc_id}">
                        <button type="submit" class="btn small">Write config now</button>{pending}
                    </form>
                </div>"#,
                pending = html::pending_marker("Writing…"),
            ),
        },
        Err(error) => format!(
            r#"<div class="notice warn"><span class="badge">Cannot check</span> {}</div>"#,
            html::escape(&format!("{error:#}"))
        ),
    }
}

/// Tab 4: the ports, and what NeoNexus asks the client to do with them.
///
/// This was headed "Inbound Security Group Rules (Firewall Ruleset)" with a
/// "Rule Status: Open" column, over a product that has no firewall capability
/// whatsoever — `iptables`, `pfctl`, `ufw` and `nftables` appear in this
/// repository only inside UI captions. The CIDRs were not arbitrary: they
/// mirror the binds NeoNexus writes into the managed config. But they were
/// rendered as literals, so they went stale the moment an operator's own
/// arguments diverged — and a `--config` argument suppresses the managed
/// config entirely.
///
/// What the table can state truthfully is what NeoNexus *asks for*, and where
/// the client is free to ignore it.
pub struct NetworkingFacts {
    /// The private lab this node belongs to, when it belongs to one.
    pub lab_magic: Option<u32>,
    /// What the managed config asks the client to bind for P2P. `None` when the
    /// stored lab profile could not be read, so the bind is unknown.
    pub p2p_bind: Option<crate::config::P2pBind>,
    /// For neo-cli, whether the RpcServer plugin is enabled in this node's
    /// launch configuration. Other clients decide RPC from the port alone.
    pub rpc_plugin_enabled: Option<bool>,
}
pub fn render_tab_networking(
    state: &WebState,
    node: &NodeConfig,
    origin: Option<&str>,
    live_probe: Option<&LiveChainProbe<'_>>,
    rpc_console: Option<&RpcConsoleResult<'_>>,
    facts: &NetworkingFacts,
    configured_peers: &[&NodeConfig],
) -> String {
    // The launcher's own rule, not a second one: a node whose arguments carry
    // `-c` or `--config-path` is launched without a managed config, and a page
    // that used a narrower rule told the operator NeoNexus was still asking for
    // these binds.
    let overridden = crate::launch::runtime_args_include_config(node.node_type, &node.args);

    let requested = |what: &str, port: Option<u16>, bind: &str, note: String| {
        html::row(&[
            html::cell(what),
            html::cell(&port.map_or_else(|| "—".to_string(), |port| port.to_string())),
            html::cell(bind),
            html::cell(&note),
        ])
    };

    let neo_cli_rpc_disabled =
        node.node_type == crate::types::NodeType::NeoCli && facts.rpc_plugin_enabled == Some(false);
    let rpc_requested = node.rpc_port > 0 && !neo_cli_rpc_disabled;
    let rpc_row = if node.rpc_port == 0 {
        requested(
            "JSON-RPC",
            None,
            "not requested",
            "this node exposes no RPC, so nothing in this workspace can ask it anything"
                .to_string(),
        )
    } else if neo_cli_rpc_disabled {
        requested(
            "JSON-RPC",
            Some(node.rpc_port),
            "not requested",
            "the RpcServer plugin is disabled in the launch configuration, so NeoNexus writes no RPC listener; the port is reserved but not listening".to_string(),
        )
    } else {
        requested(
            "JSON-RPC",
            Some(node.rpc_port),
            "127.0.0.1",
            "loopback only; reachable from this host".to_string(),
        )
    };
    // The generator's own answer, not a second rule kept here. Only neo-go
    // and Neo X Geth write a P2P bind at all; the other three clients carry a
    // port and leave the bind to themselves, so "NeoNexus asks it to bind
    // 0.0.0.0" would have claimed a setting the workspace never wrote.
    let p2p_row = match facts.p2p_bind {
        Some(crate::config::P2pBind::Loopback) => requested(
            "P2P",
            Some(node.p2p_port),
            "127.0.0.1",
            "loopback only; this private lab's seeds are all on this host".to_string(),
        ),
        Some(crate::config::P2pBind::AllInterfaces) => requested(
            "P2P",
            Some(node.p2p_port),
            "0.0.0.0",
            "all interfaces; peers must be able to reach it".to_string(),
        ),
        Some(crate::config::P2pBind::ClientDefault) => requested(
            "P2P",
            Some(node.p2p_port),
            "not set by NeoNexus",
            format!(
                "NeoNexus writes only the port for {}; the bind address is that client's own default",
                node.node_type
            ),
        ),
        None => requested(
            "P2P",
            Some(node.p2p_port),
            "unknown",
            "the stored lab profile could not be read, so the bind this node asks for could not be determined".to_string(),
        ),
    };
    let ws_requested = ws_is_requested(node, facts.rpc_plugin_enabled);
    let ws_row = match node.ws_port {
        // Honest about G23: a WS port is validated, reserved against other
        // nodes and rendered as an endpoint — and for every client except
        // neox-geth and an enabled neo-cli RpcServer sidecar, nothing ever
        // opens it.
        Some(ws) if ws_requested => requested(
            "WebSocket",
            Some(ws),
            "127.0.0.1",
            "loopback only".to_string(),
        ),
        Some(ws) => requested(
            "WebSocket",
            Some(ws),
            "not requested",
            if neo_cli_rpc_disabled {
                "reserved for this node, but its RpcServer plugin is disabled, so NeoNexus writes no WebSocket listener and the port will not be listening".to_string()
            } else {
                format!(
                    "reserved for this node, but NeoNexus emits no WebSocket setting for {}, so the port will not be listening",
                    node.node_type
                )
            },
        ),
        None => requested(
            "WebSocket",
            None,
            "not requested",
            "not configured".to_string(),
        ),
    };

    let table = html::table(
        &[
            "Service",
            "Port",
            "NeoNexus asks it to bind",
            "What that means",
        ],
        &[rpc_row, p2p_row, ws_row],
    );

    let caveat = if overridden {
        html::notice(
            "warn",
            "This node's arguments name a config file of its own, which makes the client \
             read a file NeoNexus did not write. The binds above are what NeoNexus would have \
             asked for; what the node is actually doing is in that file.",
        )
    } else {
        html::note(
            "These are the binds NeoNexus writes into the managed config. Arguments you add \
             pass to the client verbatim and can override any of them. NeoNexus opens no \
             firewall and closes none: the host's own rules decide what is reachable.",
        )
    };

    let endpoints = crate::web::pages::nodes::detail::endpoints_card(
        node,
        origin,
        configured_peers,
        rpc_requested,
        ws_requested,
        facts.p2p_bind,
    );
    let network_control = render_network_control_panel(node, facts.lab_magic.is_some());
    let peers_panel = render_configured_peers_panel(state, node);
    // The request can outlive a restart, port change or network switch.
    // Check the same inventory snapshot used to render all the other tabs.
    let changed = live_probe.is_some_and(|p| p.source != node || !(p.current)())
        || rpc_console.is_some_and(|r| r.source != node || !(r.current)());
    let warning = if changed {
        html::notice("warn", "Results discarded. The node changed while the query was running. Review this selection before retrying.")
    } else {
        String::new()
    };
    let live_chain = render_live_chain_section(node, live_probe.filter(|_| !changed));
    // The history says who ran console commands — the operator or the agent.
    // Hiding it on a failed read looks the same as no command ever having
    // run, so the panel says it could not be read instead.
    let (console_history, console_history_error) = match state.workspace.list_events(
        RuntimeEventFilter::of_kind(EventKind::RpcConsoleCommand, 8).for_node(&node.id),
    ) {
        Ok(history) => (history, None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    };
    let rpc_panel = render_rpc_console(
        node,
        rpc_console.filter(|_| !changed),
        &console_history,
        console_history_error.as_deref(),
    );
    let allow_transactions =
        node.node_type.family() == ChainFamily::NeoN3 && facts.lab_magic.is_none();
    let cli_panel = render_cli_commands_card(state.workspace.db_path(), node, allow_transactions);

    format!(
        r#"<div>
            {warning}
            <h3>Ports</h3>
            <div class="port-bindings">{table}</div>
            {caveat}
            <div>
                {network_control}
            </div>
            <div>
                {peers_panel}
            </div>
            <div>
                {live_chain}
            </div>
            <div>
                {rpc_panel}
            </div>
            <div>
                {cli_panel}
            </div>
            <div>
                {endpoints}
            </div>
        </div>"#
    )
}

fn render_network_control_panel(node: &NodeConfig, lab: bool) -> String {
    let topology_hint = if lab {
        "Private lab network and P2P ports are fixed to preserve seed addresses. Stop this node to change its RPC or WebSocket port."
    } else {
        "Stop the node to edit ports. Before switching networks, detach the signer and wallet and check the chain data directory. Changing the network does not migrate stored blocks."
    };
    let network_lock = if lab { " disabled" } else { "" };
    let port_lock = if lab { " readonly" } else { "" };
    let fixed_network = if lab {
        r#"<input type="hidden" name="network" value="private">"#
    } else {
        ""
    };
    let enc_id = html::urlencoding_lite(&node.id);
    let is_active = node.status.is_active() || node.pid.is_some();
    let disabled_attr = if is_active { " disabled" } else { "" };
    let stop_hint = if is_active {
        r#" <span class="muted">(Stop node before changing network or ports)</span>"#
    } else {
        ""
    };
    let net_options = Network::ALL
        .iter()
        .map(|net| {
            let selected = if *net == node.network {
                " selected"
            } else {
                ""
            };
            format!(r#"<option value="{net}"{selected}>{net}</option>"#)
        })
        .collect::<Vec<_>>()
        .join("");
    let rpc_checked = if node.rpc_port > 0 { " checked" } else { "" };
    let rpc_val = if node.rpc_port == 0 {
        String::new()
    } else {
        node.rpc_port.to_string()
    };
    let ws_val = node.ws_port.map_or_else(String::new, |p| p.to_string());
    format!(
        r#"<div class="panel">
            <strong>Network &amp; Port Control</strong>
            <div class="muted">{topology_hint}</div>
            <form class="actions" method="post" action="/nodes/{enc_id}/network">
                <input type="hidden" name="rpc_configured" value="1">
                <label class="field"><span>Network</span>{fixed_network}<select name="network"{network_lock}>{net_options}</select></label>
                <label class="field"><span>P2P Port</span><input type="number" name="p2p_port" value="{p2p}"{port_lock} min="{min}" max="{max}"></label>
                <label class="actions"><input type="checkbox" name="enable_rpc" value="1"{rpc_checked}> Enable RPC</label>
                <label class="field"><span>RPC Port</span><input type="number" name="rpc_port" value="{rpc_val}" min="{min}" max="{max}" placeholder="auto"></label>
                <label class="field"><span>WS Port</span><input type="number" name="ws_port" value="{ws_val}" min="{min}" max="{max}" placeholder="optional"></label>
                <button type="submit" class="btn small primary"{disabled_attr}>Save network</button>{stop_hint}
            </form>
        </div>"#,
        p2p = node.p2p_port,
        min = MIN_NODE_PORT,
        max = MAX_NODE_PORT,
    )
}

fn render_configured_peers_panel(state: &WebState, node: &NodeConfig) -> String {
    let enc_id = html::urlencoding_lite(&node.id);
    let allowed = crate::types::NodePeerKind::options_for(node.node_type);
    let kind_options = allowed
        .iter()
        .map(|kind| {
            format!(
                r#"<option value="{val}">{label}</option>"#,
                val = kind.as_str(),
                label = html::escape(kind.label()),
            )
        })
        .collect::<Vec<_>>()
        .join("");
    let placeholder = allowed
        .first()
        .map(|kind| kind.placeholder())
        .unwrap_or("192.0.2.10:20333");
    let guidance = match node.node_type {
        crate::types::NodeType::NeoCli => {
            "Seed peers (`host:port`) are merged into ProtocolConfiguration.SeedList; Oracle RPC nodes (`http://` or `https://`) populate Plugins/OracleService/OracleService.json Nodes."
        }
        crate::types::NodeType::NeoGo | crate::types::NodeType::NeoRs => {
            "Seed peers (`host:port`) are merged into the generated seed list alongside the network defaults."
        }
        crate::types::NodeType::NeoXGeth => {
            "Bootnode, static and trusted `enode://` URLs are written into Node.P2P in the managed geth TOML; configuring private bootnodes also keeps discovery enabled."
        }
        crate::types::NodeType::NeoXReth => {
            "Trusted and static `enode://` URLs are written to `[peers].trusted_nodes` and passed via `--trusted-peers`; bootnodes are passed via `--bootnodes`."
        }
    };

    let list_html = match state.workspace.load_node_peers(&node.id) {
        Ok(peers) if peers.is_empty() => {
            html::note("No extra peers or oracle endpoints configured for this node.")
        }
        Ok(peers) => {
            let rows = peers
                .iter()
                .map(|peer| {
                    let remove_form = format!(
                        r#"<form method="post" action="/nodes/{enc_id}/peers">
                            <input type="hidden" name="action" value="remove">
                            <input type="hidden" name="kind" value="{kind}">
                            <input type="hidden" name="address" value="{addr}">
                            <button type="submit" class="btn small">Remove</button>
                        </form>"#,
                        kind = html::escape(peer.kind.as_str()),
                        addr = html::escape(&peer.address),
                    );
                    let note = if peer.note.is_empty() {
                        "—"
                    } else {
                        peer.note.as_str()
                    };
                    html::row(&[
                        html::raw_cell(&format!(
                            r#"<span class="badge">{}</span>"#,
                            html::escape(peer.kind.label())
                        )),
                        html::raw_cell(&format!(
                            r#"<code class="mono">{}</code>"#,
                            html::escape(&peer.address)
                        )),
                        html::cell(note),
                        html::raw_cell(&remove_form),
                    ])
                })
                .collect::<Vec<_>>();
            html::table(&["Kind", "Address / Endpoint", "Note", "Action"], &rows)
        }
        Err(error) => html::notice(
            "warn",
            &format!("Configured peers could not be read: {error}"),
        ),
    };

    format!(
        r#"<div class="panel">
            <strong>Configured Peers &amp; Oracle Endpoints</strong>
            <div class="muted">{guidance}</div>
            {list_html}
            <form class="actions" method="post" action="/nodes/{enc_id}/peers">
                <input type="hidden" name="action" value="add">
                <label class="field"><span>Kind</span><select name="kind">{kind_options}</select></label>
                <label class="field wide-field"><span>Peer address</span><input type="text" class="mono" name="address" placeholder="{placeholder}" required></label>
                <label class="field"><span>Note (optional)</span><input type="text" name="note" placeholder="e.g. private bootnode"></label>
                <button type="submit" class="btn small primary">Add peer</button>
            </form>
        </div>"#,
        guidance = html::escape(guidance),
        placeholder = html::escape(placeholder),
    )
}

fn render_live_chain_section(node: &NodeConfig, live_probe: Option<&LiveChainProbe<'_>>) -> String {
    let enc_id = html::urlencoding_lite(&node.id);
    if node.rpc_port == 0 {
        return html::note(
            "Live peer and mempool probing is unavailable while JSON-RPC is disabled (port 0).",
        );
    }
    let trigger = if node.status.is_running() {
        format!(
            r#"<a class="btn small primary" href="/nodes/{enc_id}?tab=tab-networking&probe=chain">Probe live peers &amp; mempool</a>"#
        )
    } else {
        r#"<span class="muted">Start this node to probe live peers and mempool over RPC.</span>"#
            .to_string()
    };

    let results = match live_probe {
        Some(probe) => {
            let peers_html = match &probe.peers {
                Ok(peers) => {
                    let badge_cls = match peers.connectivity {
                        crate::core::node_chain::PeerConnectivity::Healthy => "running",
                        crate::core::node_chain::PeerConnectivity::Sparse => "stopped",
                        crate::core::node_chain::PeerConnectivity::Isolated => "error",
                    };
                    format!(
                        r#"<div>
                            <strong>Peer Connectivity:</strong> <span class="badge {badge_cls}">{status}</span>
                            <span class="muted">connected: {connected} · unconnected: {unconnected} · bad: {bad}</span>
                        </div>"#,
                        status = html::escape(peers.connectivity.label()),
                        connected = peers.connected_count,
                        unconnected = peers
                            .unconnected_count
                            .map_or_else(|| "—".to_string(), |c| c.to_string()),
                        bad = peers
                            .bad_count
                            .map_or_else(|| "—".to_string(), |c| c.to_string()),
                    )
                }
                Err(err) => html::notice("warn", &format!("Peer telemetry unavailable: {err}")),
            };

            let mempool_html = match &probe.mempool {
                Ok(pool) => {
                    let badge_cls = match pool.congestion {
                        crate::core::node_chain::MempoolCongestion::Normal => "running",
                        crate::core::node_chain::MempoolCongestion::Elevated => "stopped",
                        crate::core::node_chain::MempoolCongestion::Congested => "error",
                    };
                    format!(
                        r#"<div>
                            <strong>Mempool Depth:</strong> <span class="badge {badge_cls}">{status}</span>
                            <span class="muted">total: {total} · verified: {verified} · unverified: {unverified}</span>
                        </div>"#,
                        status = html::escape(pool.congestion.label()),
                        total = pool.total_count,
                        verified = pool
                            .verified_count
                            .map_or_else(|| "—".to_string(), |c| c.to_string()),
                        unverified = pool
                            .unverified_count
                            .map_or_else(|| "—".to_string(), |c| c.to_string()),
                    )
                }
                Err(err) => html::notice("warn", &format!("Mempool telemetry unavailable: {err}")),
            };

            let governance_html = match &probe.governance {
                Some(Ok(gov)) => {
                    let standing = match (
                        probe.bound_public_key.as_deref(),
                        probe.bound_public_key_error.as_deref(),
                    ) {
                        (Some(pk), _) => {
                            let committee_badge = if gov.is_committee_member(pk) {
                                r#"<span class="badge running">Committee Member</span>"#
                            } else {
                                r#"<span class="badge stopped">Not Committee</span>"#
                            };
                            let validator_badge = if gov.is_validator(pk) {
                                r#"<span class="badge running">Next Validator</span>"#
                            } else {
                                r#"<span class="badge stopped">Not Next Validator</span>"#
                            };
                            let candidate_badge = match gov.candidate_standing(pk) {
                                Some(c) => format!(
                                    r#"<span class="badge running">Candidate ({} votes)</span>"#,
                                    c.votes
                                ),
                                None => r#"<span class="badge stopped">Not Candidate</span>"#
                                    .to_string(),
                            };
                            format!(
                                r#"<div>
                                    <span class="muted">Bound key <code>{}</code>:</span>
                                    {committee_badge} {validator_badge} {candidate_badge}
                                </div>"#,
                                html::escape(pk)
                            )
                        }
                        (None, Some(reason)) => html::notice(
                            "warn",
                            &format!(
                                "Standing for this node's signing key is unknown: the key could not be read ({reason}), so its committee, validator and candidate standing is not shown. This is not a node with no key."
                            ),
                        ),
                        (None, None) => String::new(),
                    };
                    let candidate_rows = gov
                        .candidates
                        .iter()
                        .take(10)
                        .map(|c| {
                            html::row(&[
                                html::cell(&c.public_key),
                                html::cell(&c.votes.to_string()),
                            ])
                        })
                        .collect::<Vec<_>>();
                    let candidates_table = if candidate_rows.is_empty() {
                        String::new()
                    } else {
                        format!(
                            r#"<div>{}</div>"#,
                            html::table(&["Candidate Public Key", "Votes (NEO)"], &candidate_rows)
                        )
                    };
                    format!(
                        r#"<div>
                            <strong>Governance Standing (Neo N3):</strong>
                            <span class="muted">committee: {} · next validators: {} · candidates: {}</span>
                            {standing}
                            {candidates_table}
                        </div>"#,
                        gov.committee.len(),
                        gov.next_validators.len(),
                        gov.candidates.len(),
                    )
                }
                Some(Err(err)) => {
                    html::notice("warn", &format!("Governance query unavailable: {err}"))
                }
                None => String::new(),
            };

            let designation_html = match &probe.designation {
                Some(Ok(desig)) => {
                    let unreadable_key = desig
                        .includes_node_key
                        .is_none()
                        .then_some(probe.bound_public_key_error.as_deref())
                        .flatten();
                    let badge = match desig.includes_node_key {
                        Some(true) => r#"<span class="badge running">Designated</span>"#,
                        Some(false) => r#"<span class="badge error">Not designated</span>"#,
                        None if unreadable_key.is_some() => {
                            r#"<span class="badge stopped">Key not read</span>"#
                        }
                        None => r#"<span class="badge stopped">No node key</span>"#,
                    };
                    let summary = match unreadable_key {
                        Some(reason) => format!(
                            "{} key(s) hold {}; whether this node's key is among them was not checked because the key could not be read ({reason}).",
                            desig.designated.len(),
                            desig.role.label(),
                        ),
                        None => desig.summary(),
                    };
                    let key_rows = desig
                        .designated
                        .iter()
                        .take(10)
                        .map(|key| html::row(&[html::cell(key)]))
                        .collect::<Vec<_>>();
                    let keys_table = if key_rows.is_empty() {
                        html::note(
                            "No public keys are currently designated for this role on-chain.",
                        )
                    } else {
                        format!(
                            r#"<div>{}</div>"#,
                            html::table(&["Designated Keys"], &key_rows)
                        )
                    };
                    format!(
                        r#"<div>
                            <strong>On-Chain Role Designation ({role}):</strong> {badge}
                            <div class="muted">{summary}</div>
                            {keys_table}
                        </div>"#,
                        role = html::escape(desig.role.label()),
                        summary = html::escape(&summary),
                    )
                }
                Some(Err(err)) => html::notice(
                    "warn",
                    &format!("Role designation query unavailable: {err}"),
                ),
                None => String::new(),
            };

            format!("{peers_html}{mempool_html}{governance_html}{designation_html}")
        }
        None => String::new(),
    };

    format!(
        r#"<div class="panel">
            <div class="section-head">
                <div>
                    <h3>Live Chain Telemetry</h3>
                    <a class="btn small" href="/compare?left={enc_id}">Compare block and state root</a>
                    <div class="muted">Check peers and mempool depth. Neo N3 also reports governance and applicable role designations. These checks share a 3-second budget.</div>
                </div>
                {trigger}
            </div>
            {results}
        </div>"#
    )
}

fn render_rpc_console(
    node: &NodeConfig,
    rpc_console: Option<&RpcConsoleResult<'_>>,
    history: &[RuntimeEvent],
    history_error: Option<&str>,
) -> String {
    let enc_id = html::urlencoding_lite(&node.id);
    let methods = match node.node_type.family() {
        ChainFamily::NeoN3 => NEO_N3_READ_ONLY_RPC_METHODS,
        ChainFamily::NeoX => NEOX_READ_ONLY_RPC_METHODS,
    };
    let selected_method = rpc_console
        .map(|r| r.method.as_str())
        .or_else(|| methods.first().copied())
        .unwrap_or("");
    let params_value = rpc_console
        .map(|r| r.params_json.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("[]");
    let options = methods
        .iter()
        .map(|m| {
            let sel = if *m == selected_method {
                " selected"
            } else {
                ""
            };
            format!(
                r#"<option value="{m}"{sel}>{m}</option>"#,
                m = html::escape(m)
            )
        })
        .collect::<Vec<_>>()
        .join("");
    let runnable = node.rpc_port > 0 && node.status.is_running();
    let disabled_attr = if runnable { "" } else { " disabled" };
    let hint = if node.rpc_port == 0 {
        r#" <span class="muted">Disabled while RPC port is 0.</span>"#
    } else if !node.status.is_running() {
        r#" <span class="muted">Start this node before running RPC queries.</span>"#
    } else {
        ""
    };
    let output_html = match rpc_console {
        Some(res) => match &res.output {
            Ok(body) => format!(
                r#"<div>
                    <div class="muted">Response from <code>{}</code>:</div>
                    {}
                </div>"#,
                html::escape(&res.method),
                html::text_block(body),
            ),
            Err(err) => html::notice("warn", &format!("RPC console error: {err}")),
        },
        None => String::new(),
    };
    let history_html = if let Some(error) = history_error {
        html::notice(
            "warn",
            &format!("The recorded console commands could not be read: {error}"),
        )
    } else if history.is_empty() {
        String::new()
    } else {
        let rows = history
            .iter()
            .map(|event| {
                html::row(&[
                    html::raw_cell(&crate::web::time::time_cell(Some(event.occurred_at_unix))),
                    html::cell(&crate::web::pages::events::journal_text(&event.message)),
                ])
            })
            .collect::<Vec<_>>();
        format!(
            r#"<details><summary>Last {count} console command(s) journalled on this node</summary>{table}</details>"#,
            count = history.len(),
            table = html::table(&["When", "Command"], &rows),
        )
    };
    format!(
        r#"<div class="panel">
            <strong>Node JSON-RPC Console (Read-Only)</strong>
            <div class="muted">Strictly bounded to curated read-only {family} RPC methods; state-mutating or transaction broadcast RPCs are blocked.</div>
            <form class="actions" method="post" action="/nodes/{enc_id}/rpc">
                <label class="field"><span>Method</span><select name="method">{options}</select></label>
                <label class="field wide-field"><span>Params JSON array</span><textarea class="mono" name="params_json" rows="2">{params}</textarea></label>
                <button type="submit" class="btn small primary"{disabled_attr}>Run query</button>{hint}
            </form>
            {output_html}
            {history_html}
        </div>"#,
        family = node.node_type.family(),
        params = html::escape(params_value),
        history_html = history_html,
    )
}

fn shell_arg(value: &str) -> Option<String> {
    if value.chars().any(char::is_control) {
        return None;
    }
    if cfg!(windows) {
        // PowerShell also interprets typographic quotation marks.
        if value.contains(['‘', '’', '‚', '‛', '"']) {
            return None;
        }
        Some(format!("'{}'", value.replace('\'', "''")))
    } else {
        Some(format!("'{}'", value.replace('\'', "'\\''")))
    }
}

fn render_cli_commands_card(
    path: &std::path::Path,
    node: &NodeConfig,
    allow_transactions: bool,
) -> String {
    let absolute = std::path::absolute(path).ok();
    let db = absolute
        .as_deref()
        .and_then(std::path::Path::to_str)
        .and_then(shell_arg);
    let (Some(db), Some(id)) = (db, shell_arg(&node.id)) else {
        return html::notice(
            "warn",
            "Cannot safely quote this workspace path or node ID for the terminal.",
        );
    };
    let shell = if cfg!(windows) {
        "PowerShell"
    } else {
        "a POSIX shell"
    };
    let mut lines = vec![
        format!("neo-nexus --node-status {db} {id}"),
        format!("neo-nexus --node-logs {db} {id} 100"),
        format!("neo-nexus --node-logs-diagnose {db} {id}"),
        format!("neo-nexus --node-health {db} {id}"),
        format!("neo-nexus --check-config-drift {db} {id}"),
    ];
    if node.rpc_port != 0 && node.status.is_running() {
        let endpoint = crate::rpc_health::node_rpc_endpoint(node);
        let family = node.node_type.family();
        for option in ["--peer-health", "--mempool-status"] {
            lines.push(format!("neo-nexus {option} {endpoint} {}", family.slug()));
        }
        if family == ChainFamily::NeoN3 {
            lines.push(format!("neo-nexus --governance {endpoint}"));
            lines.push(format!("neo-nexus --node-rpc-json {db} {id} getblockcount"));
        } else {
            lines.push(format!(
                "neo-nexus --node-rpc-json {db} {id} eth_blockNumber"
            ));
        }
    }
    let transactions = if allow_transactions {
        let preview = html::text_block(&format!("neo-nexus --node-tx-preview-json {db} {id} intent.json\nneo-nexus --node-tx-check-json {db} {id} intent.json"));
        let assistant_node = html::urlencoding_lite(&node.id);
        format!(
            r#"<details><summary>Governance votes and NEO or GAS transfers</summary>
            <p><a href="/assistant?node={assistant_node}">Review a transaction in AI assistant</a>. Choose Transfer, Vote or Unvote. The assistant can estimate fees and compare a second node before you approve signing. Submission requires a separate choice.</p>
            <p>Bind the account under Security &amp; Signer. Save the public transaction details in <code>intent.json</code> on the node host. Keep keys and passwords out of this file.</p>
            {preview}
            <p>Review the network, sender, action, fees and expiry. To sign without broadcasting, use <code>--node-tx-sign-json</code> with the same arguments followed by the reviewed <code>approval_sha256</code>; the CLI verifies the witness and prints <code>signed_transaction_base64</code>. To submit that exact intent from the CLI, use <code>--node-tx-submit-json</code> with the same arguments followed by <code>approval_sha256</code> and the full transaction ID from the preview: it simulates, signs afresh, verifies the approval and transaction ID, and sends one request. The console queries on this page are read-only and cannot send it.</p>
            </details>"#
        )
    } else if node.node_type.family() == ChainFamily::NeoX {
        let assistant_node = html::urlencoding_lite(&node.id);
        format!(
            r#"<details><summary>Neo X native GAS transfers</summary>
            <p>Bind a Neo X transaction key under Security &amp; Signer. Then open <a href="/assistant?node={assistant_node}">AI assistant</a> and enter <code>transfer</code> to review a payment. Use a second node to verify the simulation. Download is the default. Submission requires the full signing digest.</p>
            </details>"#
        )
    } else {
        String::new()
    };
    let commands = lines.join("\n");
    format!(
        r#"<div class="panel">
            <strong>Headless CLI Commands</strong>
            <div class="muted">Inspect <code>{name}</code> from {shell} on the node host. Live queries appear when the node is running with RPC enabled.</div>
            {block}
            {transactions}
        </div>"#,
        name = html::escape(&node.name),
        block = html::text_block(&commands),
    )
}

/// Whether any launch path for this client emits a WebSocket setting.
///
/// neox-geth's generated config carries `ws_host`/`ws_port`, neox-rs gets
/// `--ws --ws.addr --ws.port --ws.api` from `launch::neox::reth_args`, and the
/// neo-cli sidecar derives one. Nothing else does, so for the remaining
/// clients a configured WebSocket port is a reservation, not a listener.
fn ws_is_requested(node: &NodeConfig, rpc_plugin_enabled: Option<bool>) -> bool {
    match node.node_type {
        crate::types::NodeType::NeoXGeth | crate::types::NodeType::NeoXReth => true,
        crate::types::NodeType::NeoCli => rpc_plugin_enabled.unwrap_or(true),
        crate::types::NodeType::NeoGo | crate::types::NodeType::NeoRs => false,
    }
}
