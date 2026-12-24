use super::*;

use crate::observe::evidence::{Evidence, Observation};

/// A sample at `at` with `height`, as the sampler would have produced it.
fn at(height: u64, at: u64) -> NodeSample {
    let mut sample = NodeSample::not_observable("node-1", at);
    sample.head_ok = true;
    sample.block_height = Observation::Known(
        height,
        Evidence::recorded("getblockcount", "result", height.to_string(), "", at),
    );
    sample
}

fn with_block_time(mut sample: NodeSample, block_time: u64) -> NodeSample {
    sample.head_block_time_unix = Observation::Known(
        block_time,
        Evidence::recorded("getblockheader", "time", block_time.to_string(), "", 0),
    );
    sample
}

const NOW: u64 = 1_770_000_000;

/// The stall witness that needs no reference node and no trust in the clock.
#[test]
fn time_since_the_height_last_moved_is_measured_from_the_change() {
    // Newest first. The height moved to 100 at T-120 and has not moved since.
    let history = [
        at(100, NOW - 15),
        at(100, NOW - 60),
        at(100, NOW - 120),
        at(99, NOW - 180),
    ];
    let derived = derive(&history, &ReferenceHead::SelfOnly, NOW);
    assert_eq!(
        derived.height_unchanged_seconds,
        Some(120),
        "the current count was first observed at T-120"
    );
}

/// A node stalled since before the workspace started still accumulates a
/// duration — otherwise the one case the layer exists for reports nothing.
#[test]
fn a_node_stalled_for_longer_than_the_window_still_reports_a_duration() {
    let history = [at(100, NOW - 15), at(100, NOW - 300), at(100, NOW - 600)];
    let derived = derive(&history, &ReferenceHead::SelfOnly, NOW);
    assert_eq!(derived.height_unchanged_seconds, Some(600));
}

/// With one sample there is nothing to compare, and the answer is the span so
/// far rather than zero — zero would read as "it just moved".
#[test]
fn a_single_sample_does_not_claim_the_height_just_changed() {
    let derived = derive(&[at(100, NOW - 42)], &ReferenceHead::SelfOnly, NOW);
    assert_eq!(derived.height_unchanged_seconds, Some(42));
}

/// A head with no reference is `None`, never `0`. Rendering the first as the
/// second tells an operator their single-node private chain is perfectly in
/// sync with a network that does not exist.
#[test]
fn head_lag_with_nothing_to_compare_against_is_unknown_not_zero() {
    let derived = derive(&[at(100, NOW)], &ReferenceHead::SelfOnly, NOW);
    assert_eq!(derived.head_lag, None);

    let derived = derive(
        &[at(100, NOW)],
        &ReferenceHead::Known {
            height: 112,
            source: "fleet median".to_string(),
        },
        NOW,
    );
    assert_eq!(derived.head_lag, Some(12));
}

/// Chain lag comes from the newest block's own timestamp, which the Neo N3
/// parser has already converted from milliseconds.
#[test]
fn chain_lag_is_the_age_of_the_newest_block() {
    let history = [with_block_time(at(100, NOW), NOW - 480)];
    let derived = derive(&history, &ReferenceHead::SelfOnly, NOW);
    assert_eq!(derived.chain_lag_seconds, Some(480));
}

/// A block dated in the future means a clock is wrong somewhere. Chain lag is
/// then dropped rather than reported as a negative number presented as
/// freshness.
#[test]
fn a_block_from_the_future_suspends_chain_lag_rather_than_going_negative() {
    let history = [with_block_time(at(100, NOW), NOW + 600)];
    let derived = derive(&history, &ReferenceHead::SelfOnly, NOW);
    assert!(derived.clock_suspect);
    assert_eq!(derived.chain_lag_seconds, None);

    // A few seconds of skew across a network is normal and not worth flagging.
    let history = [with_block_time(at(100, NOW), NOW + 5)];
    let derived = derive(&history, &ReferenceHead::SelfOnly, NOW);
    assert!(!derived.clock_suspect);
    assert_eq!(derived.chain_lag_seconds, Some(0));
}

