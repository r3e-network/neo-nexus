use crate::{
    core::chain_comparison::{
        Audit, Comparison, ExecutionCheck, InteractivePair, ProtectedPlan, ReadRoute, RouteRequest,
        Verdict, Window,
    },
    types::NodeConfig,
    web::{html, WebState},
};
use axum::{
    extract::{Path, Query, State},
    response::{Html, IntoResponse, Redirect, Response},
};

#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub struct Selection {
    left: String,
    right: String,
    height: String,
    from_height: String,
    tx_offset: String,
    trace: bool,
}

#[derive(serde::Deserialize)]
pub struct Switch {
    #[serde(default)]
    action: String,
    #[serde(default)]
    offline: String,
    #[serde(default)]
    witness: String,
    #[serde(default)]
    standby: String,
    left: String,
    #[serde(default)]
    right: String,
    name: String,
}

pub async fn switch(
    State(state): State<WebState>,
    axum::Form(req): axum::Form<Switch>,
) -> axum::response::Redirect {
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        let repo = state.engine_state().repository;
        if req.action == "remove" {
            repo.remove_route(&req.name, &req.left)?;
            return Ok(format!(
                "Removed read route {}. The node is unchanged.",
                req.name
            ));
        }
        let nodes = repo.list_nodes()?;
        let get = |id: &str| {
            nodes
                .iter()
                .find(|n| n.id == id)
                .ok_or_else(|| anyhow::anyhow!("node {id} was not found"))
        };
        let target = get(&req.right)?;
        let route = match req.action.as_str() {
            "create_guarded" => {
                ProtectedPlan::create(&repo, &req.name, target, get(&req.left)?, None)?
                    .apply(&repo)?
            }
            "handoff" => {
                let plan = ProtectedPlan::handoff(&repo, &req.name, get(&req.left)?, target)?;
                anyhow::ensure!(
                    plan.matches_guard(&req.witness, &req.standby),
                    "Guard members changed. Reload the route before switching."
                );
                plan.apply(&repo)?
            }
            "" | "switch" => crate::core::chain_comparison::switch_route(
                &repo,
                &req.name,
                get(&req.left)?,
                target,
            )?,
            "recover" => crate::core::chain_comparison::recover_route(
                &repo,
                &req.name,
                get(&req.offline)?,
                get(&req.left)?,
                target,
            )?,
            _ => anyhow::bail!("Unknown route operation"),
        };
        Ok(format!(
            "Read route {} now points to {}. Verified at block {}.",
            route.name, target.name, route.height
        ))
    })
    .await
    .unwrap_or_else(|_| Err(anyhow::anyhow!("Read route operation failed")));
    let flash = result.map_or_else(|e| html::Flash::danger(e.to_string()), html::Flash::ok);
    axum::response::Redirect::to(&flash.redirect("/compare"))
}

