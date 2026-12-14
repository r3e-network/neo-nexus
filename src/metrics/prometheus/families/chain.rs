//! What each node says about its chain, for whatever is scraping.
//!
//! `docs/AGENT_API.md` has documented `neonexus_node_running`,
//! `neonexus_node_block_height` and `neonexus_node_rpc_latency_seconds` for as
//! long as the file has existed. None of the three appeared anywhere in `src/`:
//! the exposition carried four workspace counters, six host gauges and four
//! per-process gauges, and its labels were node/pid/status only — nothing about
//! the chain at all. So an operator who wired an alert to the documented names
//! got a rule that never fired, which is worse than one that does not exist.
//!
//! **A value that was read is emitted.** The converse matters just as much,
//! and was broken silently for two fields: the age of a node's own head block
//! and the moment its newest sample was taken were both computed by the
//! caller, carried across this struct, and then dropped here — so a scraper
//! could not tell a node whose head block is three days old from one that is
//! current, nor a fresh sample from a stale one. A field on this struct that
//! no family publishes is a claim about what is being measured that nothing
//! backs, so every field is accounted for by the tests below.
//!
//! **A value that was not read is not emitted.** Prometheus has no null, and a
//! missing series is how it says "no data" — so an unread peer count produces
//! no sample rather than a zero. Emitting zero would put a node whose client
//! does not implement `getconnectioncount` permanently into whatever alert
//! watches for isolation, which is the same fabrication this workspace spent
//! Theme 1 removing, one layer further out.

use super::super::text::{push_header, push_sample};

/// One node's chain state, flattened for exposition.
///
/// Plain data, and deliberately not built here: `metrics` must not depend on
/// the observation layer, because `core` already depends on `metrics`. The
/// caller maps its `NodeChainView` into this.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChainMetricRow {
    pub node_id: String,
    pub node_name: String,
    pub client: String,
    pub network: String,
    /// The health state's stable key, for a `state`-labelled info gauge.
    /// `None` before a node has ever been judged — which is not `unknown`, and
    /// not anything else either.
    pub health_state: Option<String>,
    /// When that judgement was last confirmed, as an absolute timestamp.
    ///
    /// The `state` label says *what* the workspace concluded, and until now
    /// nothing in the exposition said *when*. A supervision loop that has
    /// stopped leaves `neonexus_node_health{state="healthy"}` published for
    /// as long as the database keeps it, and a scraper reading that series
    /// sees a healthy node. Absent for a node never judged, exactly like
    /// `health_state` — a timestamp for a verdict that does not exist would
    /// be a second fabrication on top of the first.
    pub health_judged_at_unix: Option<u64>,
    /// Whether the supervisor believes a process is running. Always known, so
    /// always emitted.
    pub process_running: bool,
    pub block_height: Option<u64>,
    pub header_height: Option<u64>,
    pub peers_connected: Option<u32>,
    pub rpc_latency_ms: Option<u32>,
    pub head_lag_blocks: Option<u64>,
    pub seconds_since_height_changed: Option<u64>,
    /// Wall clock minus the timestamp of the node's own head block: the second
    /// staleness witness, and the one that fires on a node's very first sample.
    /// Absent rather than zero when the clock looks wrong, because a fabricated
    /// freshness is worse than none.
    pub seconds_since_head_block: Option<i64>,
    /// The network magic the node actually joined, as a label rather than a
    /// value: it identifies a series, it is not a quantity to graph.
    pub observed_magic: Option<u64>,
    /// When this node's newest sample was taken. An absolute timestamp rather
    /// than an age, because the exposition has no clock of its own and a
    /// scraper is better placed to subtract.
    pub sampled_at_unix: Option<u64>,
}

