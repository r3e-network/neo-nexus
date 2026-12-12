use super::*;
use crate::types::{Network, NewNode, NodeStatus, NodeType, StorageEngine};

fn record(
    repo: &Repository,
    node: &NodeConfig,
    binding: String,
    prior: Option<&Report>,
    result: Result<Participation>,
) -> Result<(Report, bool)> {
    record_sample(repo, node, binding, prior, result, None)
}

#[test]
fn v10_upgrade_installs_witness_storage_without_losing_nodes() -> Result<()> {
    let (_tmp, repo, node) = setup()?;
    let db = rusqlite::Connection::open(repo.db_path())?;
    db.execute_batch(
        "DROP TRIGGER clear_consensus_on_network_change;
        DROP TABLE consensus_samples; PRAGMA user_version=10;",
    )?;
    drop(db);
    let repo = Repository::open(repo.db_path())?;
    assert_eq!(repo.node_by_name_or_id(&node.id)?, node);
    assert!(repo.consensus_report(&node.id)?.is_none());
    record(
        &repo,
        &node,
        repo.consensus_binding(&node)?,
        None,
        Ok(sample(8, 8, 2)),
    )?;
    let db = rusqlite::Connection::open(repo.db_path())?;
    db.execute("UPDATE nodes SET network='testnet' WHERE id=?1", [&node.id])?;
    assert!(repo.consensus_report(&node.id)?.is_none());
    Ok(())
}

fn sample(end: u32, eligible: u32, included: u32) -> Participation {
    let from = end.saturating_sub(WINDOW - 1).max(1);
    let mut s = Participation {
        source: None,
        neox_validators: None,
        network_id: 42,
        genesis: "genesis".into(),
        from,
        through: end,
        sampled_tip: end,
        blocks: (from..=end)
            .map(|height| Approval {
                seal: None,
                height,
                hash: format!("0x{height:064x}"),
                primary_index: 0,
                validator_count: 4,
                required: 3,
                interval_ms: (height > 1).then_some(15_000),
                included: vec![],
            })
            .collect(),
        validators: vec![],
        selected_key: Some("private-tag".into()),
        scope: "",
    };
    if eligible > 0 {
        s.validators.push(Validator {
            fingerprint: "private-tag".into(),
            eligible_blocks: eligible,
            included_blocks: included,
            last_included: (included > 0).then_some(end),
        });
    }
    s
}

fn setup() -> Result<(tempfile::TempDir, Repository, NodeConfig)> {
    let tmp = tempfile::tempdir()?;
    let repo = Repository::open(tmp.path().join("test.db"))?;
    let node = repo.create_node(NewNode {
        name: "test".into(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: "neo-go".into(),
        args: vec![],
        runtime_version: "0.122.0".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: None,
    })?;
    repo.set_node_role(&node.id, Some(NodeRole::Consensus))?;
    repo.update_node_status(&node.id, NodeStatus::Running, Some(789))?;
    repo.save_rpc_health_monitor_policy(crate::rpc_health::RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: 10,
    })?;
    let node = repo.node_by_name_or_id(&node.id)?;
    Ok((tmp, repo, node))
}

#[test]
fn alerts_on_a_full_missing_window_and_deduplicates_across_reopen() -> Result<()> {
    let (_tmp, repo, node) = setup()?;
    let check = |sample: Participation| {
        let repo = Repository::open(repo.db_path())?;
        let prior = repo.consensus_report(&node.id)?;
        record(
            &repo,
            &node,
            repo.consensus_binding(&node)?,
            prior.as_ref(),
            Ok(sample),
        )
    };
    let events = || {
        repo.list_recent_events(100)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == EventKind::ConsensusWitnessChanged)
            .collect::<Vec<_>>()
    };
    assert_eq!(check(sample(7, 7, 0))?.0.finding, Finding::ShortSample);
    assert!(events().is_empty());
    let (missing, changed) = check(sample(8, 8, 0))?;
    assert!(changed && missing.summary().contains("不能判定离线"));
    assert_eq!(missing.finding, Finding::NotIncluded);
    assert_eq!(missing.severity(), EventSeverity::Warning);
    assert!(!check(sample(9, 8, 0))?.1);
    assert_eq!(events().len(), 1);
    assert_eq!(check(sample(10, 8, 1))?.0.finding, Finding::Included);
    assert_eq!(events()[0].severity, EventSeverity::Info);
    assert_eq!(check(sample(20, 0, 0))?.0.finding, Finding::NotEligible);
    let mut unknown = sample(21, 0, 0);
    unknown.selected_key = None;
    let report = check(unknown)?.0;
    assert_eq!(report.finding, Finding::NoPublicKey);
    assert_eq!(events().len(), 4);
    assert!(events().iter().all(|e| !e.message.contains("private-tag")));
    Ok(())
}

