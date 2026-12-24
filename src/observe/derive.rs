//! The formulas, kept pure.
//!
//! No I/O, no clock, no database — `now_unix` is an argument. That is what
//! lets the state machine above be tested with state vectors rather than with
//! log lines copied out of the parser they are meant to check.
//!
//! Every function returns `Option`, and a `None` propagates rather than
//! becoming a zero. The distinction is not pedantic: a head lag of `None`
//! means "there is nothing to compare against", and a head lag of `0` means
//! "this node is exactly at the chain head". Rendering the first as the second
//! tells an operator their single-node private chain is perfectly in sync with
//! a network that does not exist.

use super::{
    evidence::{NotSampled, Observation},
    sample::{carry_forward, NodeSample},
};

/// Where the chain's head is believed to be, and how confident that belief is.
///
/// Resolving this properly needs the fleet grouped by the chain each node
/// actually joined; until that lands, a workspace reports [`Self::SelfOnly`]
/// and lag is simply not computed. That is deliberately usable: a stall is
/// still detected, because the newest block's own timestamp ages whether or
/// not there is anything to compare heights against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReferenceHead {
    Known { height: u64, source: String },
    SelfOnly,
}

/// What the samples add up to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Derived {
    /// Seconds since this node's height last increased. The witness that needs
    /// no reference and no trust in the local clock.
    pub height_unchanged_seconds: Option<u64>,
    /// Seconds between now and the newest block's own timestamp. The witness
    /// that is immediate — a node that starts and syncs to a three-day-old head
    /// is stale on its very first sample — but that depends on the local clock.
    pub chain_lag_seconds: Option<i64>,
    /// Blocks behind the reference head.
    pub head_lag: Option<u64>,
    /// Blocks this node is behind its own header chain. On Neo N3 headers run
    /// ahead of blocks while syncing, so this is a sync signal available with
    /// nothing else to compare against.
    pub header_gap: Option<u64>,
    pub blocks_per_minute: Option<f64>,
    /// The node's own reported block interval, in seconds, which every
    /// threshold derives from instead of a compile-time constant.
    pub block_interval_seconds: Option<u64>,
    pub mempool_utilisation: Option<f64>,
    /// The newest block is dated in the future, so a clock somewhere is wrong
    /// and `chain_lag_seconds` must not be trusted.
    pub clock_suspect: bool,
    /// The height went backwards. A deep reorg, a restored archive or a
    /// swapped data directory — a real incident, and never a negative rate.
    pub height_regressed: Option<(u64, u64)>,
    /// Whether the height increased at any point across the samples in hand.
    ///
    /// The gate on the chain-lag witness. A node doing its initial sync is
    /// hours or days behind the chain's head while climbing steadily every
    /// round, so chain lag alone would call it stalled — and `Stalled` outranks
    /// `Syncing`, which would make the most common state a new node passes
    /// through page an operator. A node producing blocks is not stalled,
    /// whatever its distance from the head.
    pub height_advanced_in_window: bool,
    /// Carried-forward network magic / chain id across sparse `Identity` rounds.
    pub observed_magic: Option<u64>,
    /// Carried-forward peer count across sparse rounds.
    pub peers_connected: Option<u32>,
}

/// How far into the future a block may be dated before the clock is suspect.
///
/// Block timestamps are set by the producing node, so a little skew across a
/// network is normal and not worth flagging.
const CLOCK_SKEW_TOLERANCE_SECONDS: i64 = 30;

/// Compute everything derivable from a node's samples.
///
/// `history` is newest-first and includes `latest` at index 0. Without a
/// monitor policy only a drop between adjacent counts is reported.
pub fn derive(history: &[NodeSample], reference: &ReferenceHead, now_unix: u64) -> Derived {
    derive_with_rollback_window(history, reference, now_unix, None)
}

pub(crate) fn derive_with_rollback_window(
    history: &[NodeSample],
    reference: &ReferenceHead,
    now_unix: u64,
    lifetime: Option<u64>,
) -> Derived {
    let Some(latest) = history.first() else {
        return Derived::default();
    };
    if latest.sampled_at_unix > now_unix {
        return Derived::default();
    }
    let history = current_source(history);
    let mut derived = Derived {
        block_interval_seconds: carry_forward(history, |sample| &sample.ms_per_block)
            .map(|ms| (ms / 1000).max(1)),
        observed_magic: carry_forward(history, |sample| &sample.observed_magic).copied(),
        peers_connected: carry_forward(history, |sample| &sample.peers_connected).copied(),
        ..Derived::default()
    };

    let height = history
        .first()
        .and_then(|sample| sample.block_height.value())
        .copied();

    // Headers ahead of blocks means the node knows about work it has not done.
    if let (Some(headers), Some(blocks)) = (latest.header_height.value(), height.as_ref()) {
        derived.header_gap =
            (!latest.headers_trail_blocks()).then(|| headers.saturating_sub(*blocks));
    }

    if let (Some(height), ReferenceHead::Known { height: head, .. }) = (height, reference) {
        // Within a block or two of the reference is propagation jitter, not lag.
        derived.head_lag = Some(head.saturating_sub(height));
    }

    // Only the uninterrupted count history can supply an earlier head's
    // timestamp. A direct measurement (e.g. Neo X latest) stands on its own.
    let span = match height {
        Some(height) => measure_progress(&mut derived, history, height, now_unix, lifetime),
        None => history.len().min(1),
    };
    if let Some(block_time) =
        carry_forward(&history[..span], |sample| &sample.head_block_time_unix).copied()
    {
        let lag = i128::from(now_unix) - i128::from(block_time);
        if lag < -i128::from(CLOCK_SKEW_TOLERANCE_SECONDS) {
            // A block from the future. Whatever is wrong, chain lag computed
            // from it would be a negative number presented as freshness.
            derived.clock_suspect = true;
        } else {
            derived.chain_lag_seconds = i64::try_from(lag.max(0)).ok();
        }
    }

    derived.mempool_utilisation = mempool_utilisation(history);
    derived
}