/// A height going backwards is a real incident — a deep reorg, a restored
/// archive, a swapped data directory — and must never produce a negative rate.
#[test]
fn a_height_that_went_backwards_is_reported_and_suppresses_the_rate() {
    let history = [at(90, NOW), at(100, NOW - 60), at(99, NOW - 120)];
    let derived = derive(&history, &ReferenceHead::SelfOnly, NOW);
    assert_eq!(derived.height_regressed, Some((100, 90)));
    assert_eq!(
        derived.blocks_per_minute, None,
        "a regression must not be reported as a negative block rate"
    );
}

fn monitored(count: u64, age: u64) -> NodeSample {
    let mut sample = at(count, NOW - age);
    sample.observed_magic = Observation::Unknown(NotSampled::NotRecorded);
    sample
}

#[test]
fn overlapping_drops_use_the_unrecovered_peak_but_rate_uses_only_the_latest_climb() {
    // In time order: 9 → 3 → 7 → 4 → 5 → 6. The measured trend starts at 4.
    let mut history = [
        monitored(6, 0),
        monitored(5, 15),
        monitored(4, 30),
        monitored(7, 45),
        monitored(3, 60),
        monitored(9, 75),
    ];
    let read = |s: &[NodeSample], seconds| {
        derive_with_rollback_window(s, &ReferenceHead::SelfOnly, NOW, Some(seconds))
    };
    let latest = read(&history, 75);
    assert_eq!(latest.height_regressed, Some((9, 6)));
    assert_eq!(latest.blocks_per_minute, Some(4.0));
    assert!(latest.height_advanced_in_window);
    assert_eq!(latest.height_unchanged_seconds, Some(0));
    assert_eq!(read(&history, 74).height_regressed, Some((7, 6)));
    assert_eq!(read(&history, 44).height_regressed, None);
    for count in [7, 8, 9, 10] {
        history[0] = monitored(count, 0);
        assert_eq!(
            read(&history, 75).height_regressed,
            (count < 9).then_some((9, count))
        );
    }
    // Direct readers without a configured lifetime keep their adjacent-count contract.
    assert_eq!(
        derive(&history[1..], &ReferenceHead::SelfOnly, NOW).height_regressed,
        None
    );
}

#[test]
fn a_monitored_drop_never_bridges_invalid_or_unrelated_evidence() {
    let read = |s: &[NodeSample]| {
        derive_with_rollback_window(s, &ReferenceHead::SelfOnly, NOW, Some(90)).height_regressed
    };
    let known = |magic: u64| {
        Observation::Known(
            magic,
            Evidence::recorded("getversion", "network", magic.to_string(), "", NOW),
        )
    };
    let mut history = [monitored(2, 0), monitored(1, 30), monitored(3, 90)];
    history[0].observed_magic = known(10);
    history[2].observed_magic = known(10);
    assert_eq!(read(&history), Some((3, 2)));
    for case in 0..9 {
        let mut broken = history.clone();
        match case {
            0 => broken[1].block_height = Observation::Unknown(NotSampled::NotRecorded),
            1 => broken[1].head_ok = false,
            2 => broken[1].node_id = "other".into(),
            3 => broken[1].endpoint = "other".into(),
            4 => broken[1].observed_magic = known(11),
            5 => broken[1].observed_magic = Observation::Unanswerable("identity unavailable"),
            6 => broken[1].sampled_at_unix = NOW - 95,
            7 => broken[0].sampled_at_unix = NOW + 1,
            _ => broken[2].sampled_at_unix -= 1,
        }
        assert_eq!(read(&broken), None, "case {case}");
    }
    assert_eq!(read(&[monitored(1, 0), monitored(3, 91)]), None);
}

#[test]
fn block_rate_needs_a_real_window() {
    // Four blocks over two minutes is two per minute.
    let history = [at(104, NOW), at(102, NOW - 60), at(100, NOW - 120)];
    let derived = derive(&history, &ReferenceHead::SelfOnly, NOW);
    assert_eq!(derived.blocks_per_minute, Some(2.0));

    // Too short a window amplifies one late block into an alarming rate.
    let history = [at(104, NOW), at(100, NOW - 10)];
    assert_eq!(
        derive(&history, &ReferenceHead::SelfOnly, NOW).blocks_per_minute,
        None
    );
}