#[test]
fn invalid_witness_cannot_be_cleared_by_rpc_failure_or_a_disjoint_window() -> Result<()> {
    let (_tmp, repo, node) = setup()?;
    let binding = repo.consensus_binding(&node)?;
    let write = |old: Option<&Report>, s| record(&repo, &node, binding.clone(), old, s);
    let first = write(None, Ok(sample(8, 8, 1)))?.0;
    let bad = anyhow::anyhow!("do not log this response").context(InvalidWitness(9));
    let invalid = write(Some(&first), Err(bad))?.0;
    assert_eq!(invalid.failed_height, Some(9));
    assert_eq!(invalid.severity(), EventSeverity::Critical);
    let (pending, changed) = write(Some(&invalid), Err(anyhow::anyhow!("RPC failed")))?;
    assert!(!changed && pending.retry_pending);
    assert!(pending.check_chain(42, "genesis", 8).is_err());
    assert_eq!(pending.incident()["last_verified"]["through"], 8);
    let view = status(&repo, &node, pending.checked)?;
    assert_eq!(view["current"], true);
    assert_eq!(view["verified_current"], false);
    assert!(!view.to_string().contains("private-tag"));
    assert!(!view.to_string().contains("do not log"));
    let calls = std::cell::RefCell::new(vec![]);
    let new = sample(30, 8, 5);
    let result = pending.recheck(&new, &|method, params| {
        calls
            .borrow_mut()
            .push((method.to_string(), params.clone()));
        if calls.borrow().len() == 1 {
            Ok(json!(format!("0x{:064x}", 8)))
        } else {
            anyhow::bail!("missing header")
        }
    });
    assert!(result.is_err());
    assert_eq!(
        *calls.borrow(),
        vec![
            ("getblockhash".to_owned(), json!([8])),
            ("getblockhash".to_owned(), json!([8]))
        ]
    );
    let recovered = write(Some(&pending), Ok(sample(10, 8, 2)))?.0;
    assert_eq!(recovered.finding, Finding::Included);
    let history = repo.list_recent_events(100)?;
    assert_eq!(
        history
            .iter()
            .filter(|e| e.kind == EventKind::ConsensusWitnessChanged)
            .count(),
        2
    );
    assert!(history.iter().all(|e| !e.message.contains("do not log")));
    Ok(())
}

#[test]
fn history_and_binding_conflicts_keep_the_last_verified_anchor() -> Result<()> {
    let (_tmp, repo, node) = setup()?;
    let binding = repo.consensus_binding(&node)?;
    let first = record(&repo, &node, binding.clone(), None, Ok(sample(16, 8, 1)))?.0;
    assert!(first.check_chain(43, "genesis", 18).is_err());
    assert!(first.check_chain(42, "new", 18).is_err());
    assert!(first.check_chain(42, "genesis", 15).is_err());
    assert!(first
        .recheck(&sample(40, 8, 2), &|_, _| Ok(json!("changed")))
        .is_err());
    let mut fork = sample(17, 8, 3);
    fork.blocks
        .iter_mut()
        .find(|b| b.height == 16)
        .unwrap()
        .hash = "other".into();
    let second = record(&repo, &node, binding.clone(), Some(&first), Ok(fork))?.0;
    assert_eq!(second.finding, Finding::HistoryConflict);
    assert_eq!(second.failed_height, Some(16));
    assert_eq!(second.incident()["last_verified"]["through"], 16);
    assert!(record(
        &repo,
        &node,
        binding.clone(),
        Some(&first),
        Ok(sample(18, 8, 2))
    )
    .is_err());
    assert_eq!(
        status(&repo, &node, second.checked + 100)?["current"],
        false
    );
    repo.update_node_status(&node.id, NodeStatus::Running, Some(790))?;
    assert!(record(&repo, &node, binding, Some(&second), Ok(sample(18, 8, 2))).is_err());
    let replacement = repo.node_by_name_or_id(&node.id)?;
    let view = status(&repo, &replacement, second.checked)?;
    assert_eq!(view["current"], false);
    assert!(view.get("evidence").is_none());
    Ok(())
}

