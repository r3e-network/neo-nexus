use super::*;
use serde_json::json;

/// `getblockcount` is a count. The newest block's height is one less, and the
/// two are a block apart — which is exactly the size of ordinary propagation
/// jitter, so getting it backwards is invisible until it is not.
#[test]
fn block_count_reads_a_count_from_either_shape() {
    assert_eq!(block_count(&json!(6_245_100u64)), Some(6_245_100));
    // Some clients answer as a string.
    assert_eq!(block_count(&json!("6245100")), Some(6_245_100));
    assert_eq!(block_count(&json!("not a number")), None);
    assert_eq!(block_count(&json!(null)), None);
    for value in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!("0"),
        json!("+1"),
        json!(4294967297u64),
        json!(u64::MAX),
        json!("18446744073709551616"),
    ] {
        assert_eq!(block_count(&value), None, "{value}");
    }
    let max = u64::from(u32::MAX) + 1;
    assert_eq!(block_count(&json!(1)), Some(1));
    assert_eq!(block_count(&json!(max)), Some(max));
    assert_eq!(block_count(&json!(max.to_string())), Some(max));
}

/// **Neo N3 reports block times in milliseconds.**
///
/// A missed division does not produce a slightly wrong figure. `1770000000000`
/// read as seconds is the year 58,092 — so chain lag comes out negative by
/// about fifty-four thousand years, every node reads `Stalled`, and the one
/// state this layer exists to detect becomes permanently and uselessly on.
#[test]
fn neo_n3_block_time_is_milliseconds_and_is_divided() {
    let header = json!({ "index": 1, "time": 1_770_000_000_123u64, "hash": "0xabc" });
    let seconds = block_time_unix(&header, 1, 1_770_000_000, Network::Testnet)
        .expect("a header carries a time");
    assert_eq!(seconds, 1_770_000_000);

    // The guard that would catch a regression: the answer has to be a
    // plausible wall-clock instant, not a number four orders of magnitude out.
    assert!(
        (1_600_000_000..2_000_000_000).contains(&seconds),
        "block time {seconds} is not a plausible unix timestamp — the \
         milliseconds-to-seconds division has probably been lost"
    );
}

#[test]
fn only_confirmed_headers_can_supply_a_time_when_confirmations_are_reported() {
    const NOW: u64 = 1_770_000_000;
    let max = u64::from(u32::MAX);
    for network in [Network::Mainnet, Network::Testnet] {
        let read = |index, count: Value| {
            block_time_unix(
                &json!({"index":index,"time":NOW*1000,"confirmations":count}),
                index,
                NOW,
                network,
            )
        };
        for (index, count) in [
            (0, json!(1)),
            (0, json!(max + 1)),
            (1, json!(max)),
            (2, json!("3")),
            (u32::MAX, json!("1")),
        ] {
            assert_eq!(read(index, count), Some(NOW));
        }
        for (index, count) in [
            (0, json!(0)),
            (1, json!("0")),
            (0, json!(null)),
            (0, json!(true)),
            (0, json!(-1)),
            (0, json!(1.5)),
            (0, json!("+1")),
            (0, json!("")),
            (0, json!(" 1")),
            (0, json!(max + 2)),
            (0, json!(u64::MAX)),
            (1, json!(max + 1)),
            (u32::MAX, json!(2)),
        ] {
            assert_eq!(read(index, count), None);
        }
    }
}

#[test]
fn a_header_without_a_time_yields_no_reading() {
    const NOW: u64 = 1_770_000_000;
    let genesis = json!({"index":0, "time":1_468_595_301_000u64});
    for net in [Network::Mainnet, Network::Testnet] {
        assert_eq!(block_time_unix(&genesis, 0, NOW, net), Some(1_468_595_301));
        for header in [
            json!({ "index":0, "hash":"0xabc" }),
            json!("not an object"),
            json!({"time":NOW*1000}),
            json!({"index":1, "time":NOW*1000}),
            json!({"index":0, "time":0}),
            json!({"index":0, "time":u64::MAX}),
            json!({"index":0, "time":NOW}),
            json!({"index":0, "time":(NOW+1)*1000}),
            json!({"index":-1, "time":NOW*1000}),
        ] {
            assert_eq!(block_time_unix(&header, 0, NOW, net), None, "{header}");
        }
    }
    assert_eq!(
        block_time_unix(&json!({"index":"0","time":1000}), 0, 1, Network::Private),
        Some(1)
    );
}