/// Headers ahead of blocks is a sync signal that needs nothing to compare
/// against — the node already knows about work it has not done.
#[test]
fn the_gap_between_headers_and_blocks_is_a_local_sync_signal() {
    let mut sample = at(100, NOW);
    sample.header_height = Observation::Known(
        4_320,
        Evidence::recorded("getblockheadercount", "result", "4320", "", NOW),
    );
    let derived = derive(&[sample], &ReferenceHead::SelfOnly, NOW);
    assert_eq!(derived.header_gap, Some(4_220));
}

/// Mempool pressure is measured against the capacity the node reported, which
/// replaces the compile-time 500/2000 thresholds that read "Elevated" on a
/// chain configured for 5,000-transaction blocks.
#[test]
fn mempool_pressure_is_relative_to_the_capacity_the_node_reported() {
    let evidence = |value: u64| Evidence::recorded("getversion", "f", value.to_string(), "", 0);
    let mut sample = at(100, NOW);
    sample.mempool_capacity = Observation::Known(50_000, evidence(50_000));
    sample.mempool_verified = Observation::Known(500, evidence(500));
    sample.mempool_unverified = Observation::Known(0, evidence(0));

    let derived = derive(&[sample.clone()], &ReferenceHead::SelfOnly, NOW);
    let utilisation = derived.mempool_utilisation.expect("capacity was reported");
    assert!(
        utilisation < 0.02,
        "500 of 50000 is 1%, not congestion: {utilisation}"
    );

    // A pool whose unverified depth was not read has no known total depth;
    // counting it as zero would report the pool as emptier than it is.
    sample.mempool_unverified = Observation::Unknown(crate::observe::NotSampled::NeverSampled);
    assert_eq!(
        derive(&[sample.clone()], &ReferenceHead::SelfOnly, NOW).mempool_utilisation,
        None
    );

    // Without a reported capacity there is no ratio, and none is invented.
    sample.mempool_capacity = Observation::Unknown(crate::observe::NotSampled::NeverSampled);
    assert_eq!(
        derive(&[sample], &ReferenceHead::SelfOnly, NOW).mempool_utilisation,
        None
    );
}

/// Every threshold downstream scales from the node's own reported interval
/// rather than from a constant in the binary.
#[test]
fn the_block_interval_comes_from_the_node() {
    let mut sample = at(100, NOW);
    sample.ms_per_block = Observation::Known(
        15_000,
        Evidence::recorded("getversion", "protocol.msperblock", "15000", "", NOW),
    );
    assert_eq!(
        derive(&[sample], &ReferenceHead::SelfOnly, NOW).block_interval_seconds,
        Some(15)
    );
}

#[test]
fn no_samples_derives_nothing_rather_than_zeroes() {
    let derived = derive(&[], &ReferenceHead::SelfOnly, NOW);
    assert_eq!(derived, Derived::default());
    assert_eq!(derived.height_unchanged_seconds, None);
    assert_eq!(derived.chain_lag_seconds, None);
    assert_eq!(derived.blocks_per_minute, None);
}

/// The gate that keeps initial sync out of the stall detector.
///
/// One block of progress is progress. This is deliberately not read off
/// `blocks_per_minute`, which stays `None` until the window is thirty seconds
/// wide — a rate too short to divide by is not evidence that nothing happened.
#[test]
fn a_single_block_of_progress_counts_as_advancing() {
    let climbing = [at(1_002, NOW), at(1_001, NOW - 15)];
    assert!(derive(&climbing, &ReferenceHead::SelfOnly, NOW).height_advanced_in_window);
    assert_eq!(
        derive(&climbing, &ReferenceHead::SelfOnly, NOW).blocks_per_minute,
        None,
        "the window is too short for a rate, which must not be read as no progress"
    );

    let stuck = [at(1_001, NOW), at(1_001, NOW - 600)];
    assert!(!derive(&stuck, &ReferenceHead::SelfOnly, NOW).height_advanced_in_window);

    let never_read = [NodeSample::not_observable("node-1", NOW)];
    assert!(!derive(&never_read, &ReferenceHead::SelfOnly, NOW).height_advanced_in_window);
}