pub(in crate::metrics::prometheus) fn push_chain_metrics(
    output: &mut String,
    rows: &[ChainMetricRow],
) {
    if rows.is_empty() {
        return;
    }

    let labeled: Vec<_> = rows.iter().map(|row| (labels_for(row), row)).collect();

    push_header(
        output,
        "neonexus_node_running",
        "1 when NeoNexus believes a process is running for this node, 0 otherwise.",
    );
    for (labels, row) in &labeled {
        push_sample(
            output,
            "neonexus_node_running",
            labels,
            u8::from(row.process_running),
        );
    }

    push_header(
        output,
        "neonexus_node_health",
        "1 for the node's current chain health state, carried in the state label.",
    );
    for (labels, row) in &labeled {
        if let Some(state) = &row.health_state {
            let mut with_state = labels.clone();
            with_state.push(("state", state.clone()));
            push_sample(output, "neonexus_node_health", &with_state, 1);
        }
    }

    push_header(
        output,
        "neonexus_node_health_judged_at_unix",
        "Unix timestamp of the evaluation behind neonexus_node_health. Absent for a node never judged.",
    );
    for (labels, row) in &labeled {
        push_optional(
            output,
            "neonexus_node_health_judged_at_unix",
            labels,
            row.health_judged_at_unix,
        );
    }

    push_header(
        output,
        "neonexus_node_block_height",
        "Blocks the node reported holding. Absent when the height was not read.",
    );
    for (labels, row) in &labeled {
        push_optional(
            output,
            "neonexus_node_block_height",
            labels,
            row.block_height,
        );
    }

    push_header(
        output,
        "neonexus_node_header_height",
        "Headers the node reported holding. Absent when not read.",
    );
    for (labels, row) in &labeled {
        push_optional(
            output,
            "neonexus_node_header_height",
            labels,
            row.header_height,
        );
    }

    push_header(
        output,
        "neonexus_node_peers_connected",
        "Peers the node reported. Absent when the client was not asked or does not answer.",
    );
    for (labels, row) in &labeled {
        push_optional(
            output,
            "neonexus_node_peers_connected",
            labels,
            row.peers_connected,
        );
    }

    push_header(
        output,
        "neonexus_node_rpc_latency_seconds",
        "Round trip of the node's head call, in seconds. Absent when not measured.",
    );
    for (labels, row) in &labeled {
        if let Some(latency_ms) = row.rpc_latency_ms {
            // Seconds, because that is the unit Prometheus expects and the
            // documented name promises. A `_seconds` metric carrying
            // milliseconds is a trap for whoever writes the first alert.
            push_sample(
                output,
                "neonexus_node_rpc_latency_seconds",
                labels,
                f64::from(latency_ms) / 1_000.0,
            );
        }
    }

    push_header(
        output,
        "neonexus_node_head_lag_blocks",
        "Blocks behind the highest node on the same chain. Absent with nothing to compare against.",
    );
    for (labels, row) in &labeled {
        push_optional(
            output,
            "neonexus_node_head_lag_blocks",
            labels,
            row.head_lag_blocks,
        );
    }

    push_header(
        output,
        "neonexus_node_seconds_since_height_changed",
        "Seconds since the node's height last increased. Absent without enough history.",
    );
    for (labels, row) in &labeled {
        push_optional(
            output,
            "neonexus_node_seconds_since_height_changed",
            labels,
            row.seconds_since_height_changed,
        );
    }

    push_header(
        output,
        "neonexus_node_seconds_since_head_block",
        "Age of the node's own head block, in seconds. Absent when the block time was not read, or when the clock looks wrong.",
    );
    for (labels, row) in &labeled {
        push_optional(
            output,
            "neonexus_node_seconds_since_head_block",
            labels,
            row.seconds_since_head_block,
        );
    }

    push_header(
        output,
        "neonexus_node_sampled_at_unix",
        "Unix timestamp of this node's newest chain sample. Absent when the node has never been sampled.",
    );
    for (labels, row) in &labeled {
        push_optional(
            output,
            "neonexus_node_sampled_at_unix",
            labels,
            row.sampled_at_unix,
        );
    }
}

/// Emit only what was read.
fn push_optional<T: std::fmt::Display>(
    output: &mut String,
    name: &'static str,
    labels: &[(&'static str, String)],
    value: Option<T>,
) {
    if let Some(value) = value {
        push_sample(output, name, labels, value);
    }
}

/// The labels every chain series carries.
///
/// `chain` is the magic the node **joined**, not the network it was configured
/// with. Two nodes labelled `network="private"` can be on different chains —
/// one of them having fallen back to compiled-in MainNet defaults — and
/// summing their heights would be meaningless.
fn labels_for(row: &ChainMetricRow) -> Vec<(&'static str, String)> {
    let mut labels = vec![
        ("node_id", row.node_id.clone()),
        ("node_name", row.node_name.clone()),
        ("client", row.client.clone()),
        ("network", row.network.clone()),
    ];
    if let Some(magic) = row.observed_magic {
        labels.push(("chain", magic.to_string()));
    }
    labels
}

#[cfg(test)]
#[path = "../../../../tests/unit/metrics/prometheus/chain/tests.rs"]
mod tests;
