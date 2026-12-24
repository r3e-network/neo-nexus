//! What a node can be compared against.
//!
//! Pure, like the rest of the derivations, so the loop that judges the fleet and
//! the pages that render it resolve reference heads the same way rather than
//! each having an opinion.

use std::collections::BTreeMap;

use super::{
    derive::ReferenceHead,
    sample::{latest_identity, NodeSample, SampleClass},
};
use crate::{
    rpc_health::node_rpc_endpoint,
    types::{ChainFamily, NodeConfig},
};

/// Where each node's chain believes its head to be.
///
/// Grouped by the magic a node **actually joined**, read from its own
/// `getversion`, not by the `Network` it was configured with. A node set to a
/// private network that fell back to compiled-in MainNet defaults is on
/// MainNet, and comparing its height against the other private nodes' would
/// report a lag of several hundred million blocks instead of the configuration
/// error that caused it.
///
/// A node absent from the result has no reference and is not compared. That
/// covers a node whose magic has not been read yet and — deliberately — a node
/// alone on its chain: comparing a node against itself always puts it exactly
/// at the head, and "0 blocks behind" on a single-node private chain is a
/// number that means nothing while reading as reassurance.
///
/// A node whose newest sample is older than `max_age_seconds` is not grouped
/// at all. The guard chain already refuses to judge a node from a reading
/// that old, and a reading that cannot judge one node cannot be the yardstick
/// for the others: without this rule a node whose sampling stopped while it
/// was ahead stays the reference head for as long as its rows are retained,
/// and every healthy node on the chain is reported as behind a height nobody
/// is producing. The caller passes the same number the guard chain uses,
/// [`stale_sample_seconds`](super::stale_sample_seconds).
pub fn reference_heads(
    nodes: &[NodeConfig],
    histories: &BTreeMap<String, Vec<NodeSample>>,
    now_unix: u64,
    max_age_seconds: u64,
) -> BTreeMap<String, ReferenceHead> {
    let mut chains: BTreeMap<String, Vec<(&NodeConfig, u64)>> = BTreeMap::new();
    for node in nodes {
        let Some(history) = histories.get(&node.id) else {
            continue;
        };
        let Some(latest) = history.first() else {
            continue;
        };
        if !node.status.is_running()
            || node.rpc_port == 0
            || latest.node_id != node.id
            || latest.endpoint != node_rpc_endpoint(node)
        {
            continue;
        }
        // A sample this old is not evidence of where the chain is now. A
        // timestamp in the future is a clock problem and is refused for the
        // same reason.
        if now_unix
            .checked_sub(latest.sampled_at_unix)
            .is_none_or(|age| age > max_age_seconds)
        {
            continue;
        }
        let (Some((magic, observed_at)), Some(height)) = (
            latest_identity(history),
            latest.block_height.value().copied(),
        ) else {
            continue;
        };
        let family = node.node_type.family();
        let identity_age = SampleClass::Identity
            .default_period()
            .as_secs()
            .max(max_age_seconds);
        if now_unix
            .checked_sub(observed_at)
            .is_none_or(|age| age > identity_age)
            || height == 0
            || (family == ChainFamily::NeoN3
                && super::neo_n3::exact_index(node.node_type, Some(&height)).is_none())
        {
            continue;
        }
        chains
            .entry(format!("{family}:{magic}"))
            .or_default()
            .push((node, height));
    }

    let mut heads = BTreeMap::new();
    for members in chains.into_values() {
        if members.len() < 2 {
            continue;
        }
        let Some((holder, height)) = members.iter().max_by_key(|(_, height)| *height) else {
            continue;
        };
        for (node, _) in &members {
            heads.insert(
                node.id.clone(),
                ReferenceHead::Known {
                    height: *height,
                    source: holder.name.clone(),
                },
            );
        }
    }
    heads
}
