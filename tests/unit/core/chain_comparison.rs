use super::*;
use crate::types::{NodeStatus, NodeType, StorageEngine};

#[path = "range_audit.rs"]
mod range_audit;
#[path = "transaction_trace.rs"]
mod transaction_trace;

fn node(id: &str, port: u16) -> NodeConfig {
    NodeConfig {
        id: id.into(),
        name: id.into(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: "neo-go".into(),
        args: vec![],
        runtime_version: "v1".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: port,
        p2p_port: port + 1,
        ws_port: None,
        status: NodeStatus::Running,
        pid: None,
    }
}

fn n3(n: &NodeConfig, method: &str, params: Value) -> Result<Value> {
    let height = params[0].as_u64().unwrap_or_default();
    let number = format!("0x{height:064x}");
    Ok(match method {
        "getversion" => json!({"protocol":{"network":1230000}}),
        "getblockcount" => json!(if n.id == "a" { 55 } else { 51 }),
        "getblockhash" => json!(number),
        "getstateroot" => json!({"index":height,"roothash":number}),
        _ => anyhow::bail!("unexpected method"),
    })
}

#[test]
fn two_matching_nodes_on_the_wrong_lab_cannot_verify() -> Result<()> {
    let (a, b) = (node("a", 1001), node("b", 1003));
    let mut labs = std::collections::HashMap::from([(a.id.clone(), 4), (b.id.clone(), 4)]);
    let expected = expected_lab_magic(&labs, &a, &b)?;
    let pair = compare_with(&a, &b, None, &n3)?;
    assert!(verify_lab_magic(expected, pair.network_id).is_err());
    verify_lab_magic(expected, 4)?;
    labs.insert(b.id.clone(), 7);
    assert!(expected_lab_magic(&labs, &a, &b).is_err());
    labs.remove(&a.id);
    assert_eq!(expected_lab_magic(&labs, &a, &b)?, Some(7));
    Ok(())
}

#[test]
fn simultaneous_public_networks_never_compare_across_magic_or_family() -> Result<()> {
    let (mut main, mut test) = (node("a", 1001), node("b", 1003));
    main.network = Network::Mainnet;
    test.network = Network::Testnet;
    let contacted = std::cell::Cell::new(false);
    let rpc = |_: &NodeConfig, _: &str, _: Value| {
        contacted.set(true);
        anyhow::bail!("unexpected RPC")
    };
    assert!(compare_with(&main, &test, None, &rpc).is_err());
    assert!(!contacted.get(), "cross-network RPC");
    let public_rpc = |n: &NodeConfig, method: &str, params: Value| {
        if method == "getblockhash" && params[0] == 0 {
            return Ok(json!(public_genesis(n)));
        }
        if method == "getversion" {
            return Ok(json!({"protocol":{"network":network_magic(n.network)}}));
        }
        n3(n, method, params)
    };
    for first in [&main, &test] {
        let mut second = node("other", 1011);
        second.network = first.network;
        assert!(compare_with(first, &second, None, &public_rpc)?.verified());
        let wrong = compare_with(first, &second, None, &|n, m, p| {
            if m == "getblockhash" && p[0] == 0 {
                return Ok(json!("ff".repeat(32)));
            }
            public_rpc(n, m, p)
        })?;
        assert_eq!(wrong.verdict, Verdict::DifferentGenesis);
        assert!(compare_with(first, &second, None, &n3).is_err());
        second.node_type = NodeType::NeoXGeth;
        assert!(compare_with(first, &second, None, &rpc).is_err());
        assert!(!contacted.get(), "cross-family RPC");
    }
    Ok(())
}

#[test]
fn n3_identity_requires_an_exact_tip_for_the_selected_client() {
    let max = u64::from(u32::MAX);
    for network in [Network::Mainnet, Network::Testnet] {
        let mut n = node("n", 1001);
        n.network = network;
        for client in [NodeType::NeoRs, NodeType::NeoGo, NodeType::NeoCli] {
            n.node_type = client;
            for (count, tip) in [
                (0, None),
                (1, Some(0)),
                (max - 1, Some(max - 2)),
                (max, (client != NodeType::NeoRs).then_some(max - 1)),
                (max + 1, Some(max)),
                (max + 2, None),
                (u64::MAX, None),
            ] {
                let read = identity(&n, &|_, method, _| {
                    Ok(match method {
                        "getversion" => json!({"protocol":{"network":network_magic(network)}}),
                        "getblockcount" => json!(count),
                        _ => panic!("unexpected {method}"),
                    })
                });
                assert_eq!(
                    read.ok().map(|r| r.1),
                    tip,
                    "{network:?} {client:?} {count}"
                );
            }
        }
    }
}

#[test]
fn pairs_use_the_common_height_and_fail_closed_on_malformed_identity() -> Result<()> {
    let (a, b) = (node("a", 1001), node("b", 1003));
    let report = compare_with(&a, &b, None, &n3)?;
    assert!(report.verified());
    assert_eq!(report.height, 50);
    assert!(compare_with(&a, &b, Some(51), &n3).is_err());
    assert!(compare_with(&a, &a, None, &n3).is_err());
    for method in ["getstateroot", "getblockhash", "getversion"] {
        assert!(compare_with(&a, &b, None, &|n, m, p| {
            if n.id == "b" && m == method {
                return Ok(json!({"protocol":{"network":9},"index":49,"roothash":"123"}));
            }
            n3(n, m, p)
        })
        .is_err());
    }
    let missing = compare_with(&a, &b, None, &|n, m, p| {
        if m == "getstateroot" {
            anyhow::bail!("unavailable");
        }
        n3(n, m, p)
    })?;
    assert_eq!(missing.verdict, Verdict::MissingStateRoot);
    assert!(!missing.verified());
    Ok(())
}

#[test]
fn walks_mismatches_without_bridging_gaps_or_guessing_the_winner() -> Result<()> {
    let (a, b) = (node("a", 1001), node("b", 1003));
    for (method, from, verdict) in [
        ("getblockhash", 0, Verdict::DifferentGenesis),
        ("getblockhash", 46, Verdict::DifferentBlock),
        ("getstateroot", 47, Verdict::DifferentState),
        ("getstateroot", 2, Verdict::DifferentState),
    ] {
        let report = compare_with(&a, &b, None, &|n, m, p| {
            if n.id == "b" && m == method && p[0].as_u64().unwrap_or_default() >= from {
                let marker = "ab".repeat(32);
                return Ok(if m == "getblockhash" {
                    json!(marker)
                } else {
                    json!({"index":p[0],"roothash":marker})
                });
            }
            n3(n, m, p)
        })?;
        assert_eq!(report.verdict, verdict);
        if from == 0 {
            assert!(report.divergence.is_none());
            continue;
        }
        let trace = report.divergence.unwrap();
        assert_eq!(trace.earliest_observed, from.max(35));
        assert_eq!(trace.previous_agreement, (from > 35).then_some(from - 1));
        assert!(trace.blocks_examined <= 16);
    }
    let report = compare_with(&a, &b, None, &|n, m, p| {
        if n.id == "b" && m == "getstateroot" {
            if p[0] == 48 {
                return Ok(Value::Null);
            }
            return Ok(json!({"index":p[0],"roothash":"ab".repeat(32)}));
        }
        n3(n, m, p)
    })?;
    let trace = report.divergence.unwrap();
    assert_eq!(trace.earliest_observed, 49);
    assert_eq!(trace.previous_agreement, None);
    Ok(())
}

#[test]
fn a_root_mismatch_finds_the_first_different_transaction_without_exposing_stack_data() -> Result<()>
{
    let (a, b) = (node("a", 1001), node("b", 1003));
    let tx1 = "12".repeat(32);
    let tx2 = "34".repeat(32);
    let report = compare_with(&a, &b, None, &|n, m, p| match m {
        "getstateroot" if n.id == "b" && p[0].as_u64().unwrap() >= 49 => {
            Ok(json!({"index":p[0],"roothash":"ee".repeat(32)}))
        }
        "getblock" => {
            assert_eq!(p, json!([49, 1]));
            Ok(json!({"index":49,"hash":format!("{:064x}",49),"tx":[{"hash":tx1},{"hash":tx2}]}))
        }
        "getapplicationlog" => {
            let differs = n.id == "b" && p[0] == format!("0x{tx2}");
            Ok(json!({"txid":p[0],"executions":[{
                "trigger":"Application","vmstate":if differs {"FAULT"} else {"HALT"},
                "gasconsumed":if differs {json!("22")} else if n.id == "a" {json!(21)} else {json!("21")},
                "stack":["secret-payload"],"notifications":[]
            }]}))
        }
        _ => n3(n, m, p),
    })?;
    assert_eq!(report.verdict, Verdict::DifferentState);
    assert!(!serde_json::to_string(&report)?.contains("secret-payload"));
    let result = report.divergence.unwrap().execution.unwrap();
    assert_eq!(result.height, 49);
    assert_eq!(result.compared, 2);
    assert_eq!(result.transaction_id, Some(format!("0x{tx2}")));
    assert_eq!(result.differences, ["execution status", "gas used"]);
    Ok(())
}

#[test]
fn transaction_evidence_is_bounded_and_rejects_wrong_ids_and_moving_blocks() {
    let (a, b) = (node("a", 1001), node("b", 1003));
    let block = format!("0x{}", "a1".repeat(32));
    for mode in ["changed", "missing", "wrong tx", "limit"] {
        let inspect = execution::inspect(&a, &b, 7, &block, &|n, m, p| {
            if m == "getblock" {
                let ids = (0..10)
                    .map(|i| json!({"hash":format!("{i:064x}")}))
                    .collect::<Vec<_>>();
                return Ok(
                    json!({"index":7,"hash":if mode == "changed" && n.id == "b" { "00".repeat(32) } else {block.clone()}, "tx":ids}),
                );
            }
            assert_ne!(mode, "changed");
            if mode == "missing" {
                anyhow::bail!("no plugin");
            }
            Ok(
                json!({"txid":if mode=="wrong tx" {json!(block)} else {p[0].clone()},
                "executions":[{"trigger":"Application","vmstate":"HALT","gasconsumed":"1","stack":[],"notifications":[]}]}),
            )
        });
        assert_eq!(inspect.compared, if mode == "limit" { 8 } else { 0 });
        assert!(inspect.differences.is_empty());
    }
}

#[test]
fn neo_x_receipts_must_belong_to_the_pinned_block() {
    let (mut a, mut b) = (node("a", 1001), node("b", 1003));
    a.node_type = NodeType::NeoXGeth;
    b.node_type = NodeType::NeoXReth;
    let block = format!("0x{}", "10".repeat(32));
    let id = format!("0x{}", "ad".repeat(32));
    for moved in [false, true] {
        let out = execution::inspect(&a, &b, 5, &block, &|n, m, _| {
            if m == "eth_getBlockByNumber" {
                return Ok(json!({"number":"0x5","hash":block,"transactions":[id]}));
            }
            assert_eq!(m, "eth_getTransactionReceipt");
            Ok(
                json!({"transactionHash":id,"blockHash":if moved && n.id=="b" {&id} else {&block},
                "blockNumber":"0x5","status":"0x1","gasUsed":if n.id=="a" {"0x2"} else {"0x3"},"logs":[]}),
            )
        });
        if moved {
            assert_eq!(out.compared, 0);
            assert!(out.differences.is_empty());
        } else {
            assert_eq!(out.differences, ["gas used"]);
        }
    }
}

#[test]
fn neox_logs_are_bound_to_the_receipt_before_comparing_events() {
    let block = format!("0x{}", "10".repeat(32));
    let id = format!("0x{}", "ad".repeat(32));
    let event = json!({
        "address":format!("0x{}", "ab".repeat(20)),
        "data":"0x", "topics":[block], "transactionHash":id,
        "blockHash":block,"transactionIndex":"0x2","blockNumber":"0x5",
        "logIndex":"0x6","removed":false
    });
    let tx = json!({"transactionHash":id,"blockHash":block,"blockNumber":"0x5",
        "transactionIndex":"0x2","status":"0x1","gasUsed":"0x5208","logs":[event]});
    let valid = |v| execution::receipt(v, &id, 5, &block, 2).is_some();
    assert!(valid(tx.clone()));
    for (key, bad) in [
        ("transactionHash", json!(block)),
        ("blockHash", json!(id)),
        ("blockNumber", json!("0x4")),
        ("transactionIndex", json!("0x1")),
        ("removed", json!(true)),
        ("logIndex", json!("bad")),
        ("topics", json!(["0x1"])),
        ("data", json!("0xz1")),
        ("address", json!("0xab")),
    ] {
        let mut altered = tx.clone();
        altered["logs"][0][key] = bad;
        assert!(!valid(altered), "{key}");
    }
    for (key, bad) in [
        ("transactionIndex", json!("0x1")),
        ("status", json!("0x0")),
        ("logs", json!([event, event])),
    ] {
        let mut altered = tx.clone();
        altered[key] = bad;
        assert!(!valid(altered), "{key}");
    }
}

#[test]
fn n3_application_logs_must_identify_one_transaction_and_one_known_block() {
    let id = format!("0x{}", "ab".repeat(32));
    let block = format!("0x{}", "ef".repeat(32));
    let log = json!({"txid":id,"txId":id[2..].to_uppercase(),
        "blockhash":block,"blockHash":&block[2..],
        "executions":[{"trigger":"Application","vmstate":"HALT",
            "gasconsumed":"0","stack":[],"notifications":[]}]});
    assert!(execution::n3(log.clone(), &id, &block).is_some());
    for field in ["txid", "txId", "blockhash", "blockHash"] {
        for bad in [
            Value::Null,
            json!(9),
            json!(""),
            json!(format!("0x{:064x}", 0)),
        ] {
            let mut value = log.clone();
            value[field] = bad;
            assert!(execution::n3(value, &id, &block).is_none(), "{field}");
        }
    }
    for invalid in [
        json!(1.25),
        json!(false),
        json!(""),
        json!("-1"),
        json!("+1"),
        json!("18446744073709551616"),
    ] {
        let mut value = log.clone();
        value["executions"][0]["gasconsumed"] = invalid;
        assert!(execution::n3(value, &id, &block).is_none());
    }
}

#[test]
fn n3_halt_with_exception_is_incomplete_evidence() {
    let id = format!("0x{}", "ab".repeat(32));
    let log = json!({"txid":id,"executions":[{"trigger":"Application","vmstate":"HALT",
        "gasconsumed":"124","stack":[],"notifications":[],"exception":"contradiction"}]});
    assert!(execution::n3(log, &id, &format!("0x{:064x}", 3)).is_none());
}

#[test]
fn neox_requires_the_indexed_block_and_state_root() -> Result<()> {
    let (mut a, mut b) = (node("a", 1001), node("b", 1003));
    a.node_type = NodeType::NeoXGeth;
    b.node_type = NodeType::NeoXReth;
    let report = compare_with(&a, &b, None, &|_, method, params| {
        Ok(match method {
            "eth_chainId" => json!("0x1234"),
            "eth_blockNumber" => json!("0xabc"),
            "eth_getBlockByNumber" => {
                json!({"number":params[0],"hash":"01".repeat(32),"stateRoot":"02".repeat(32)})
            }
            _ => anyhow::bail!("unexpected EVM method"),
        })
    })?;
    assert!(report.verified());
    assert_eq!(report.height, 0xabc);
    Ok(())
}
