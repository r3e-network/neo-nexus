//! Operator-only preview built from the selected node and the existing observation.
//! No RPC request, agent dispatch, credentials or node identifiers in the plan.

use crate::{
    core::{
        node::NodeConfig,
        node_health::{duration_label, HealthState, NodeChainDetail},
    },
    web::{
        html,
        node_diagnosis::{count_notice, detail_reading, neo_n3, plan, Reading},
        time,
    },
};

fn evidence(
    node: &NodeConfig,
    chain: Option<&NodeChainDetail>,
    now: u64,
    last_process_change: Option<u64>,
) -> String {
    let row = match detail_reading(node, chain, now, last_process_change) {
        Ok(reading) => reading,
        Err(message) => return html::note(&message),
    };
    let Reading {
        sample,
        age,
        ttl,
        earlier_match_age,
    } = row;
    let identity = match (sample.observed_magic.value(), earlier_match_age) {
        (Some(_), _) => "Network matched in this sample.".to_owned(),
        (None, Some(elapsed)) => format!(
            "Last network match {} ago, in an earlier sample.",
            duration_label(elapsed)
        ),
        (None, None) => {
            "Network identity unverified. Treat these as local readings only.".to_owned()
        }
    };
    let blocks = neo_n3::exact_index(node.node_type, sample.block_height.value());
    let headers = neo_n3::exact_index(node.node_type, sample.header_height.value());
    let peers = sample.peers_connected.value().copied();
    let rollback = chain.and_then(|detail| {
        detail.view.derived.height_regressed?;
        let health = detail.view.health.as_ref();
        if health.is_some_and(|h| {
            matches!(
                h.state,
                HealthState::Unreachable | HealthState::Stalled | HealthState::Isolated
            ) && row.covers_verdict(node, h, now)
        }) {
            return None;
        }
        row.rollback_check(
            node,
            &detail.earlier,
            detail.monitor,
            health,
            last_process_change.max(detail.last_process_change),
            now,
        )
    });
    let check = match (blocks, headers, peers, rollback) {
        (None, ..) => "Check the RPC block count before comparing progress.".to_owned(),
        (_, _, Some(0), _) => "Check peer connectivity. This sample recorded no peers.".to_owned(),
        (_, _, _, Some((hint, expires))) => {
            format!(r#"<span data-sample-ttl="{expires}" data-earlier-reading>{hint}</span>"#)
        }
        (_, _, None, _) => "Peer count unavailable. Check the next sample.".to_owned(),
        (_, None, ..) => "Check the RPC header count before comparing progress.".to_owned(),
        (Some(b), Some(h), ..) if h > b => {
            format!(
                "Local header gap is {}. Check the next sample to see if the gap is closing.",
                h - b
            )
        }
        _ if sample.observed_magic.value().is_none() => {
            "Local indices agree. Confirm the network before comparing with other nodes.".to_owned()
        }
        _ => "Local indices agree. Compare with an independent tip on the same network.".to_owned(),
    };
    let check = count_notice(node, sample).unwrap_or(&check);
    let number = |v: Option<u32>| v.map_or_else(|| "unknown".into(), |n| n.to_string());
    let stamp = time::iso8601(sample.sampled_at_unix);
    format!(
        r#"<div data-sample-ttl="{ttl}" role="status">
<p class="muted">Recorded {age}s before page load <time datetime="{stamp}">{when}</time></p>
<p>{identity}</p>
<dl>
<div><dt>Block index</dt><dd>{blocks}</dd></div>
<div><dt>Header index</dt><dd>{headers}</dd></div>
<div><dt>Peers</dt><dd>{peers}</dd></div>
</dl>
<p><strong>Next check</strong> {check}</p>
</div>"#,
        when = stamp.replace('T', " "),
        blocks = number(blocks),
        headers = number(headers),
        peers = number(peers)
    )
}

pub(super) fn render(
    node: &NodeConfig,
    chain: Option<&NodeChainDetail>,
    now: u64,
    last_process_change: Option<u64>,
) -> String {
    let Some(plan) = plan(node) else {
        return String::new();
    };
    format!(
        r#"<section class="surface node-diagnosis" aria-labelledby="sync-review-heading">
<div class="section-head"><h2 id="sync-review-heading">Neo-rs sync review</h2><span class="badge">N3 · {network} · Read only</span></div>
{evidence}
<details><summary>Report fields and read-only plan</summary>
<ol>
<li>Check the selected node and network in the operator console that produced the report. Matching time and height cannot identify a node. <code>observation.observed_at_unix_ms</code> is in milliseconds. If you see <code>clock_regression</code>, check the clocks first.</li>
<li>Compare the zero-based block index with <code>observation.local_height</code>.</li>
<li>Read <code>sync.reason</code> and <code>sync.next_check</code> together. Only the report can supply <code>sync.peer_gap_blocks</code>. A local header gap cannot establish peer lag.</li>
<li>A null peer gap or <code>sync.no_progress_ms</code> means unknown. Even with zero peers, check the reason. <code>peer_sample_unavailable</code> means no usable reading. <code>no_connected_peers</code> confirms none were connected.</li>
</ol>
<p class="muted">This preview makes no requests and runs no commands.</p>
<pre>{plan}</pre></details>
</section>"#,
        network = node.network,
        evidence = evidence(node, chain, now, last_process_change),
        plan = html::escape(&format!("{plan:#}")),
    )
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/web/pages/nodes/diagnosis.rs"]
mod tests;
