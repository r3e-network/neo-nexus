//! Reading a Neo N3 node.

use serde_json::Value;

use crate::{
    observe::evidence::{NotSampled, Observation},
    types::{Network, NodeType},
};

/// N3 counts include genesis. Its index and every later index are u32.
pub(crate) fn n3_index(count: Option<&u64>) -> Option<u32> {
    u32::try_from(count?.checked_sub(1)?).ok()
}

/// neo-rs saturates tip + 1 at u32::MAX. A raw count of MAX therefore
/// describes either of the last two indices. The N3 count domain itself
/// still includes MAX + 1, and other clients retain their normal semantics.
pub(crate) fn saturated_count(client: NodeType, count: Option<&u64>) -> bool {
    client == NodeType::NeoRs && count == Some(&u64::from(u32::MAX))
}

pub(crate) fn exact_index(client: NodeType, count: Option<&u64>) -> Option<u32> {
    if saturated_count(client, count) {
        return None;
    }
    n3_index(count)
}

pub(crate) const SATURATED_BLOCK: &str =
    "The neo-rs block count is saturated. Check the tip by hash before comparing heights.";
pub(crate) const SATURATED_HEADER: &str =
    "The neo-rs header count is saturated. The header index and local gap are unknown.";
pub(crate) const INVERTED_HEADERS: &str =
    "Headers trail blocks. Repeat both readings before drawing conclusions.";

fn decimal(value: &Value) -> Option<u64> {
    if let Some(text) = value.as_str() {
        if !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    } else {
        value.as_u64()
    }
}

/// The methods, named once.
///
/// `methods` below and the collector both read these, so the table a test
/// asserts against and the calls actually issued cannot drift apart — which is
/// the failure mode this whole module exists to correct, applied to itself.
pub(super) const BLOCK_COUNT: &str = "getblockcount";
pub(super) const HEADER_COUNT: &str = "getblockheadercount";
pub(super) const BLOCK_HEADER: &str = "getblockheader";
pub(super) const CONNECTION_COUNT: &str = "getconnectioncount";
pub(super) const VERSION: &str = "getversion";
pub(super) const RAW_MEMPOOL: &str = "getrawmempool";

/// Blocks the node holds.
///
/// `getblockcount` is a **count**, so the newest block's height is one less.
/// Neo X's `eth_blockNumber` is already a height. Both are normalised to a
/// count here so that one operator-facing number means the same thing on both
/// chains, and the comment exists because getting this backwards produces an
/// off-by-one that looks exactly like propagation jitter.
pub(crate) fn block_count(value: &Value) -> Option<u64> {
    let count = decimal(value)?;
    n3_index(Some(&count))?;
    Some(count)
}

/// When the newest block was produced.
///
/// **Neo N3 reports block times in milliseconds.** Neo X reports seconds. A
/// missed division here does not produce a slightly wrong figure — it makes
/// every Neo N3 node read as about fifty-four thousand years behind the chain,
/// and every one of them `Stalled`. This is the single most consequential unit
/// conversion in the layer and it has its own test.
pub(super) fn block_time_unix(
    header: &Value,
    index: u32,
    now: u64,
    network: Network,
) -> Option<u64> {
    if decimal(header.get("index")?)? != u64::from(index) {
        return None;
    }
    // A rollback can leave a row at the requested index with zero
    // confirmations. Conversely, more blocks may arrive between the two
    // reads. When reported, the implied tip must still fit an N3 index.
    if let Some(confirmations) = header.get("confirmations") {
        let count = decimal(confirmations)?;
        index.checked_add(n3_index(Some(&count))?)?;
    }
    let seconds = header.get("time")?.as_u64()? / 1000;
    // A public header cannot predate N3 genesis. This also rejects a
    // seconds-as-milliseconds reply without guessing a different unit.
    const PUBLIC_GENESIS_UNIX: u64 = 1_468_595_301;
    let earliest = if network == Network::Private {
        1
    } else {
        PUBLIC_GENESIS_UNIX
    };
    (earliest..=now).contains(&seconds).then_some(seconds)
}