/// `getversion` is the call whose answer was previously discarded. Its
/// `protocol` block is where every threshold in the product comes from.
#[test]
fn getversion_yields_the_protocol_constants_that_replace_hardcoded_thresholds() {
    let reply = json!({
        "useragent": "/Neo:3.9.2/",
        "protocol": {
            "network": 860_833_102u64,
            "msperblock": 15_000u64,
            "memorypoolmaxtransactions": 50_000u64,
            "validatorscount": 7u64,
        }
    });
    let protocol = protocol(NodeType::NeoRs, &reply);
    assert_eq!(protocol.magic, Some(860_833_102));
    assert_eq!(protocol.ms_per_block, Some(15_000));
    assert_eq!(protocol.mempool_capacity, Some(50_000));
    assert_eq!(protocol.validators_count, Some(7));
    assert_eq!(protocol.user_agent.as_deref(), Some("/Neo:3.9.2/"));
}

#[test]
fn network_magic_is_a_numeric_u32_and_does_not_gate_the_version() {
    for (raw, expected) in [
        (json!(0), Some(0)),
        (json!(u32::MAX), Some(u64::from(u32::MAX))),
        (json!(null), None),
        (json!("894710606"), None),
        (json!(-1), None),
        (json!(1.0), None),
        (json!(4294967296u64), None),
        (json!(u64::MAX), None),
    ] {
        let parsed = protocol(
            NodeType::NeoRs,
            &json!({"protocol":{"network":raw},"useragent":"fixture"}),
        );
        assert_eq!(parsed.magic, expected, "{raw}");
        assert_eq!(parsed.user_agent.as_deref(), Some("fixture"));
    }
}

/// The magic read here is the one the node *joined*, which is the whole point:
/// a node configured "private" that fell back to compiled-in MainNet defaults
/// reports MainNet's magic, and that mismatch is the only way to see it.
#[test]
fn the_magic_read_is_the_one_the_node_actually_joined() {
    let private = protocol(
        NodeType::NeoRs,
        &json!({ "protocol": { "network": 1_230_000u64 } }),
    );
    let mainnet = protocol(
        NodeType::NeoRs,
        &json!({ "protocol": { "network": 860_833_102u64 } }),
    );
    assert_ne!(private.magic, mainnet.magic);
}

/// A reply missing the protocol block yields nothing rather than defaults.
#[test]
fn a_version_reply_without_protocol_constants_yields_none_not_defaults() {
    let protocol = protocol(NodeType::NeoRs, &json!({ "useragent": "/Neo:3.9.2/" }));
    assert_eq!(protocol.magic, None);
    assert_eq!(protocol.ms_per_block, None);
    assert_eq!(protocol.mempool_capacity, None);
    assert_eq!(protocol.validators_count, None);
}

#[test]
fn mempool_counts_read_both_lists_and_report_a_missing_one_as_unknown() {
    let reply = json!({
        "verified": ["0xa", "0xb", "0xc"],
        "unverified": ["0xd"],
    });
    let (verified, unverified) = mempool_counts(&reply);
    assert_eq!(verified.value(), Some(&3));
    assert_eq!(unverified.value(), Some(&1));

    let (verified, unverified) = mempool_counts(&json!({ "verified": [] }));
    assert_eq!(verified.value(), Some(&0));
    assert!(
        !unverified.is_known(),
        "an absent list must not be read as an empty one"
    );
}