/// GET /compare/routes/{name}/delete — the confirmation step before a route
/// and its saved checkpoint are forgotten.
///
/// The row used a data-confirm prompt, which is behaviour of the bundled
/// script: with scripting disabled one click removed the route and stopped
/// routed queries with nothing in between to read.
pub async fn remove_route_form(
    State(state): State<WebState>,
    Path(name): Path<String>,
) -> Response {
    let result = tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        let repo = state.engine_state().repository;
        let route = match repo.read_route(&name) {
            Ok(Some(route)) => route,
            Ok(None) => anyhow::bail!("no read route named {name}"),
            Err(error) => anyhow::bail!(
                "The read routes could not be read ({error}), so {name} was not confirmed to exist and nothing was removed. Try again."
            ),
        };
        let nodes = repo.list_nodes()?;
        let node_name = |id: &str| {
            nodes
                .iter()
                .find(|node| node.id == id)
                .map_or_else(|| format!("{id} (unavailable)"), |node| node.name.clone())
        };
        let witness = route
            .guard
            .as_ref()
            .map_or_else(|| "none".to_string(), |guard| node_name(&guard.witness_id));
        let standby = route
            .guard
            .as_ref()
            .and_then(|guard| guard.standby_id.as_deref())
            .map_or_else(|| "none".to_string(), node_name);
        Ok(format!(
            r#"{breadcrumb}
{head}
{detail}
<dl class="token-meta" style="display: grid; grid-template-columns: 120px 1fr; gap: 8px; font-size: 13px;">
    <dt class="muted">Route</dt>
    <dd class="mono">{route}</dd>
    <dt class="muted">Read target</dt>
    <dd>{target}</dd>
    <dt class="muted">Saved height</dt>
    <dd class="mono">{height}</dd>
    <dt class="muted">Witness</dt>
    <dd>{witness}</dd>
    <dt class="muted">Standby</dt>
    <dd>{standby}</dd>
</dl>
<form method="post" action="/compare">
<input type="hidden" name="action" value="remove">
<input type="hidden" name="name" value="{route_value}">
<input type="hidden" name="left" value="{node_id}">
<div class="form-actions">
<button class="danger" type="submit">Remove route</button>
<a class="btn" href="/compare">Cancel</a>
</div>
</form>"#,
            breadcrumb = html::breadcrumb(&[("Compare nodes", "/compare"), ("Remove route", "")]),
            head = html::page_head(
                &format!("Remove route {}?", route.name),
                "Routed queries using this name will stop until it is created again.",
                "",
            ),
            detail = html::notice(
                "warn",
                "Removing this route forgets its saved checkpoint, guard witnesses and incident records. Nodes, their chain data and signing duties are not changed.",
            ),
            route = html::escape(&route.name),
            route_value = html::escape(&route.name),
            target = html::escape(&node_name(&route.node_id)),
            height = route.height,
            witness = html::escape(&witness),
            standby = html::escape(&standby),
            node_id = html::escape(&route.node_id),
        ))
    })
    .await;
    match result {
        Ok(Ok(body)) => Html(html::layout(
            "Compare nodes",
            "monitor",
            html::Flash::default(),
            &body,
        ))
        .into_response(),
        Ok(Err(error)) => {
            let flash = html::Flash::danger(error.to_string());
            Redirect::to(&flash.redirect("/compare")).into_response()
        }
        Err(_) => {
            let flash =
                html::Flash::danger("The route removal confirmation could not be rendered.");
            Redirect::to(&flash.redirect("/compare")).into_response()
        }
    }
}

pub async fn page(
    State(state): State<WebState>,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
    Query(query): Query<Selection>,
    headers: axum::http::HeaderMap,
) -> Html<String> {
    let session = crate::web::router::session_from_cookie(headers.get(axum::http::header::COOKIE))
        .map(str::to_owned);
    let (request, _lifetime) = tokio::sync::oneshot::channel::<()>();
    let body = tokio::task::spawn_blocking(move || {
        let active = || !request.is_closed() && state.auth.session_is_current(session.as_deref());
        anyhow::ensure!(active(), "Comparison cancelled.");
        render(&state, &query, &active)
    })
    .await
    .unwrap_or_else(|_| Err(anyhow::anyhow!("comparison task failed")))
    .unwrap_or_else(|err| html::notice("danger", &err.to_string()));
    Html(html::layout(
        "Compare nodes",
        "monitor",
        html::flash(raw.as_deref()),
        &body,
    ))
}

