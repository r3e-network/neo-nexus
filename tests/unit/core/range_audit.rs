use super::audit::audit_with;
use super::*;

fn range(from: u64, through: u64) -> Window<'static> {
    Window::Range {
        from,
        through,
        offset: None,
    }
}

#[test]
fn paired_reads_stop_only_when_backpressure_outlasts_the_audit() -> Result<()> {
    use axum::{http::StatusCode, routing::post, Json, Router};
    use std::sync::{
        atomic::{AtomicUsize, Ordering::SeqCst},
        Arc,
    };
    #[derive(Clone, Copy)]
    enum Reply {
        Normal,
        Limit(&'static str, usize),
        OtherId,
        Missing,
        DifferentHash,
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let serve = |id: &'static str, method: &'static str, at: u64, reply: Reply| {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let attempts = Arc::new(AtomicUsize::new(0));
        let mut source = node(id, 1);
        source.rpc_port = runtime.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let app = Router::new().route(
                "/",
                post(move |Json(req): Json<Value>| {
                    counter.fetch_add(1, SeqCst);
                    let attempts = attempts.clone();
                    async move {
                        let op = req["method"].as_str().unwrap();
                        let params = &req["params"];
                        let result = n3(&node(id, 1), op, params.clone()).unwrap();
                        let mut body = json!({"jsonrpc":"2.0", "id":req["id"],"result":result});
                        if op == method && params[0] == at {
                            match reply {
                                Reply::Limit(after, times)
                                    if attempts.fetch_add(1, SeqCst) < times =>
                                {
                                    return (
                                        StatusCode::TOO_MANY_REQUESTS,
                                        [("Retry-After", after)],
                                        Json(body),
                                    );
                                }
                                Reply::OtherId => body["id"] = json!("unrelated"),
                                Reply::Missing => body["result"] = Value::Null,
                                Reply::DifferentHash => body["result"] = json!("fe".repeat(32)),
                                _ => {}
                            }
                        }
                        (StatusCode::OK, [("Retry-After", "0")], Json(body))
                    }
                }),
            );
            tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            port
        });
        (source, calls)
    };
    let audit = |a: &NodeConfig, b: &NodeConfig, witnesses: &[NodeConfig]| {
        audit::audit(
            &Default::default(),
            witnesses,
            a,
            b,
            range(1, 8),
            Duration::from_secs(12),
        )
    };
    let (peer, calls) = serve("peer", "getstateroot", 0, Reply::Normal);
    for (height, method, first) in [
        (1, "getstateroot", false),
        (2, "getblockhash", true),
        (3, "getstateroot", true),
        (8, "getstateroot", false),
    ] {
        let (busy, requests) = serve("busy", method, height, Reply::Limit("60", 1));
        let (a, b) = if first {
            (&busy, &peer)
        } else {
            (&peer, &busy)
        };
        let report = audit(a, b, &[])?;
        assert_eq!(report.matched, height - 1);
        assert_eq!(report.checked, 8);
        assert_eq!(report.sampled_heights, (1..=8).collect::<Vec<_>>());
        assert_eq!(report.incomplete, (height..=8).collect::<Vec<_>>());
        assert_eq!(report.rate_limited_nodes, ["busy"]);
        assert!(!report.verified());
        let expected = 3 + 2 * height as usize;
        assert_eq!(calls.swap(0, SeqCst), expected);
        assert_eq!(
            requests.swap(0, SeqCst),
            expected - usize::from(method == "getblockhash")
        );
        // The server accepts the next operation on the same listener.
        assert!(audit(a, b, &[])?.verified());
        assert_eq!(calls.swap(0, SeqCst), 19);
        assert_eq!(requests.load(SeqCst), 19);
    }
    for reply in [
        Reply::Limit("0", 3),
        Reply::OtherId,
        Reply::Missing,
        Reply::Limit("5", 1),
        Reply::Limit("0", 4),
    ] {
        let (busy, _) = serve("busy", "getstateroot", 2, reply);
        let report = audit(&peer, &busy, &[])?;
        assert_eq!(
            calls.swap(0, SeqCst),
            if matches!(reply, Reply::Limit("0", 4)) {
                7
            } else {
                19
            }
        );
        match reply {
            Reply::Limit("0", 3) => assert!(report.verified()),
            Reply::OtherId | Reply::Missing => {
                assert_eq!(report.incomplete, [2]);
                assert!(report.rate_limited_nodes.is_empty());
            }
            _ => {
                assert_eq!(report.incomplete, (2..=8).collect::<Vec<_>>());
                assert_eq!(report.rate_limited_nodes, ["busy"]);
            }
        }
    }
    let (busy, _) = serve("busy", "getstateroot", 3, Reply::Limit("60", 1));
    let (other, _) = serve("other", "getblockhash", 3, Reply::DifferentHash);
    let report = audit(&other, &busy, &[peer])?;
    assert_eq!(report.block_mismatches, [3]);
    assert_eq!(report.incomplete, [4, 5, 6, 7, 8]);
    assert_eq!(report.witnesses.len(), 1);
    assert!(calls.load(SeqCst) > 0);
    Ok(())
}