/// Protocol constants, from the call whose answer used to be discarded.
pub(super) struct Protocol {
    pub(super) magic: Option<u64>,
    pub(super) ms_per_block: Option<u64>,
    pub(super) mempool_capacity: Option<u64>,
    pub(super) validators_count: Option<u32>,
    pub(super) user_agent: Option<String>,
}

/// Read `getversion`.
///
/// The `protocol` block is the point of the call. Previously only `useragent`
/// was kept, which is why every threshold in the product had to be a
/// compile-time constant: the node was being told what its block interval was
/// instead of being asked.
pub(super) fn protocol(client: NodeType, value: &Value) -> Protocol {
    let protocol = value.get("protocol");
    // neo-rs exposes a u32 interval and an i32 capacity. Other clients can
    // use wider settings, but no one field should overflow a SQLite INTEGER
    // and prevent the rest of the observation from being saved.
    let (max_interval, max_capacity) = match client {
        NodeType::NeoRs => (u64::from(u32::MAX), i32::MAX as u64),
        _ => (i64::MAX as u64, i64::MAX as u64),
    };
    Protocol {
        magic: protocol
            .and_then(|p| p.get("network"))
            .and_then(Value::as_u64)
            .filter(|magic| u32::try_from(*magic).is_ok()),
        ms_per_block: protocol
            .and_then(|p| p.get("msperblock"))
            .and_then(Value::as_u64)
            .filter(|ms| (1..=max_interval).contains(ms)),
        mempool_capacity: protocol
            .and_then(|p| p.get("memorypoolmaxtransactions"))
            .and_then(Value::as_u64)
            .filter(|capacity| *capacity <= max_capacity),
        validators_count: protocol
            .and_then(|p| p.get("validatorscount"))
            .and_then(Value::as_u64)
            .and_then(|count| u32::try_from(count).ok()),
        user_agent: value
            .get("useragent")
            .and_then(Value::as_str)
            .filter(|text| crate::observe::valid_client_version(text))
            .map(str::to_string),
    }
}

/// Mempool depth, verified and unverified.
///
/// `getrawmempool(true)` answers with both lists. The counts are what matter;
/// the transaction hashes are discarded rather than stored, because a node
/// manager has no use for them and they are unbounded.
pub(super) fn mempool_counts_with_context(
    value: &Value,
    endpoint: &str,
    sampled_at_unix: u64,
) -> (Observation<u64>, Observation<u64>) {
    let len = |field| value.get(field).and_then(Value::as_array).map(Vec::len);
    pool_observations(
        len("verified"),
        len("unverified"),
        endpoint,
        sampled_at_unix,
    )
}

pub(super) fn pool_observations(
    verified: Option<usize>,
    unverified: Option<usize>,
    endpoint: &str,
    sampled_at_unix: u64,
) -> (Observation<u64>, Observation<u64>) {
    let read = |field: &'static str, count: Option<usize>| -> Observation<u64> {
        match count {
            Some(count) => Observation::Known(
                count as u64,
                crate::observe::evidence::Evidence::recorded(
                    RAW_MEMPOOL,
                    field,
                    count.to_string(),
                    endpoint,
                    sampled_at_unix,
                ),
            ),
            None => Observation::Unknown(NotSampled::CallFailed {
                method: RAW_MEMPOOL,
                detail: format!("reply carried no {field} array"),
            }),
        }
    };
    (read("verified", verified), read("unverified", unverified))
}

#[cfg(test)]
pub(super) fn mempool_counts(value: &Value) -> (Observation<u64>, Observation<u64>) {
    mempool_counts_with_context(value, "", 0)
}

#[cfg(test)]
#[path = "../../../tests/unit/observe/neo_n3_tests.rs"]
mod tests;
