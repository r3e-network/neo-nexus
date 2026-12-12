use super::audit::audit_with;
use super::*;
use execution::Outcome;

fn block(count: usize) -> Value {
    json!({"index":11,"hash":format!("{:064x}",11),"tx":(0..count).map(|i|format!("{i:064x}")).collect::<Vec<_>>()})
}
fn log(id: &Value, diff: bool) -> Value {
    json!({"txid":id,"executions":[{"trigger":"Application","vmstate":"HALT",
        "gasconsumed":if diff {"301"}else{"300"},
        "stack":[{"type":"Array","value":[{"type":"String","value":if diff{"PRIVATE-A"}else{"PRIVATE-B"}}]}],
        "notifications":[{"state":{"PRIVATE-KEY":diff}}]}]})
}
#[test]
fn late_difference_has_independent_root_and_output_votes_without_disclosing_payloads() -> Result<()>
{
    let (a, b, c, d) = (
        node("a", 2010),
        node("b", 2012),
        node("c", 2014),
        node("d", 2016),
    );
    let rpc = |n: &NodeConfig, m: &str, p: Value| match m {
        "getblock" => Ok(block(70)),
        "getstateroot" if n.id == "b" => Ok(json!({"index":11,"roothash":"ff".repeat(32)})),
        "getapplicationlog" if n.id == "d" => anyhow::bail!("PRIVATE-ERROR"),
        "getapplicationlog" => Ok(log(&p[0], n.id != "a" && p[0] == format!("0x{:064x}", 49))),
        _ => n3(n, m, p),
    };
    let peers = [c, d];
    let audit = audit_with(
        &Default::default(),
        &peers,
        &a,
        &b,
        Window::Range {
            from: 11,
            through: 11,
            offset: None,
        },
        &rpc,
    )?;
    let report = audit.json()?;
    let e = &report["execution"];
    assert_eq!(e["transaction_index"], 49);
    assert_eq!(e["compared"], 50);
    assert_eq!(e["left"]["gas_used"], 300);
    assert_eq!(e["right"]["gas_used"], 301);
    assert_eq!(e["locations"][1]["path"], "stack[0].value[0].value");
    assert_eq!(e["locations"][2]["path"], "notifications[0].state");
    assert_eq!(report["witnesses"][0]["result"], "matches_left");
    assert_eq!(
        report["witnesses"][0]["transaction_result"],
        "matches_right"
    );
    assert_eq!(report["witnesses"][1]["transaction_result"], "unavailable");
    assert_eq!(report["all_transaction_outputs_agree"], false);
    assert!(!format!(
        "{report} {} {} {audit:?}",
        audit.summary(),
        audit.incident()
    )
    .contains("PRIVATE"));
    Ok(())
}

#[test]
fn trace_is_bounded_and_whole_block_coverage_is_explicit() -> Result<()> {
    let (a, b) = (node("a", 2010), node("b", 2012));
    for (start, count, checked, next, all) in [
        (0, 70, 64, Some(64), false),
        (64, 70, 6, None, false),
        (0, 3, 3, None, true),
        (0, 0, 0, None, true),
    ] {
        let report = audit_with(
            &Default::default(),
            &[],
            &a,
            &b,
            Window::selection(11, 11, Some(start), true)?,
            &|n, m, p| match m {
                "getblock" => Ok(block(count)),
                "getapplicationlog" => Ok(log(&p[0], false)),
                _ => n3(n, m, p),
            },
        )?;
        assert!(report.verified());
        assert_eq!(report.json()?["all_transaction_outputs_agree"], all);
        let page = report.execution.unwrap();
        assert_eq!(page.compared, checked);
        assert_eq!(page.next_offset, next);
    }
    assert!(Window::selection(11, 12, None, true).is_err());
    assert!(Window::selection(11, 11, Some(10000), true).is_err());
    Ok(())
}