#[test]
fn sparse_head_time_stops_at_a_missing_or_rolled_back_count_only() {
    use crate::observe::NotSampled;
    let sparse = |height, time| {
        let mut sample = at(height, time);
        sample.head_block_time_unix = Observation::Unknown(NotSampled::NotRecorded);
        sample.observed_magic = Observation::Unknown(NotSampled::NotRecorded);
        sample.peers_connected = Observation::Unknown(NotSampled::NotRecorded);
        sample
    };
    let mut old = with_block_time(at(2, NOW - 60), NOW - 430);
    old.observed_magic = Observation::Known(
        42,
        Evidence::recorded("getversion", "network", "42", "", NOW - 60),
    );
    old.peers_connected = Observation::Known(
        4,
        Evidence::recorded("getconnectioncount", "result", "4", "", NOW - 60),
    );
    let mut missing = sparse(1, NOW - 30);
    missing.block_height = Observation::Unknown(NotSampled::NotRecorded);
    for middle in [missing.clone(), sparse(1, NOW - 30)] {
        for history in [
            vec![middle.clone(), old.clone()],
            vec![sparse(3, NOW), middle.clone(), old.clone()],
        ] {
            let d = derive(&history, &ReferenceHead::SelfOnly, NOW);
            assert_eq!(d.chain_lag_seconds, None);
            assert_eq!(d.observed_magic, Some(42));
            assert_eq!(d.peers_connected, Some(4));
        }
        // A fresh direct reading, including Neo X's latest, needs no fallback.
        let history = [with_block_time(middle, NOW - 10), old.clone()];
        assert_eq!(
            derive(&history, &ReferenceHead::SelfOnly, NOW).chain_lag_seconds,
            Some(10)
        );
    }
    for height in [2, 3] {
        let history = [sparse(height, NOW), old.clone()];
        assert_eq!(
            derive(&history, &ReferenceHead::SelfOnly, NOW).chain_lag_seconds,
            Some(430)
        );
    }
}

#[test]
fn sparse_multi_cadence_history_carries_identity_time_and_pool_capacity_forward() {
    let evidence = |method: &'static str, field: &'static str, value: &str, ts: u64| {
        Evidence::recorded(method, field, value, "http://127.0.0.1:10332", ts)
    };
    let mut head_only = NodeSample::unreachable(
        "node-1",
        NOW,
        "http://127.0.0.1:10332",
        crate::observe::NotSampled::NotRecorded,
    );
    head_only.head_ok = true;
    head_only.block_height =
        Observation::Known(105, evidence("getblockcount", "result", "105", NOW));

    let mut pool_round = NodeSample::unreachable(
        "node-1",
        NOW - 120,
        "http://127.0.0.1:10332",
        crate::observe::NotSampled::NotRecorded,
    );
    pool_round.head_ok = true;
    pool_round.block_height =
        Observation::Known(97, evidence("getblockcount", "result", "97", NOW - 120));
    pool_round.mempool_verified =
        Observation::Known(250, evidence("getrawmempool", "verified", "250", NOW - 120));
    pool_round.mempool_unverified =
        Observation::Known(50, evidence("getrawmempool", "unverified", "50", NOW - 120));

    let mut identity_round = NodeSample::unreachable(
        "node-1",
        NOW - 600,
        "http://127.0.0.1:10332",
        crate::observe::NotSampled::NotRecorded,
    );
    identity_round.head_ok = true;
    identity_round.block_height =
        Observation::Known(65, evidence("getblockcount", "result", "65", NOW - 600));
    identity_round.observed_magic = Observation::Known(
        860_833_102,
        evidence("getversion", "network", "860833102", NOW - 600),
    );
    identity_round.ms_per_block = Observation::Known(
        4_000,
        evidence("getversion", "msperblock", "4000", NOW - 600),
    );
    identity_round.mempool_capacity =
        Observation::Known(1_000, evidence("getversion", "cap", "1000", NOW - 600));
    identity_round.head_block_time_unix =
        Observation::Known(NOW - 30, evidence("getblockheader", "time", "0", NOW - 600));

    let history = [head_only, pool_round, identity_round];
    let derived = derive(&history, &ReferenceHead::SelfOnly, NOW);
    assert_eq!(derived.observed_magic, Some(860_833_102));
    assert_eq!(derived.block_interval_seconds, Some(4));
    assert_eq!(derived.chain_lag_seconds, Some(30));
    let util = derived
        .mempool_utilisation
        .expect("capacity and pool carried forward");
    assert!((util - 0.3).abs() < 1e-6);
}
