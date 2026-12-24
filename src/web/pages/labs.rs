use crate::{
    core::lifecycle::LaunchAction,
    private_network::{
        CommitteeRoster, PrivateNetworkDeploymentExporter, PrivateNetworkDeploymentRequest,
    },
    roles::{PrivateNetworkNodePlan, PrivateNetworkPlan, PrivateNetworkTemplate},
    runtime::RuntimePlatform,
    supervision,
    types::NodeType,
    web::{html, WebState},
};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Form, RawQuery, State},
    response::{Html, IntoResponse, Redirect, Response},
};
use std::collections::BTreeMap;

pub async fn page(State(state): State<WebState>, RawQuery(query): RawQuery) -> Html<String> {
    let body = crate::web::control::read_task(move || render(&state))
        .await
        .unwrap_or_else(|_| Err(anyhow::anyhow!("Unable to load private labs")))
        .unwrap_or_else(|e| html::notice("danger", &e.to_string()));
    Html(html::layout(
        "Private labs",
        "labs",
        html::flash(query.as_deref()),
        &body,
    ))
}

fn render(state: &WebState) -> Result<String> {
    let preparing = html::pending_marker("Creating encrypted wallets and starting nodes…");
    let working = html::pending_marker("Updating the lab…");
    let mut body=html::page_head("Private labs",
        "Run a disposable Neo N3 network on this machine. Every lab has its own network magic, committee, loopback ports and independent LevelDB stores.",
        r#"<a class="btn" href="/runtimes">Runtimes</a> <a class="btn" href="/compare">Compare nodes</a>"#);
    let options = state
        .workspace
        .list_runtime_installations()?
        .iter()
        .filter(|r| r.node_type == NodeType::NeoGo && r.platform == RuntimePlatform::current())
        .map(|r| {
            format!(
                r#"<option value="{}">neo-go {} · {}</option>"#,
                html::escape(&r.package_id),
                html::escape(&r.version),
                html::escape(&r.label)
            )
        })
        .collect::<String>();
    const HEADINGS: [&str; 10] = [
        "Node",
        "Duty",
        "Version",
        "Process",
        "Health",
        "Last height",
        "Peers",
        "Sample",
        "RPC",
        "P2P",
    ];
    let roles = state.workspace.list_node_roles()?;
    let mut groups = BTreeMap::<u32, Vec<String>>::new();
    let nodes = state.workspace.list_nodes()?;
    let now = crate::web::time::now_unix();
    let repo = state.engine_state().repository;
    let mut readings = BTreeMap::new();
    let reports =
        crate::core::consensus::quorum::display_overview(&repo, &nodes, now, Some(&mut readings))?;
    for n in &nodes {
        if let Some(member) = readings.get(&n.id) {
            let link = format!(
                r#"<a href="/nodes/{}">{}</a>"#,
                html::urlencoding_lite(&n.id),
                html::escape(&n.name)
            );
            let sample = member.reading.as_ref().ok();
            let height = sample.map_or_else(|| "—".into(), |s| s.height.to_string());
            let peers = sample
                .and_then(|s| s.peers)
                .map_or_else(|| "—".into(), |n| n.to_string());
            let age = match sample {
                Some(s) => {
                    let age = crate::web::time::relative(s.sampled_at_unix, now);
                    if reports[&member.magic].monitor_enabled {
                        age
                    } else {
                        format!("Historical · {age}")
                    }
                }
                None => "No valid sample".into(),
            };
            let health = if !n.status.is_running() {
                "—"
            } else {
                member
                    .health
                    .filter(|state| *state != crate::observe::HealthState::Stopped)
                    .map_or("Checking", |state| state.label())
            };
            let cells = [
                link,
                html::escape(roles.get(&n.id).map_or("Unknown", |r| r.label())),
                html::escape(&n.runtime_version),
                n.status.to_string(),
                health.to_owned(),
                height,
                peers,
                age,
                n.rpc_port.to_string(),
                n.p2p_port.to_string(),
            ];
            let row = HEADINGS
                .iter()
                .zip(cells)
                .map(|(heading, content)| format!(r#"<td data-label="{heading}">{content}</td>"#))
                .collect::<String>();
            groups
                .entry(member.magic)
                .or_default()
                .push(format!("<tr>{row}</tr>"));
        }
    }
    let has_labs = !groups.is_empty();
    for (magic, rows) in groups {
        body.push_str(&format!("<h2>Network {magic}</h2>"));
        if let Some(report) = reports.get(&magic) {
            use crate::core::consensus::quorum::Condition::*;
            let detail = match report.condition {
                Inactive => "Lab stopped.",
                IncompleteRoster => "Check for missing or duplicate validator identities.",
                BelowThreshold => "Below threshold. Restore missing validators first.",
                AtThreshold => "No spare validators. Avoid further downtime.",
                InsufficientEvidence => "Insufficient evidence. Check sampling, RPC and peers.",
                HeightsApart => "No threshold group within one block. Compare chain progress.",
                Partial => "Check lagging or unobserved validators.",
                Aligned if report.configured == 1 => "Single validator. No redundancy.",
                Aligned => "All sampled heights are within one block.",
            };
            let kind = match report.severity() {
                crate::events::EventSeverity::Critical => "danger",
                crate::events::EventSeverity::Warning => "warn",
                _ => "ok",
            };
            body.push_str(&html::notice(kind,&format!("Validator processes {}/{} · dBFT threshold {} · Valid samples {} · Within one block {}. {detail}{}",
                report.running,report.configured,report.required,report.sampled,report.aligned,
                if report.monitor_enabled {""}else{" Monitoring is off."})));
        }
        body.push_str(r#"<div class="lab-members">"#);
        body.push_str(&html::table(&HEADINGS, &rows));
        body.push_str(r#"</div><div class="lab-controls">"#);
        body.push_str(&format!(r#"<form method="post" action="/private-network" class="actions">
            <input type="hidden" name="magic" value="{magic}"><button class="btn" name="action" value="start">Start stopped nodes</button>
            <button class="btn" name="action" value="stop">Stop lab</button>{working}</form>"#));
        body.push_str(&format!(r#"<form method="post" action="/private-network" class="actions">
            <input type="hidden" name="magic" value="{magic}">
            <input type="hidden" name="action" value="export">
            <button class="btn" type="submit">Export launch pack</button>{working}</form>
            <p class="muted">Stop the lab before exporting. The launch pack records this network magic, its members and their ports.</p>"#));
        if !options.is_empty() {
            body.push_str(&format!(r#"<form method="post" action="/private-network" class="actions">
                <input type="hidden" name="magic" value="{magic}">
                <input type="hidden" name="action" value="replica">
                <label class="field"><span>Observer runtime</span><select name="package" required>{options}</select></label>
                <button type="submit" class="btn">Add read-only replica</button>{working}</form>
                <p class="muted">The replica syncs into a new store and never receives validator keys. Compare its execution after it catches up.</p>"#));
        }
        body.push_str("</div>");
    }
    if has_labs {
        body.push_str("<h2>Create a lab</h2>");
    }
    if options.is_empty() {
        body.push_str(&html::notice(
            "warn",
            "Install a neo-go runtime for this platform to create a lab.",
        ));
    } else {
        body.push_str(&format!(r#"<form method="post" action="/private-network">
            <label class="field"><span>Installed runtime</span><select name="package" required>{options}</select></label>
            <p>Creation starts the nodes and generates a separate encrypted test wallet for every validator. The local node needs its unlock password on disk. Never fund these wallets or use them outside the lab.</p>
            <p class="muted">Seven nodes includes four validators, one RPC node, one state node and one indexer. Key generation may take a minute.</p>
            <div class="actions"><button type="submit" class="btn primary" name="action" value="1">Create 1 node</button>
            <button type="submit" class="btn" name="action" value="4">Create 4 nodes</button>
            <button type="submit" class="btn" name="action" value="7">Create 7 nodes</button>{preparing}</div></form>"#));
    }
    Ok(body)
}

#[derive(serde::Deserialize)]
pub struct Request {
    pub(super) action: String,
    pub(super) package: Option<String>,
    pub(super) magic: Option<u32>,
    /// Present only on the second post of a stop, after the review page.
    #[serde(default)]
    pub(super) confirm: Option<String>,
    /// The members the review page listed, comma separated. A confirmed stop is
    /// checked against them, so the button cannot act on a lab that changed
    /// between the review and the click.
    #[serde(default)]
    pub(super) reviewed: Option<String>,
}

pub async fn apply(State(state): State<WebState>, Form(req): Form<Request>) -> Response {
    // Stopping a lab takes every validator in it out of service at once, so the
    // first post answers with a review page and changes nothing. The assistant
    // already reviews a lab operation against the members it planned for; the
    // page button had no such step, and a prompt drawn by the bundled script
    // would not appear at all under this content security policy.
    if req.action == "stop" && req.confirm.as_deref() != Some("yes") {
        let magic = req.magic;
        let body = tokio::task::spawn_blocking(move || review_stop(&state, magic))
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Unable to load the lab")))
            .unwrap_or_else(|error| html::notice("danger", &error.to_string()));
        return Html(html::layout("Private labs", "labs", "", &body)).into_response();
    }
    let result = tokio::task::spawn_blocking(move || {
        // A confirmed stop is pinned to the members the review page showed. The
        // assistant already plans against the members it proposed; the page
        // button used to stop whatever the lab happened to contain when the
        // click arrived.
        let expected = if req.action == "stop" {
            Some(reviewed_members(&state, req.reviewed.as_deref())?)
        } else {
            None
        };
        operate_reviewed(&state, req, expected, None)
    })
    .await
    .unwrap_or_else(|_| {
        Err(anyhow::anyhow!(
            "Lab operation failed. Check the node list."
        ))
    });
    let flash = result.map_or_else(|e| html::Flash::danger(e.to_string()), html::Flash::ok);
    Redirect::to(&flash.redirect("/private-network")).into_response()
}

/// What stopping this lab would do, and the only button that does it.
fn review_stop(state: &WebState, magic: Option<u32>) -> Result<String> {
    let magic = magic.context("Select a lab")?;
    let repository = &state.engine_state().repository;
    let groups = repository.lab_groups()?;
    let mut members = repository
        .list_nodes()?
        .into_iter()
        .filter(|node| groups.get(&node.id) == Some(&magic))
        .collect::<Vec<_>>();
    members.sort_by(|left, right| left.id.cmp(&right.id));
    ensure!(
        !members.is_empty(),
        "No private lab with network magic {magic} is hosted in this workspace."
    );
    let running = members
        .iter()
        .filter(|node| node.status.is_active() || node.pid.is_some())
        .count();
    let rows = members
        .iter()
        .map(|node| {
            html::row(&[
                html::cell(&node.name),
                html::cell(&node.node_type.to_string()),
                html::cell(node.status.label()),
                html::cell(
                    &node
                        .pid
                        .map_or_else(|| "no process".to_string(), |pid| pid.to_string()),
                ),
            ])
        })
        .collect::<Vec<_>>();
    let reviewed = members
        .iter()
        .map(|node| node.id.as_str())
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!(
        r#"{breadcrumb}
{head}
{consequence}
{table}
<form method="post" action="/private-network">
<input type="hidden" name="action" value="stop">
<input type="hidden" name="confirm" value="yes">
<input type="hidden" name="magic" value="{magic}">
<input type="hidden" name="reviewed" value="{reviewed}">
<div class="form-actions">
<button class="danger" type="submit">Stop this lab</button>
<a class="btn" href="/private-network">Cancel</a>
{pending}
</div>
</form>"#,
        breadcrumb = html::breadcrumb(&[("Private labs", "/private-network"), ("Stop lab", "")]),
        head = html::page_head("Stop this lab?", "Nothing has been changed yet.", ""),
        consequence = html::notice(
            "danger",
            &format!(
                "{running} of {} members are running and will be signalled to stop. The lab's chain stops advancing while they are down; the stores stay on disk and nothing is deleted. Members that are already stopped are left alone.",
                members.len()
            )
        ),
        table = html::table(&["Member", "Client", "State", "Process"], &rows),
        reviewed = html::escape(&reviewed),
        pending = html::pending_marker("Stopping…"),
    ))
}

/// The members the review page listed, re-read so the stop is checked against
/// what the operator actually confirmed.
fn reviewed_members(
    state: &WebState,
    reviewed: Option<&str>,
) -> Result<Vec<crate::types::NodeConfig>> {
    let ids: Vec<&str> = reviewed
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .collect();
    ensure!(
        !ids.is_empty(),
        "This stop was not confirmed from a review page. Start again from the lab page."
    );
    let mut members: Vec<_> = state
        .workspace
        .list_nodes()?
        .into_iter()
        .filter(|node| ids.contains(&node.id.as_str()))
        .collect();
    ensure!(
        members.len() == ids.len(),
        "私链成员或进程状态已变化，请重新确认。"
    );
    members.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(members)
}

fn export_lab_launch_pack(state: &WebState, magic: u32) -> Result<String> {
    let engine = state.engine_state();
    let repo = &engine.repository;
    let members = repo.lab_members_for_export(magic)?;
    ensure!(
        !members.is_empty(),
        "No private lab with network magic {magic} is hosted in this workspace."
    );
    let roles = repo.list_node_roles()?;
    let template = match repo.lab_template(magic)? {
        Some(template) => template,
        None => infer_lab_template(&members)?,
    };
    let node_type = members[0].0.node_type;
    ensure!(
        members.iter().all(|(node, _, _)| {
            node.node_type == node_type && node.network == crate::types::Network::Private
        }),
        "private lab members must all be the same runtime on a private network"
    );
    let mut plan_nodes = Vec::with_capacity(members.len());
    for (node, profile, _) in &members {
        let fallback = if profile.consensus_enabled {
            crate::roles::NodeRole::Consensus
        } else {
            crate::roles::NodeRole::RpcApi
        };
        let role = roles.get(&node.id).copied().unwrap_or(fallback);
        plan_nodes.push(PrivateNetworkNodePlan {
            name: node.name.clone(),
            node_type: node.node_type,
            role,
            network: node.network,
            storage_engine: node.storage_engine,
            rpc_port: node.rpc_port,
            p2p_port: node.p2p_port,
            ws_port: node.ws_port,
        });
    }
    let committee_keys = members
        .iter()
        .filter(|(_, profile, _)| profile.consensus_enabled)
        .find_map(|(_, profile, _)| {
            (!profile.committee_public_keys.is_empty())
                .then(|| profile.committee_public_keys.clone())
        })
        .unwrap_or_default();
    ensure!(
        !committee_keys.is_empty(),
        "private lab has no committee public keys"
    );
    let committee = CommitteeRoster::from_public_keys(&committee_keys.join(","))?;
    let node_root_dir = state.workspace_child_dir("nodes");
    let mut wallets = BTreeMap::new();
    for (node, profile, has_wallet) in &members {
        if profile.consensus_enabled && *has_wallet {
            let work_dir = crate::types::node_workspace_path(&node_root_dir, &node.id)?;
            let (wallet, _, _) = repo.lab_wallet(node, &work_dir)?;
            wallets.insert(node.id.clone(), wallet);
        }
    }
    let export = PrivateNetworkDeploymentExporter::write(PrivateNetworkDeploymentRequest {
        plan: PrivateNetworkPlan {
            template,
            node_type,
            nodes: plan_nodes,
        },
        nodes: members.into_iter().map(|(node, _, _)| node).collect(),
        plugin_states: state.workspace.list_all_plugin_states()?,
        committee,
        network_magic: Some(magic),
        wallets,
        output_dir: state.workspace_child_dir("private-networks"),
        node_root_dir,
    })?;
    let message = format!(
        "Exported launch pack for network {magic:08x} to {} ({} nodes).",
        export.manifest_path.display(),
        export.node_count
    );
    match repo.record_event(crate::events::NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind: crate::events::EventKind::PrivateNetworkLaunchPackExported,
        severity: crate::events::EventSeverity::Info,
        message: format!(
            "private network {magic:08x} launch pack exported to {} ({} node(s))",
            export.manifest_path.display(),
            export.node_count
        ),
    }) {
        Ok(_) => Ok(message),
        Err(error) => {
            log::warn!(
                "private network {magic:08x} launch pack was exported but its journal entry could not be recorded: {error}"
            );
            Ok(format!(
                "{message} The journal entry could not be recorded: {error}"
            ))
        }
    }
}

fn infer_lab_template(
    members: &[(
        crate::types::NodeConfig,
        crate::config::RuntimeConfigProfile,
        bool,
    )],
) -> Result<PrivateNetworkTemplate> {
    let consensus = members
        .iter()
        .filter(|(_, profile, _)| profile.consensus_enabled)
        .count();
    match consensus {
        1 => Ok(PrivateNetworkTemplate::SingleValidator),
        4 if members.len() <= 4 => Ok(PrivateNetworkTemplate::FourValidators),
        4 => Ok(PrivateNetworkTemplate::SevenNodeLab),
        _ => anyhow::bail!("private lab has an unknown shape"),
    }
}

pub(super) fn operate_reviewed(
    state: &WebState,
    req: Request,
    expected_nodes: Option<Vec<crate::types::NodeConfig>>,
    expected_runtime: Option<&crate::runtime::RuntimeInstallation>,
) -> Result<String> {
    // The permit is this workspace's, held in its server state. A
    // process-wide one refused a lab operation here because an unrelated
    // workspace in the same process was busy.
    let _permit = state
        .lab_operation
        .try_acquire()
        .context("Another private lab operation is in progress")?;
    let engine = state.engine_state();
    let repo = &engine.repository;
    if req.action == "export" {
        let magic = req.magic.context("Select a lab")?;
        return export_lab_launch_pack(state, magic);
    }
    let stop = req.action == "stop";
    let members = if let Some(magic) = req.magic {
        let groups = repo.lab_groups()?;
        let mut nodes = repo
            .list_nodes()?
            .into_iter()
            .filter(|n| groups.get(&n.id) == Some(&magic))
            .collect::<Vec<_>>();
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        if let Some(expected) = expected_nodes {
            ensure!(nodes == expected, "私链成员或进程状态已变化，请重新确认。");
        }
        Some(nodes)
    } else {
        None
    };
    let mut materialized_note: Option<String> = None;
    let nodes = if matches!(req.action.as_str(), "start" | "stop") {
        members.context("Select a lab")?
    } else {
        let template = match req.action.as_str() {
            "replica" => None,
            "1" => Some(PrivateNetworkTemplate::SingleValidator),
            "4" => Some(PrivateNetworkTemplate::FourValidators),
            "7" => Some(PrivateNetworkTemplate::SevenNodeLab),
            _ => anyhow::bail!("Select a 1, 4 or 7 node lab"),
        };
        let package = req.package.context("Select an installed runtime")?;
        let runtime = repo
            .list_runtime_installations()?
            .into_iter()
            .find(|r| r.package_id == package)
            .context("Runtime is no longer installed")?;
        ensure!(
            expected_runtime.is_none_or(|expected| expected == &runtime),
            "运行版本已变化，请重新确认。"
        );
        if let Some(template) = template {
            let (created, note) = repo.create_private_lab_journalled(
                &state.workspace_child_dir("nodes"),
                template,
                &runtime,
            )?;
            materialized_note = note;
            created
        } else {
            vec![repo.add_lab_replica(req.magic.context("Choose a lab")?, &runtime)?]
        }
    };
    if nodes.is_empty() {
        anyhow::bail!(
            "{}",
            req.magic.map_or_else(
                || "No private lab is hosted in this workspace.".to_string(),
                |magic| format!(
                    "No private lab with network magic {magic} is hosted in this workspace."
                ),
            )
        );
    }
    let mut errors = Vec::new();
    let mut changed = 0;
    for node in &nodes {
        let result = if stop {
            if node.status.is_stopped() && node.pid.is_none() {
                continue;
            }
            supervision::stop_node(&engine, node)
        } else {
            if node.status.is_running() {
                continue;
            }
            // The operator trail, not the bare launch. The loop folds every
            // failure into one flash line that names the lab, so a member that
            // never came up used to leave nothing in its own journal: an
            // operator or a copilot reading that node later saw no failed start,
            // and no alert ever routed. The node page, the batch bar and the
            // chat all journal this through `operator_launch`.
            supervision::operator_launch(&engine, node, LaunchAction::Start)
        };
        match result {
            Ok(_) => changed += 1,
            Err(e) => errors.push(format!("{} · {e}", node.name)),
        }
    }
    if !errors.is_empty() {
        let details = errors
            .iter()
            .take(7)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        let note = materialized_note
            .as_ref()
            .map(|note| format!("\n{note}"))
            .unwrap_or_default();
        anyhow::bail!(
            "{} of {} lab operations failed. Completed {changed}, skipped {}. Check each affected node before retrying.\n{details}{note}",
            errors.len(),
            nodes.len(),
            nodes.len() - changed - errors.len()
        );
    }
    let action = if stop { "Stopped" } else { "Started" };
    let note = materialized_note
        .map(|note| format!(" {note}"))
        .unwrap_or_default();
    Ok(format!(
        "{action} {changed} of {} lab nodes.{note}",
        nodes.len()
    ))
}