#[test]
fn changing_block_duplicate_tx_or_incomplete_log_never_identifies_a_client() -> Result<()> {
    let (a, b) = (node("a", 2010), node("b", 2012));
    for mode in ["reorg", "duplicate", "missing", "list", "invalid"] {
        let calls = std::cell::Cell::new(0);
        let report = audit_with(
            &Default::default(),
            &[],
            &a,
            &b,
            Window::Trace {
                height: 11,
                offset: 0,
            },
            &|n, m, p| match m {
                "getblock" => {
                    let mut list = block(2);
                    if n.id == "b" {
                        calls.set(calls.get() + 1);
                        match mode {
                            "duplicate" => list["tx"][1] = list["tx"][0].clone(),
                            "list" => list["tx"][1] = json!("cc".repeat(32)),
                            "reorg" if calls.get() > 1 => list["hash"] = json!("cc".repeat(32)),
                            _ => {}
                        }
                    }
                    Ok(list)
                }
                "getapplicationlog" if mode == "missing" && n.id == "b" => {
                    anyhow::bail!("PRIVATE-ERROR")
                }
                "getapplicationlog" if mode == "invalid" && n.id == "b" => {
                    Ok(log(&json!("cc".repeat(32)), false))
                }
                "getapplicationlog" => Ok(log(&p[0], n.id == "b")),
                _ => n3(n, m, p),
            },
        )?;
        assert!(!report.verified());
        let e = report.execution.unwrap();
        assert!(e.differences.is_empty() && e.left.is_none() && e.right.is_none());
        if mode == "list" {
            assert_eq!(e.outcome, Outcome::ListMismatch);
            assert_eq!(e.transaction_index, Some(1));
        } else {
            assert!(e.left_issue.is_none() && e.right_issue.is_some());
            assert_eq!(
                e.outcome,
                if mode == "reorg" {
                    Outcome::BlockChanged
                } else {
                    Outcome::Incomplete
                }
            );
        }
    }
    Ok(())
}

#[test]
fn neox_log_comparison_uses_bytes_not_checksum_casing_and_locates_the_topic() {
    let (mut a, mut b) = (node("a", 2010), node("b", 2012));
    a.node_type = NodeType::NeoXGeth;
    b.node_type = NodeType::NeoXReth;
    let pin = format!("0x{}", "aa".repeat(32));
    let id = format!("0x{}", "bb".repeat(32));
    for differs in [true, false] {
        let page = execution::inspect(&a, &b, 11, &pin, &|n, m, _| {
            if m == "eth_getBlockByNumber" {
                return Ok(json!({"number":"0xb","hash":pin,"transactions":[id]}));
            }
            let x = if n.id == "a" { "aa" } else { "AA" };
            let t = if differs && n.id == "b" { "cc" } else { x };
            Ok(
                json!({"transactionHash":id,"blockNumber":"0xb","blockHash":pin,"transactionIndex":"0x0","gasUsed":"0x10","status":"0x1",
                "logs":[{"address":format!("0x{}",x.repeat(20)),"topics":[format!("0x{}",t.repeat(32))],"data":format!("0x{x}")}]}),
            )
        });
        assert_eq!(page.page_agrees(), !differs);
        if differs {
            assert_eq!(page.locations[0].path, "logs[0].topics[0]");
        }
    }
}

#[test]
fn monitor_resumes_old_blocks_across_restart_and_rechecks_a_late_transaction_before_release(
) -> Result<()> {
    use crate::repository::Repository;
    let home = tempfile::tempdir()?;
    let path = home.path().join("monitor.db");
    let repo = Repository::open(&path)?;
    let (a, b) = create_pair(&repo)?;
    let check = |repo: &Repository, tip: u64, mode: &str| {
        audit_with(
            &Default::default(),
            &[],
            &a,
            &b,
            Window::Monitor(repo),
            &|n, m, p| match m {
                "getblockcount" => Ok(json!(tip + 1)),
                "getstateroot" if tip <= 14 && n.id == b.id && p[0] == 11 => {
                    Ok(json!({"index":11,"roothash":"ff".repeat(32)}))
                }
                "getblock" => {
                    assert_eq!(p[0], 11);
                    let mut list = block(80);
                    if mode == "reorder" {
                        list["tx"].as_array_mut().unwrap().swap(0, 3);
                    }
                    Ok(list)
                }
                "getapplicationlog" if mode == "unavailable" => anyhow::bail!("offline"),
                "getapplicationlog" => Ok(log(
                    &p[0],
                    !matches!(mode, "resolved" | "reorder")
                        && n.id == b.id
                        && p[0] == format!("0x{:064x}", 74),
                )),
                _ => n3(n, m, p),
            },
        )
    };
    let first = check(&repo, 11, "")?;
    assert_eq!(first.execution.as_ref().unwrap().next_offset, Some(64));
    repo.record_chain_audit(&first)?;
    drop(repo);
    let repo = Repository::open(&path)?;
    let changed = check(&repo, 12, "reorder")?;
    assert_eq!(changed.execution.unwrap().offset, 0);
    let paused = check(&repo, 12, "unavailable")?;
    repo.record_chain_audit(&paused)?;
    let second = check(&repo, 13, "")?;
    assert_eq!(second.focus.height, 11);
    assert!(second.from > 11);
    assert_eq!(second.execution.as_ref().unwrap().offset, 64);
    assert_eq!(
        second.execution.as_ref().unwrap().transaction_index,
        Some(74)
    );
    repo.record_chain_audit(&second)?;
    let dispute = repo.open_chain_disputes(None)?.remove(0);
    assert_eq!(
        dispute.first_evidence.unwrap()["execution"]["next_offset"],
        64
    );
    assert_eq!(dispute.execution_review.unwrap().difference_at, Some(74));
    assert!(!serde_json::to_string(&repo.chain_progress(None)?)?.contains("PRIVATE"));
    for (tip, mode) in [(15, ""), (16, "unavailable"), (17, "reorder")] {
        let blocked = check(&repo, tip, mode)?;
        assert!(blocked.focus.verified() && !blocked.verified());
        assert_eq!(blocked.unresolved_at, Some(11));
        repo.record_chain_audit(&blocked)?;
        assert!(verify_open_dispute(&repo, &a, &b, &blocked.focus).is_err());
    }
    let restored = check(&repo, 18, "resolved")?;
    assert!(restored.verified());
    repo.record_chain_audit(&restored)?;
    assert!(repo.open_chain_disputes(None)?.is_empty());
    assert!(repo.chain_progress(None)?[0].execution_review.is_none());
    Ok(())
}