#[test]
fn reconverged_roots_gaps_and_other_implementations_are_not_lost() -> Result<()> {
    let (left, right) = (node("left", 2001), node("right", 2003));
    let mut third = node("third", 2005);
    third.node_type = NodeType::NeoRs;
    let mut foreign = node("foreign", 2007);
    foreign.network = Network::Mainnet;
    let duplicate = node("duplicate", 2003);
    let mut offline = node("offline", 2009);
    offline.status = NodeStatus::Stopped;
    let other = node("other", 2011);
    let rpc = |n: &NodeConfig, m: &str, p: Value| {
        assert!(!matches!(
            n.id.as_str(),
            "duplicate" | "foreign" | "offline"
        ));
        match (n.id.as_str(), m, p[0].as_u64().unwrap_or(0)) {
            ("right", "getstateroot", 45 | 48) => {
                Ok(json!({"index":p[0],"roothash":"ab".repeat(32)}))
            }
            ("right", "getstateroot", 44) => Ok(Value::Null),
            ("right", "getblockhash", 47) => Ok(json!("fe".repeat(32))),
            ("other", "getversion", _) => Ok(json!({"protocol":{"network":42}})),
            _ => n3(n, m, p),
        }
    };
    let labs = Default::default();
    assert!(compare_with(&left, &right, None, &rpc)?.verified());
    assert!(verify_intermediate(&left, &right, 44, 46, &rpc).is_err());
    let result = audit_with(
        &labs,
        &[other, foreign, duplicate, offline, third],
        &left,
        &right,
        range(43, 50),
        &rpc,
    )?;
    assert_eq!(result.matched, 4);
    assert_eq!(result.state_mismatches, [45, 48]);
    assert_eq!(result.block_mismatches, [47]);
    assert_eq!(result.incomplete, [44]);
    assert_eq!(result.focus.height, 45);
    assert!(!result.verified());
    assert_eq!(result.focus.divergence.unwrap().previous_agreement, None);
    assert_eq!(result.witnesses.len(), 2);
    assert_eq!(result.witnesses[0].node_id, "third");
    assert_eq!(result.witnesses[0].result, audit::PeerResult::MatchesLeft);
    assert_eq!(
        result.witnesses[1].result,
        audit::PeerResult::DifferentNetwork
    );
    Ok(())
}

#[test]
fn audit_bounds_skipped_heights_and_missing_data_are_explicit() -> Result<()> {
    let (left, right) = (node("a", 2001), node("b", 2003));
    let run =
        |window, rpc: &Call<'_>| audit_with(&Default::default(), &[], &left, &right, window, rpc);
    for window in [
        range(5, 4),
        range(0, 64),
        range(0, u64::MAX),
        Window::Range {
            from: 1,
            through: 2,
            offset: Some(0),
        },
        Window::Range {
            from: 1,
            through: 1,
            offset: Some(10000),
        },
    ] {
        let contacted = std::cell::Cell::new(false);
        assert!(run(window, &|_, _, _| {
            contacted.set(true);
            anyhow::bail!("unexpected RPC")
        })
        .is_err());
        assert!(!contacted.get(), "invalid input must not reach RPC");
    }
    let fresh = run(
        Window::Recent {
            disputed: None,
            previous: None,
        },
        &n3,
    )?;
    assert!(fresh.verified());
    assert_eq!((fresh.from, fresh.through, fresh.matched), (43, 50, 8));
    let back = run(
        Window::Recent {
            disputed: None,
            previous: Some(60),
        },
        &n3,
    )?;
    assert!(!back.verified() && back.tip_regressed);
    let jump = run(
        Window::Recent {
            disputed: None,
            previous: Some(2),
        },
        &|n, m, p| {
            if m == "getblockcount" {
                return Ok(json!(101));
            }
            n3(n, m, p)
        },
    )?;
    assert_eq!((jump.from, jump.skipped, jump.matched), (37, 34, 64));
    assert!(!jump.verified());
    let pinned = Window::Recent {
        previous: Some(49),
        disputed: Some(DisputedRange {
            from: 9,
            through: 11,
        }),
    };
    let incident = run(pinned, &|n, m, p| {
        if n.id == "b" && m == "getstateroot" && p[0] == 9 {
            return Ok(json!({"index":9,"roothash":"fe".repeat(32)}));
        }
        n3(n, m, p)
    })?;
    assert_eq!(incident.unresolved_at, Some(9));
    assert!(!incident.verified());
    assert!(run(pinned, &n3)?.verified());
    let partially_fixed = run(pinned, &|n, m, p| {
        if n.id == "b" && m == "getstateroot" && p[0] == 11 {
            return Ok(json!({"index":11,"roothash":"fe".repeat(32)}));
        }
        n3(n, m, p)
    })?;
    assert_eq!(partially_fixed.unresolved_at, Some(11));
    assert!(!partially_fixed.verified());
    let gap = run(range(14, 18), &|n, m, p| {
        if m == "getblockhash" && p[0] == 16 {
            anyhow::bail!("missing");
        }
        n3(n, m, p)
    })?;
    assert_eq!(gap.incomplete, [16]);
    assert!(!gap.verified());
    Ok(())
}