fn render(state: &WebState, q: &Selection, active: &dyn Fn() -> bool) -> anyhow::Result<String> {
    let repo = state.engine_state().repository;
    let nodes = state.workspace.list_nodes()?;
    let labs = repo.lab_groups()?;
    let options = |selected: &str| {
        nodes
            .iter()
            .map(|n| {
                let disabled = if n.status.is_running() && n.rpc_port > 0 {
                    ""
                } else {
                    " disabled"
                };
                let checked = if selected == n.id { " selected" } else { "" };
                format!(
                    r#"<option value="{}"{checked}{disabled}>{} · {} {} · {} · {}</option>"#,
                    html::escape(&n.id),
                    html::escape(&n.name),
                    n.node_type,
                    html::escape(&n.runtime_version),
                    labs.get(&n.id)
                        .map_or_else(|| n.network.to_string(), |magic| format!("private {magic}")),
                    n.status
                )
            })
            .collect::<String>()
    };
    let mut body = html::page_head("Compare nodes",
        "Check independent clients at the same block height. Select two running nodes on the same network with RPC enabled.",
        r#"<a class="btn" href="/nodes">Nodes</a> <a class="btn" href="/alerts">Alert routes</a>"#);
    body.push_str(&format!(r#"<form class="actions" method="get" action="/compare">
    <label class="field"><span>First node</span><select name="left" required><option value="">Select node</option>{}</select></label>
    <label class="field"><span>Second node</span><select name="right" required><option value="">Select node</option>{}</select></label>
    <label class="field"><span>Block height</span><input type="number" min="0" name="height" placeholder="Latest common" value="{}"></label>
    <button class="btn primary" type="submit">Compare</button>
    <details {}><summary>Check a range or transaction outputs</summary>
    <p>Enter the last block above and a start height below to check up to 64 blocks. For a single block, set an offset to compare eight transactions starting at that position. A mismatch can trigger checks on up to two other local replicas.</p>
    <div class="actions">
    <label class="field"><span>Start height</span><input type="number" min="0" name="from_height" placeholder="Single block" value="{}"></label>
    <label class="field"><span>Transaction offset</span><input type="number" min="0" max="9999" name="tx_offset" placeholder="Starts at 0" value="{}"></label>
    <label class="field"><span>Extended check</span><span><input type="checkbox" name="trace" value="true" {}> Compare up to 64 transactions at this height</span></label>
    </div></details></form>"#,options(&q.left),options(&q.right),html::escape(&q.height),if !q.trace&&q.from_height.is_empty()&&q.tx_offset.is_empty(){""}else{"open"},html::escape(&q.from_height),html::escape(&q.tx_offset),if q.trace{"checked"}else{""}));
    let progress = repo.chain_progress(None)?;
    if !progress.is_empty() {
        let monitor = repo.load_rpc_health_monitor_policy()?;
        let now = crate::web::time::now_unix();
        let mut rows = Vec::new();
        for record in &progress {
            let [a, b] = &record.nodes;
            let first = nodes.iter().find(|n| n.id == *a);
            let second = nodes.iter().find(|n| n.id == *b);
            let ready = [first, second]
                .into_iter()
                .all(|n| n.is_some_and(|n| n.status.is_running() && n.rpc_port > 0));
            let age = now.saturating_sub(record.sampled_at);
            let mut notes = Vec::new();
            if !monitor.enabled {
                notes.push("Monitoring paused");
            }
            if !ready {
                notes.push("Waiting for both RPC nodes");
            }
            if age > monitor.interval_seconds.saturating_mul(3).max(30) {
                notes.push("Stale sample");
            }
            if record.disputed.is_some() {
                notes.push("Unresolved disagreement");
            }
            if record.last_height < record.high_water {
                notes.push("Common height fell");
            }
            if record.last_missing > 0 {
                notes.push("Missing evidence");
            }
            if notes.is_empty() {
                notes.push(if record.remaining > 0 {
                    "Catching up"
                } else {
                    "Queue empty"
                });
            }
            let mut pending = record.remaining.to_string();
            if let Some(span) = record.next_range {
                pending.push_str(&format!(" · first gap {}–{}", span.from, span.through));
                if ready && span.from <= record.last_height {
                    let end = span
                        .through
                        .min(record.last_height)
                        .min(span.from.saturating_add(63));
                    pending.push_str(&format!(r#" <a href="/compare?left={}&amp;right={}&amp;from_height={}&amp;height={}">Inspect {}–{}</a>"#,
                        html::urlencoding_lite(a),html::urlencoding_lite(b),span.from,end,span.from,end));
                }
            }
            rows.push(html::row(&[
                html::cell(&format!(
                    "{} ↔ {}",
                    first.map_or(a.as_str(), |n| &n.name),
                    second.map_or(b.as_str(), |n| &n.name)
                )),
                html::cell(&record.network_id.to_string()),
                html::cell(&format!("{age}s ago")),
                html::cell(&format!("{} / {}", record.last_height, record.high_water)),
                html::cell(&record.last_retried.to_string()),
                html::raw_cell(&pending),
                html::cell(&notes.join(" · ")),
            ]));
        }
        let open = if progress.iter().any(|r| r.remaining > 0) {
            " open"
        } else {
            ""
        };
        body.push_str(&format!("<details{open}><summary>Audit progress</summary><p>Up to 100 saved pairs. A clear queue covers sampled history only. Monitoring retries missing evidence automatically. Inspecting a range is read-only. To update a record now, use <code>run audit PEER</code> in the assistant.</p>"));
        body.push_str(&html::table(
            &[
                "Pair",
                "Network ID",
                "Sample",
                "Common / highest",
                "Retried",
                "Pending",
                "Status",
            ],
            &rows,
        ));
        body.push_str("</details>");
    }
    let disputes = repo.open_chain_disputes(None)?;
    if !disputes.is_empty() {
        let rows = disputes.iter().map(|record| {
            let [a,b] = &record.nodes;
            let lookup = |id:&str| nodes.iter().find(|n| n.id == id);
            let first = lookup(a);
            let second = lookup(b);
            let review = if [first, second].into_iter().all(|node|node.is_some_and(|n|n.status.is_running() && n.rpc_port > 0)) {
                format!(r#"<a class="btn small" href="/compare?left={}&amp;right={}&amp;from_height={}&amp;height={}">Recheck {}–{}</a>"#,
                    html::urlencoding_lite(a),html::urlencoding_lite(b),record.height,record.review_end(),record.height,record.review_end())
            } else {
                "Both RPC nodes must be running".to_string()
            };
            let evidence = serde_json::to_string_pretty(&record.first_evidence).unwrap_or_default();
            let inspection=record.execution_review.as_ref().map(|p|{
                let offset=p.difference_at.unwrap_or(p.resume_at);
                let label=if p.difference_at.is_some(){"Recheck differing transaction"}else{"Inspect next segment"};
                format!(r#"<p>Pending execution checks · {}<br>Block {} · {} transactions · <a href="/compare?left={}&amp;right={}&amp;height={}&amp;tx_offset={offset}&amp;trace=true">{label} at {offset}</a></p>"#,record.execution_reviews_pending,p.height,p.transactions,html::urlencoding_lite(a),html::urlencoding_lite(b),p.height)
            }).unwrap_or_default();
            html::row(&[
                html::cell(first.map_or(a.as_str(),|n|n.name.as_str())),
                html::cell(second.map_or(b.as_str(),|n|n.name.as_str())),
                html::cell(&record.network_id.to_string()),
                html::cell(&format!("{}–{}",record.height,record.through)),
                html::raw_cell(&format!("<details><summary>First evidence</summary><pre>{}</pre></details>{inspection}",html::escape(&evidence))),
                html::raw_cell(&review),
            ])
        }).collect::<Vec<_>>();
        body.push_str("<h2>Unresolved disagreements</h2><p>Up to 20 recent monitoring records. Check the original network and genesis before reviewing live data. Monitoring checks the remaining interval and rechecks each known output difference on blocks that still belong to the chain.</p>");
        body.push_str(&html::table(
            &[
                "First node",
                "Second node",
                "Network ID",
                "Pending blocks",
                "History",
                "Review",
            ],
            &rows,
        ));
    }
    let routes = repo.read_routes()?;
    if !routes.is_empty() {
        let incidents = repo.route_incident_counts()?;
        let rows = routes
            .iter()
            .map(|r| {
                route_row(
                    r,
                    &nodes,
                    &labs,
                    incidents.get(&r.name).copied().unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>();
        body.push_str("<h2>Read routes</h2><p>Each read verifies the checkpoint again. Add a witness to compare query results. A standby is optional and enables automatic recovery. Use <code>neo-nexus --route-query-json &lt;db&gt; &lt;route&gt; &lt;method&gt;</code> to see the evidence or ask the assistant for <code>route incidents NAME</code>.</p>");
        body.push_str("<p>For a protected route, ask the assistant for <code>route balance NAME ADDRESS</code>, <code>route governance NAME</code> (N3) or <code>route receipt NAME</code>. Enter the public transaction hash in the receipt form.</p>");
        body.push_str(&html::table(
            &[
                "Route",
                "Current target",
                "Status",
                "Network ID",
                "Checkpoint",
                "Actions",
            ],
            &rows,
        ));
    }
    if q.right.is_empty() {
        return Ok(body);
    }
    let lookup = |id: &str| nodes.iter().find(|node| node.id == id);
    let (left, right) = match (lookup(&q.left), lookup(&q.right)) {
        (Some(left), Some(right)) => (left, right),
        (left, right) => {
            // A selected node that is gone used to replace the whole page with
            // one generic error sentence, losing the form and the reason.
            let missing: Vec<&str> = [
                (left.is_none(), q.left.trim()),
                (right.is_none(), q.right.trim()),
            ]
            .into_iter()
            .filter(|(missing, id)| *missing && !id.is_empty())
            .map(|(_, id)| id)
            .collect();
            let problem = if missing.is_empty() {
                "Select two nodes to compare.".to_string()
            } else {
                format!(
                    "No instance named {} is registered in this workspace. It may have been deleted, or the link may be out of date, so nothing was compared.",
                    missing.join(" or ")
                )
            };
            body.push_str(&html::notice("warn", &problem));
            return Ok(body);
        }
    };
    let pair = InteractivePair {
        repo: &repo,
        labs: &labs,
        nodes: &nodes,
        left,
        right,
        request: RouteRequest::session(active),
    };
    let number = |text: &str| {
        if text.trim().is_empty() {
            Ok(None)
        } else {
            text.trim().parse::<u64>().map(Some)
        }
    };
    let Ok(height) = number(&q.height) else {
        body.push_str(&html::notice(
            "warn",
            "Enter a non-negative integer for block height.",
        ));
        return Ok(body);
    };
    if q.trace || !q.from_height.is_empty() || !q.tx_offset.is_empty() {
        let Some(through) = height else {
            body.push_str(&html::notice(
                "warn",
                "Enter a block height above to run a range or transaction check.",
            ));
            return Ok(body);
        };
        let selection = (|| -> anyhow::Result<_> {
            let from = number(&q.from_height)?.unwrap_or(through);
            let offset = number(&q.tx_offset)?.map(usize::try_from).transpose()?;
            Window::selection(from, through, offset, q.trace)
        })();
        match selection.and_then(|window| pair.audit(window)) {
            Ok(range) => body.push_str(&range_result(&range, left, right)),
            Err(err) => body.push_str(&html::notice(
                "warn",
                &format!("Cannot check this interval. {err}"),
            )),
        }
        return Ok(body);
    }
    match pair.compare(height) {
        Ok(report) => body.push_str(&result(&report, left, right, true)),
        Err(err) => body.push_str(&html::notice(
            "warn",
            &format!("Cannot verify this pair. {err}"),
        )),
    }
    Ok(body)
}

fn route_row(
    r: &ReadRoute,
    nodes: &[NodeConfig],
    labs: &std::collections::HashMap<String, u32>,
    incidents: usize,
) -> String {
    let current = nodes.iter().find(|n| n.id == r.node_id);
    let name = html::escape(&r.name);
    let id = html::escape(&r.node_id);
    let mut actions = String::new();
    if incidents > 0 {
        actions.push_str(&format!(r#"<p><strong>Unresolved query differences · {incidents}</strong><br>Ask the assistant for <code>route incidents {name}</code></p>"#));
    }
    if r.guard.is_none() && current.is_some_and(|n| n.status.is_running()) {
        actions.push_str(&format!(r#"<details><summary>Single target · add witness</summary><p>In the <a href="/assistant?node={id}">assistant</a>, enter <code>guard route {name} WITNESS [STANDBY]</code>. Review the node IDs before confirming.</p></details>"#));
    }
    if let Some(guard) = &r.guard {
        let label = |id: &str| {
            html::escape(
                nodes
                    .iter()
                    .find(|n| n.id == id)
                    .map_or("Unavailable", |n| n.name.as_str()),
            )
        };
        actions.push_str(&format!(r#"<p>Witness · {}<br>Standby · {}</p><a class="btn small" href="/assistant?node={id}">Manage guard</a>"#,label(&guard.witness_id),guard.standby_id.as_deref().map_or_else(||"None · automatic recovery off".into(),label)));
        if let Some(old) =
            current.filter(|n| n.status.is_running() || (!n.status.is_active() && n.pid.is_none()))
        {
            let witness = html::escape(&guard.witness_id);
            let standby = html::escape(guard.standby_id.as_deref().unwrap_or_default());
            let mut choices = String::new();
            for next in nodes.iter().filter(|n| {
                n.status.is_running()
                    && n.rpc_port != 0
                    && n.rpc_port != old.rpc_port
                    && n.id != old.id
                    && n.network == old.network
                    && n.node_type.family() == old.node_type.family()
                    && (old.status.is_running() || n.id != guard.witness_id)
                    && labs
                        .get(&n.id)
                        .is_none_or(|magic| u64::from(*magic) == r.network_id)
            }) {
                let effect = if next.id == guard.witness_id {
                    "current target becomes witness"
                } else if guard.standby_id.as_ref() == Some(&next.id) {
                    "uses standby, automatic recovery turns off"
                } else {
                    "keep current guard members"
                };
                choices.push_str(&format!(
                    r#"<option value="{}">{} · {} {} · {effect}</option>"#,
                    html::escape(&next.id),
                    html::escape(&next.name),
                    next.node_type,
                    html::escape(&next.runtime_version)
                ));
            }
            if !choices.is_empty() {
                actions.push_str(&format!(r#"<details><summary>Switch with witness checks</summary>
                    <p>The current route stays guarded during verification. Signing duties and data directories stay in place.</p>
                    <form method="post" action="/compare" data-confirm="Verify and switch protected route {name} using the selected roles?">
                    <input type="hidden" name="action" value="handoff"><input type="hidden" name="name" value="{name}">
                    <input type="hidden" name="left" value="{id}"><input type="hidden" name="witness" value="{witness}"><input type="hidden" name="standby" value="{standby}">
                    <label class="field"><span>New read target</span><select required name="right"><option value="">Select replica</option>{choices}</select></label>
                    <button type="submit" class="btn primary">Verify and switch</button></form></details>"#));
            } else {
                actions.push_str(
                    "<p>Start another replica on this network to switch with a witness.</p>",
                );
            }
        }
    } else if let Some(old) = current.filter(|n| !n.status.is_active() && n.pid.is_none()) {
        let candidates = nodes
            .iter()
            .filter(|n| {
                n.status.is_running()
                    && n.rpc_port != 0
                    && n.rpc_port != old.rpc_port
                    && n.network == old.network
                    && n.node_type.family() == old.node_type.family()
                    && labs
                        .get(&n.id)
                        .is_none_or(|magic| u64::from(*magic) == r.network_id)
            })
            .collect::<Vec<_>>();
        if candidates.len() >= 2 {
            let options = candidates
                .iter()
                .map(|n| {
                    format!(
                        r#"<option value="{}">{} · {} {}</option>"#,
                        html::escape(&n.id),
                        html::escape(&n.name),
                        n.node_type,
                        html::escape(&n.runtime_version)
                    )
                })
                .collect::<String>();
            actions.push_str(&format!(r#"<details><summary>Recover route</summary>
                <p>Choose two different running replicas. Both must match the saved checkpoint and agree at the witness tip.</p>
                <form method="post" action="/compare" data-confirm="Recover {name} using the selected replicas?">
                <input type="hidden" name="action" value="recover"><input type="hidden" name="name" value="{name}"><input type="hidden" name="offline" value="{id}">
                <label class="field"><span>Witness</span><select name="left" required><option value="">Select witness</option>{options}</select></label>
                <label class="field"><span>New target</span><select name="right" required><option value="">Select target</option>{options}</select></label>
                <button class="btn primary" type="submit">Verify and recover</button></form></details>"#));
        } else {
            actions.push_str("<p>Start the original target or two other RPC replicas of this network to recover.</p>");
        }
    }
    actions.push_str(&format!(
        r#"<a class="btn small danger" href="/compare/routes/{encoded}/delete" title="Remove read route {name} and its saved checkpoint">Remove route</a>"#,
        encoded = html::urlencoding_lite(&r.name),
        name = name,
    ));
    html::row(&[
        html::cell(&r.name),
        html::cell(current.map_or("Unavailable", |n| n.name.as_str())),
        html::cell(current.map_or("Unknown", |n| n.status.label())),
        html::cell(&r.network_id.to_string()),
        html::raw_cell(&format!(
            r#"<details><summary>Block {}</summary><p>Block hash <code>{}</code></p><p>State root <code>{}</code></p><p>Genesis <code>{}</code></p></details>"#,
            r.height,
            html::escape(&r.block_hash),
            html::escape(&r.state_root),
            html::escape(&r.genesis)
        )),
        html::raw_cell(&actions),
    ])
}

fn execution_page(page: &ExecutionCheck, left: &NodeConfig, right: &NodeConfig) -> String {
    use crate::core::chain_comparison::ExecutionOutcome::*;
    let mut body = String::from("<h3>Transaction evidence</h3>");
    let (level,headline)=match page.outcome {
        PageAgrees if page.offset==0 && page.next_offset.is_none() =>("ok","All available transaction outputs agree. State writes and native hooks still require separate checks."),
        PageAgrees=>("info","Checked outputs agree for this page only."),
        OutputMismatch=>("danger","Transaction outputs differ. Check the indicated fields and compare independent client results before attributing the cause."),
        ListMismatch=>("danger","The transaction lists differ for the same block hash. Execution cannot be compared."),
        Incomplete=>("warn","Evidence is incomplete. Check application logs, receipt retention and RPC availability."),
        BlockChanged=>("warn","Could not confirm the same block after reading transaction outputs. The comparison was discarded."),
        InvalidOffset=>("warn","Transaction offset is outside this block."),
    };
    body.push_str(&html::notice(level, headline));
    let count = page
        .transactions
        .map_or_else(|| "unknown".into(), |n| n.to_string());
    body.push_str(&format!(
        "<p>Block {} · Offset {} · Compared {} · Block total {count}</p>",
        page.height, page.offset, page.compared
    ));
    if let Some(i) = page.transaction_index {
        body.push_str(&format!(
            "<p>Transaction index {i} <code>{}</code></p>",
            html::escape(page.transaction_id.as_deref().unwrap_or(""))
        ));
    }
    if let (Some(a), Some(b)) = (&page.left, &page.right) {
        let state = |ok| if ok { "Success" } else { "Failed" };
        let mut rows = vec![
            html::row(&[
                html::cell("Execution"),
                html::cell(state(a.success)),
                html::cell(state(b.success)),
            ]),
            html::row(&[
                html::cell("Gas used"),
                html::cell(&a.gas_used.to_string()),
                html::cell(&b.gas_used.to_string()),
            ]),
            html::row(&[
                html::cell("Events"),
                html::cell(&a.event_count.to_string()),
                html::cell(&b.event_count.to_string()),
            ]),
        ];
        if let (Some(x), Some(y)) = (a.stack_items, b.stack_items) {
            rows.push(html::row(&[
                html::cell("Stack items"),
                html::cell(&x.to_string()),
                html::cell(&y.to_string()),
            ]));
        }
        body.push_str(&html::table(&["Output", &left.name, &right.name], &rows));
        let paths = page
            .locations
            .iter()
            .map(|l| format!("<code>{}</code>", html::escape(&l.path)))
            .collect::<Vec<_>>()
            .join(" · ");
        body.push_str(&format!("<p>First difference per field · {paths}</p>"));
    }
    for (side, reason) in [(left, page.left_issue), (right, page.right_issue)] {
        if let Some(issue) = reason {
            body.push_str(&html::notice("warn", &format!("{} · {issue}", side.name)));
        }
    }
    if let Some(offset) = page.next_offset {
        body.push_str(&format!(r#"<a class="btn" href="/compare?left={}&amp;right={}&amp;height={}&amp;tx_offset={offset}&amp;trace=true">Continue from transaction {offset}</a>"#,
            html::urlencoding_lite(&left.id),html::urlencoding_lite(&right.id),page.height));
    }
    body
}

fn range_result(range: &Audit, left: &NodeConfig, right: &NodeConfig) -> String {
    let count = range.through - range.from + 1;
    let examined = range.checked as u64;
    let class = if range.verified() {
        "ok"
    } else if range.focus.divergence.is_some() {
        "danger"
    } else {
        "warn"
    };
    // The denominator used to be the whole range while the numerator
    // counted only the heights that were examined and agreed. "3 of 10
    // agree" was printed for a run that had looked at three heights and
    // found all three in agreement — which reads as seven disagreements
    // rather than seven heights nobody had checked.
    let mut body = html::notice(
        class,
        &format!(
            "Blocks {}–{} · {} of {examined} examined heights agree on block hash and state root.",
            range.from, range.through, range.matched
        ),
    );
    if examined < count || range.skipped > 0 {
        let pending = if range.skipped > 0 {
            format!(" and {} are still waiting to be re-verified", range.skipped)
        } else {
            String::new()
        };
        body.push_str(&html::notice(
            "warn",
            &format!(
                "The range spans {count} heights: {examined} were examined{pending}. A height \
                 that was not examined is not evidence of agreement."
            ),
        ));
    }
    if !range.rate_limited_nodes.is_empty() {
        body.push_str(&html::notice(
            "warn",
            &format!(
                "RPC rate limit reached on {}. Wait before retrying or select a shorter interval.",
                range.rate_limited_nodes.join(", ")
            ),
        ));
    }
    for (label, heights) in [
        ("Block hash mismatch", &range.block_mismatches),
        ("State root mismatch", &range.state_mismatches),
        ("Missing evidence", &range.incomplete),
    ] {
        if heights.is_empty() {
            continue;
        }
        let links = heights
            .iter()
            .map(|h| {
                format!(
                    r#"<a href="/compare?left={}&amp;right={}&amp;height={h}">{h}</a>"#,
                    html::urlencoding_lite(&left.id),
                    html::urlencoding_lite(&right.id)
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        body.push_str(&format!("<p><strong>{label}</strong> · {links}</p>"));
    }
    let complete = range
        .execution
        .as_ref()
        .is_none_or(|p| p.offset == 0 && p.next_offset.is_none());
    body.push_str(&result(
        &range.focus,
        left,
        right,
        range.verified() && complete,
    ));
    if let Some(page) = &range.execution {
        body.push_str(&execution_page(page, left, right));
    }
    if !range.witnesses.is_empty() {
        let rows = range
            .witnesses
            .iter()
            .map(|w| {
                html::row(&[
                    html::cell(&w.node_id),
                    html::cell(&format!("{} {}", w.client, w.version)),
                    html::cell(w.result.label()),
                    html::cell(
                        w.transaction_issue
                            .unwrap_or_else(|| w.transaction_result.map_or("—", |r| r.label())),
                    ),
                    html::cell(w.block_hash.as_deref().unwrap_or("—")),
                    html::cell(w.state_root.as_deref().unwrap_or("—")),
                ])
            })
            .collect::<Vec<_>>();
        body.push_str(&format!("<h3>Additional checks at block {}</h3><p>Replicas may share the same implementation. Agreement alone cannot identify which client is correct.</p>",range.focus.height));
        body.push_str(&html::table(
            &[
                "Node",
                "Client",
                "Block and state",
                "Transaction output",
                "Block hash",
                "State root",
            ],
            &rows,
        ));
    }
    body
}

fn result(
    report: &Comparison,
    left: &NodeConfig,
    right: &NodeConfig,
    allow_switch: bool,
) -> String {
    let (class, title) = match report.verdict {
        Verdict::Verified => ("ok", "Block and state agree"),
        Verdict::MissingStateRoot => ("warn", "State verification incomplete"),
        Verdict::DifferentGenesis => ("warn", "Genesis verification failed"),
        Verdict::DifferentBlock => ("danger", "Block hash mismatch"),
        Verdict::DifferentState => ("danger", "Execution state mismatch"),
    };
    let a = &report.left;
    let b = &report.right;
    let rows = [
        (
            "Client",
            format!("{} {}", a.client, a.version),
            format!("{} {}", b.client, b.version),
        ),
        ("Tip", a.tip.to_string(), b.tip.to_string()),
        ("Genesis", a.genesis.clone(), b.genesis.clone()),
        ("Block hash", a.block_hash.clone(), b.block_hash.clone()),
        (
            "State root",
            a.state_root.clone().unwrap_or_else(|| "Unavailable".into()),
            b.state_root.clone().unwrap_or_else(|| "Unavailable".into()),
        ),
    ]
    .map(|(label, x, y)| html::row(&[html::cell(label), html::cell(&x), html::cell(&y)]));
    let mut content = html::notice(
        class,
        &format!(
            "{title} at block {} on {} ({}). {}",
            report.height, report.network, report.network_id, report.next_step
        ),
    );
    content.push_str(&html::table(&["Evidence", &left.name, &right.name], &rows));
    if let Some(trace) = &report.divergence {
        content.push_str(&html::notice(
            "warn",
            &format!(
                "Earliest observed mismatch in this range at block {}. {}. Examined {} blocks.",
                trace.earliest_observed, trace.reason, trace.blocks_examined
            ),
        ));
        if let Some(execution) = &trace.execution {
            content.push_str(&execution_page(execution, left, right));
        }
    }
    if allow_switch && report.verified() && report.height == a.tip && b.tip >= a.tip && a.tip > 0 {
        let guarded = if a.tip == b.tip {
            r#"<button type="submit" class="btn primary" name="action" value="create_guarded">Create protected route with first node as witness</button>"#
        } else {
            "<p>Wait for the first node to catch up before using it as a witness.</p>"
        };
        content.push_str(&format!(r#"<h2>Switch read traffic</h2>
            <p>Point a named route at {}. Both nodes keep their databases and signing duties. Protected routes compare replies with the first node from the first request.</p>
            <form class="actions" method="post" action="/compare">
            <input type="hidden" name="left" value="{}"><input type="hidden" name="right" value="{}">
            <label class="field"><span>Read route</span><input required name="name" maxlength="48" pattern="[A-Za-z0-9_\-]+" placeholder="team-rpc"></label>
            {guarded}<button type="submit" class="btn" name="action" value="switch">Use second node for reads</button></form>"#,html::escape(&right.name),html::escape(&left.id),html::escape(&right.id)));
    }
    let earliest = report
        .divergence
        .as_ref()
        .map_or(report.height, |t| t.earliest_observed);
    if earliest > 0 {
        content.push_str(&format!(r#"<a class="btn" href="/compare?left={}&amp;right={}&amp;height={}">Compare previous block</a>"#,html::urlencoding_lite(&left.id),html::urlencoding_lite(&right.id),earliest-1));
    }
    content
}