fn create_pair(repo: &crate::repository::Repository) -> Result<(NodeConfig, NodeConfig)> {
    use crate::types::NewNode;
    let create = |name: &str, port| -> Result<NodeConfig> {
        let mut n = repo.create_node(NewNode {
            name: name.into(),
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
    let a = create("a", 23450)?;
    let b = create("b", 23452)?;
    Ok((a, b))
}

#[test]
fn cache_holds_survive_restart_and_resolve_each_known_output_in_order() -> Result<()> {
    use crate::repository::Repository;
    let home = tempfile::tempdir()?;
    let path = home.path().join("cache.db");
    let repo = Repository::open(&path)?;
    let (a, b) = create_pair(&repo)?;
    let check = |window: Window<'_>, mismatched: Option<u64>, bad_tx: u64| {
        audit_with(
            &Default::default(),
            &[],
            &a,
            &b,
            window,
            &|n, m, p| match m {
                "getblockcount" => Ok(json!(14)),
                "getstateroot" if n.id == b.id && mismatched.is_some_and(|h| p[0] == h) => {
                    Ok(json!({"index":p[0],"roothash":"ff".repeat(32)}))
                }
                "getblock" => {
                    let h = p[0].as_u64().unwrap();
                    Ok(
                        json!({"index":h,"hash":format!("{h:064x}"),"tx":[format!("{:064x}",h*10),format!("{:064x}",h*10+1)]}),
                    )
                }
                "getapplicationlog" => Ok(log(
                    &p[0],
                    n.id == b.id && p[0] == format!("0x{bad_tx:064x}"),
                )),
                _ => n3(n, m, p),
            },
        )
    };
    let initial = check(Window::Monitor(&repo), None, 0)?;
    repo.record_chain_audit(&initial)?;
    let stale = check(Window::Monitor(&repo), None, 0)?;
    for (h, bad) in [(12, 120), (11, 110), (12, 121)] {
        let audit = check(
            Window::Range {
                from: h,
                through: h,
                offset: None,
            },
            Some(h),
            bad,
        )?;
        assert!(repo.hold_cache_dispute(&audit)?);
        assert!(!repo.hold_cache_dispute(&audit)?);
    }
    assert!(repo.record_chain_audit(&stale).is_err());
    drop(repo);
    let repo = Repository::open(&path)?;
    assert_eq!(repo.chain_progress(None)?[0].last_height, 13);
    for (bad, height, index, count) in [
        (110, 11, 0, 3),
        (120, 12, 0, 2),
        (121, 12, 1, 1),
        (121, 12, 1, 1),
    ] {
        let report = check(Window::Monitor(&repo), None, bad)?;
        assert_eq!(report.unresolved_at, Some(height));
        assert!(!report.verified());
        repo.record_chain_audit(&report)?;
        let held = repo.open_chain_disputes(None)?.remove(0);
        assert_eq!(held.execution_reviews_pending, count);
        assert_eq!(held.execution_review.unwrap().difference_at, Some(index));
        assert_eq!(held.first_evidence.unwrap()["height"], 12);
        assert!(verify_open_dispute(&repo, &a, &b, &report.focus).is_err());
    }
    let cleared = check(Window::Monitor(&repo), None, 0)?;
    assert!(cleared.verified());
    repo.record_chain_audit(&cleared)?;
    assert!(repo.open_chain_disputes(None)?.is_empty());
    Ok(())
}