#[test]
fn catchup_survives_restart_and_never_loses_pruned_or_divergent_heights() -> Result<()> {
    use crate::{repository::Repository, types::NewNode};
    let home = tempfile::tempdir()?;
    let path = home.path().join("audit.db");
    let repo = Repository::open(&path)?;
    let create = |name: &str, port: u16| -> Result<NodeConfig> {
        let mut n = repo.create_node(NewNode {
            name: name.to_owned(),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: "neo-go".into(),
            args: vec![],
            runtime_version: "1".into(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: port,
            p2p_port: port + 1,
            ws_port: None,
        })?;
        n.status = NodeStatus::Running;
        Ok(n)
    };
    let a = create("a", 26010)?;
    let b = create("b", 26012)?;
    let scan = |repo: &Repository, tip: u64, missing: bool, bad: bool| {
        audit_with(
            &Default::default(),
            &[],
            &a,
            &b,
            Window::Monitor(repo),
            &|n, m, p| match m {
                "getblockcount" => Ok(json!(tip + 1)),
                "getstateroot" if missing && p[0] == 13 => Ok(Value::Null),
                "getstateroot" if bad && p[0] == 44 && n.id == b.id => {
                    Ok(json!({"index":44,"roothash":"fd".repeat(32)}))
                }
                _ => n3(n, m, p),
            },
        )
    };
    let baseline = scan(&repo, 10, false, false)?;
    repo.record_chain_audit(&baseline)?;
    let jump = scan(&repo, 200, true, true)?;
    assert_eq!((jump.checked, jump.skipped), (64, 126));
    repo.record_chain_audit(&jump)?;
    assert_eq!(repo.unfinished_chain_pairs()?.len(), 1);
    assert!(repo.record_chain_audit(&baseline).is_err());
    assert!(verify_open_dispute(&repo, &b, &a, &jump.focus).is_err());
    drop(repo);
    let repo = Repository::open(&path)?;
    let progress = repo.chain_progress(Some(&b.id))?;
    assert_eq!(progress[0].next_range.unwrap().from, 11);
    for (pass, remaining) in [71, 15, 1, 1].into_iter().enumerate() {
        let current = scan(&repo, 200, true, true)?;
        assert!(current.checked <= 64 && !current.verified());
        assert_eq!(current.skipped, remaining);
        if pass == 0 {
            assert_eq!(current.state_mismatches, [44]);
            assert_eq!(current.incomplete, [13]);
            assert_eq!(current.focus.height, 44);
        }
        repo.record_chain_audit(&current)?;
        assert_eq!(repo.open_chain_disputes(None)?[0].height, 44);
    }
    let resolved = scan(&repo, 200, false, false)?;
    assert!(resolved.verified());
    repo.record_chain_audit(&resolved)?;
    assert!(repo.unfinished_chain_pairs()?.is_empty());
    assert!(repo.open_chain_disputes(None)?.is_empty());
    for tip in [145, 145, 146] {
        let rollback = scan(&repo, tip, false, false)?;
        assert!(rollback.tip_regressed && !rollback.verified());
        assert_eq!(rollback.skipped, 200 - tip);
        repo.record_chain_audit(&rollback)?;
    }
    let restored = scan(&repo, 200, false, false)?;
    assert!(restored.verified());
    repo.record_chain_audit(&restored)?;
    let progress = repo.chain_progress(None)?;
    assert_eq!(progress[0].remaining, 0);
    assert_eq!(progress[0].high_water, 200);
    Ok(())
}

#[test]
fn fragmented_gaps_and_extreme_heights_stay_bounded_without_losing_evidence() {
    let mut coverage = Coverage::default();
    let holes = (1..900).step_by(2).collect::<Vec<u64>>();
    coverage.finish(&holes, &holes);
    assert!(coverage.pending.len() <= 128);
    for h in holes {
        assert!(coverage
            .pending
            .iter()
            .any(|s| s.from <= h && h <= s.through));
    }
    let mut from = u64::MAX - 63;
    let batch = coverage.plan(Some(900), &mut from, u64::MAX);
    assert_eq!(batch.len(), 32);
    assert_eq!(from, u64::MAX - 31);
    assert!(coverage.remaining() > u64::MAX - 1000);
}

#[test]
fn neox_range_finds_transient_execution_disagreement_and_pinned_receipt() -> Result<()> {
    let (mut a, mut b) = (node("a", 2201), node("b", 2203));
    a.node_type = NodeType::NeoXGeth;
    b.node_type = NodeType::NeoXReth;
    let tx = format!("0x{}", "ac".repeat(32));
    let block = format!("0x{:064x}", 9);
    let rpc = |n: &NodeConfig, method: &str, params: Value| {
        Ok(match method {
            "eth_chainId" => json!("0x1234"),
            "eth_blockNumber" => json!("0xb"),
            "eth_getBlockByNumber" => {
                let h =
                    u64::from_str_radix(params[0].as_str().unwrap().trim_start_matches("0x"), 16)?;
                let root = if h == 9 && n.id == "b" { 999 } else { h };
                json!({"number":params[0],"hash":format!("0x{h:064x}"),"stateRoot":format!("0x{root:064x}"),"transactions":[tx]})
            }
            "eth_getTransactionReceipt" => {
                assert_eq!(params[0], tx);
                json!({"transactionHash":tx,"blockHash":block,"blockNumber":"0x9",
                    "status":"0x1","gasUsed":if n.id=="a" {"0x2"} else {"0x3"},"logs":[]})
            }
            _ => anyhow::bail!("unexpected method {method}"),
        })
    };
    assert!(compare_with(&a, &b, None, &rpc)?.verified());
    let report = audit_with(&Default::default(), &[], &a, &b, range(8, 11), &rpc)?;
    assert_eq!(report.matched, 3);
    assert_eq!(report.state_mismatches, [9]);
    assert!(!report.verified());
    let exec = report.execution.unwrap();
    assert_eq!(exec.transaction_id, Some(tx));
    assert_eq!(exec.differences, ["gas used"]);
    Ok(())
}

#[test]
fn explicit_transaction_pages_find_late_differences_and_hide_payloads() -> Result<()> {
    let (left, right) = (node("a", 2001), node("b", 2003));
    let inspect = |offset| {
        audit_with(
            &Default::default(),
            &[],
            &left,
            &right,
            Window::Range {
                from: 19,
                through: 19,
                offset: Some(offset),
            },
            &|n, m, p| match m {
                "getblock" => Ok(json!({"index":19,"hash":format!("{:064x}",19),
                "tx":(0..12).map(|i|format!("{i:064x}")).collect::<Vec<_>>() })),
                "getapplicationlog" => Ok(json!({"txid":p[0],"executions":[{
                    "trigger":"Application","vmstate":"HALT","gasconsumed":"123",
                    "stack":["private payload"],"notifications":if n.id=="b" && p[0]==format!("0x{:064x}",10) {json!(["other private payload"])}else{json!([])}
                }]})),
                _ => n3(n, m, p),
            },
        )
    };
    let first = inspect(0)?;
    assert!(first.verified());
    assert_eq!(first.execution.unwrap().next_offset, Some(8));
    let next = inspect(8)?;
    assert!(!next.verified());
    assert!(!serde_json::to_string(&next)?.contains("private payload"));
    let evidence = next.execution.unwrap();
    assert_eq!(evidence.compared, 3);
    assert_eq!(evidence.differences, ["events"]);
    assert_eq!(evidence.transaction_id, Some(format!("0x{:064x}", 10)));
    assert!(!inspect(12)?.verified());
    Ok(())
}