#[test]
fn v11_upgrade_and_reader_changes_keep_prior_evidence_but_reject_late_results() -> Result<()> {
    use crate::core::{chain_comparison::ChainMismatch, inspection::Change};
    let (_tmp, repo, node) = setup()?;
    let binding = repo.consensus_binding(&node)?;
    let (first, _) = record(&repo, &node, binding.clone(), None, Ok(sample(8, 8, 3)))?;
    let db = rusqlite::Connection::open(repo.db_path())?;
    db.execute_batch("DROP TRIGGER protect_inspection_deletion; DROP TRIGGER protect_inspection_source; DROP TABLE inspection_sources; PRAGMA user_version=11;")?;
    let repo = Repository::open(repo.db_path())?;
    assert!(repo.inspection_source(&node.id)?.is_none());
    assert_eq!(
        repo.consensus_report(&node.id)?.unwrap().revision,
        first.revision
    );
    let peer = repo.create_node(NewNode {
        name: "read-only".into(),
        node_type: node.node_type,
        network: node.network,
        binary_path: node.binary_path.clone(),
        args: vec![],
        runtime_version: node.runtime_version.clone(),
        storage_engine: node.storage_engine,
        rpc_port: 20334,
        p2p_port: 20335,
        ws_port: None,
    })?;
    repo.update_node_status(&peer.id, NodeStatus::Running, Some(123))?;
    let reader = repo.node_by_name_or_id(&peer.id)?;
    let link = || {
        repo.change_inspection_source(
            &node,
            &Change {
                witness: false,
                other: None,
                before: None,
                after: Some((reader.clone(), 42, "genesis".into())),
            },
            "link",
        )
    };
    link()?;
    let source = repo.inspection_source(&node.id)?;
    assert!(db
        .execute("UPDATE nodes SET rpc_port=0 WHERE id=?1", [&peer.id])
        .is_err());
    assert!(db
        .execute("UPDATE nodes SET network='testnet' WHERE id=?1", [&node.id])
        .is_err());
    assert_eq!(status(&repo, &node, first.checked)?["current"], false);
    assert!(record(
        &repo,
        &node,
        binding.clone(),
        Some(&first),
        Ok(sample(9, 8, 4))
    )
    .is_err());
    let (failure, changed) = record_sample(
        &repo,
        &node,
        binding.clone(),
        Some(&first),
        Err(anyhow::Error::msg(ChainMismatch)),
        source.clone(),
    )?;
    assert!(changed);
    assert_eq!(failure.severity(), EventSeverity::Critical);
    assert_eq!(failure.incident()["finding"], "source_mismatch");
    assert!(failure.summary().contains("上次核验来源为本节点"));
    assert!(!failure.incident().to_string().contains("read-only"));
    assert_eq!(
        status(&repo, &node, failure.checked)?["verified_current"],
        false
    );
    let (still, changed) = record_sample(
        &repo,
        &node,
        binding.clone(),
        Some(&failure),
        Err(anyhow::anyhow!("offline")),
        source.clone(),
    )?;
    assert!(!changed);
    assert_eq!(still.severity(), EventSeverity::Critical);
    assert_eq!(still.incident()["last_verified"]["through"], 8);
    Change::select(&repo, &node, None, false)?.apply(&repo, &node)?;
    link()?;
    assert!(record_sample(
        &repo,
        &node,
        binding.clone(),
        Some(&still),
        Ok(sample(9, 8, 4)),
        source
    )
    .is_err());
    let mut next = sample(9, 8, 4);
    next.source = repo.inspection_source(&node.id)?;
    let (ok, changed) = record_sample(
        &repo,
        &node,
        binding,
        Some(&still),
        Ok(next),
        repo.inspection_source(&node.id)?,
    )?;
    assert!(changed);
    assert_eq!(ok.severity(), EventSeverity::Info);
    assert_eq!(status(&repo, &node, ok.checked)?["verified_current"], true);
    Ok(())
}