/// Sparse classes can span many successful head rounds. Never carry prior
/// identity, peer or timing data through a source change or a failed round.
fn current_source(history: &[NodeSample]) -> &[NodeSample] {
    let Some(head) = history.first() else {
        return history;
    };
    let mut newest = head.sampled_at_unix;
    let mut magic = None;
    for (i, sample) in history.iter().enumerate() {
        if !sample.head_ok
            || sample.node_id != head.node_id
            || sample.endpoint != head.endpoint
            || sample.sampled_at_unix > newest
        {
            return &history[..i];
        }
        if let Some(&observed) = sample.observed_magic.value() {
            if magic.is_some_and(|known| known != observed) {
                return &history[..i];
            }
            magic = Some(observed);
        }
        newest = sample.sampled_at_unix;
    }
    history
}

/// Measure from the first observation of the current count. The last lower
/// reading may have been minutes earlier and says nothing about how long the
/// new count has persisted. A missing reading or rollback ends the trend.
/// Return the number of consecutive samples used for the calculation.
fn measure_progress(
    derived: &mut Derived,
    history: &[NodeSample],
    height: u64,
    now_unix: u64,
    lifetime: Option<u64>,
) -> usize {
    let at = history[0].sampled_at_unix;
    let mut unchanged_since = at;
    let mut samples = 1;
    let (mut oldest, mut oldest_at) = (height, at);
    for (i, sample) in history.iter().enumerate().skip(1) {
        let Some(&previous) = sample.block_height.value() else {
            break;
        };
        if previous > oldest {
            // The trend restarts here. A monitored drop still needs a
            // second evaluation, even if the new count has already risen.
            derived.height_regressed = match lifetime {
                Some(seconds) => rollback_peak(history, now_unix.saturating_sub(seconds))
                    .filter(|&peak| peak > height)
                    .map(|peak| (peak, height)),
                None => (i == 1).then_some((previous, height)),
            };
            break;
        }
        samples = i + 1;
        oldest = previous;
        oldest_at = sample.sampled_at_unix;
        if previous == height {
            unchanged_since = oldest_at;
        }
    }
    derived.height_unchanged_seconds = now_unix.checked_sub(unchanged_since);
    derived.height_advanced_in_window = height > oldest;
    let span = at - oldest_at;
    if span >= 30 {
        derived.blocks_per_minute = Some((height - oldest) as f64 * 60.0 / span as f64);
    }
    samples
}

/// Only reached after finding a drop in the current source. A partial
/// recovery can clear a smaller drop while an earlier, larger one remains.
fn rollback_peak(history: &[NodeSample], oldest: u64) -> Option<u64> {
    history
        .iter()
        .take_while(|sample| {
            sample.sampled_at_unix >= oldest
                && matches!(
                    sample.observed_magic,
                    Observation::Known(_, _)
                        | Observation::Unknown(NotSampled::NeverSampled | NotSampled::NotRecorded)
                )
        })
        .map_while(|sample| sample.block_height.value().copied())
        .max()
}

/// How full the transaction pool is, against the capacity the node reported.
///
/// `None` when the capacity is unknown, which replaces the compile-time 500 and
/// 2000 thresholds that read "Elevated" on a chain configured for 5,000-tx
/// blocks. Uses carry-forward across sparse `Identity` and `Pool` cadences so
/// capacity (900s) and pool depth (120s) combine reliably across rounds.
fn mempool_utilisation(history: &[NodeSample]) -> Option<f64> {
    let capacity = carry_forward(history, |sample| &sample.mempool_capacity).copied()?;
    if capacity == 0 {
        return None;
    }
    let verified = carry_forward(history, |sample| &sample.mempool_verified).copied()?;
    // Running out of unverified count means the pool depth is unknown: a
    // ratio built from verified alone reports an unread pool as emptier than
    // it is.
    let unverified = carry_forward(history, |sample| &sample.mempool_unverified).copied()?;
    Some((verified as f64 + unverified as f64) / capacity as f64)
}

#[cfg(test)]
#[path = "../../tests/unit/observe/derive_tests.rs"]
mod tests;
