use super::*;
use crate::types::{Network, NodeStatus, NodeType};
fn node(id: &str, port: u16) -> NodeConfig {
    NodeConfig {
        id: id.into(),
        name: id.into(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: "neo-go".into(),
        args: vec![],
        runtime_version: "1.0".into(),
        storage_engine: NodeType::NeoGo.default_storage_engine(),
        rpc_port: port,
        p2p_port: port + 1,
        ws_port: None,
        status: NodeStatus::Running,
        pid: Some(u32::from(port)),
    }
}

fn rpc(tip: u64, bad: Option<(u64, Status)>) -> impl Fn(&NodeConfig, &str, Value) -> Result<Value> {
    move |n, method, args| {
        let h = args[0].as_u64().unwrap_or_default();
        let faulty = |s| bad == Some((h, s)) && n.id == "local";
        let hash = |changed| format!("0x{:064x}", h + if changed { 10000 } else { 0 });
        Ok(match method {
            "getversion" => json!({"protocol":{"network":if faulty(WrongNetwork){999}else{888}}}),
            "getblockcount" => json!(tip + 1),
            "getblockhash" => json!(hash(faulty(DifferentBlock))),
            "getstateroot" if faulty(MissingRoot) => Value::Null,
            "getstateroot" => json!({"index":h,"roothash":hash(faulty(DifferentState))}),
            _ => anyhow::bail!("Unexpected method {method}"),
        })
    }
}
fn fixture() -> (NodeConfig, NodeConfig, Labs, Review) {
    let (a, b) = (node("local", 12001), node("other", 12003));
    let labs = Labs::from([(a.id.clone(), 888), (b.id.clone(), 888)]);
    let saved = baseline(&a, Some(&b), &labs, &rpc(40, None)).unwrap();
    (a, b, labs, Review::new(9, saved, 100))
}

#[test]
fn conflicting_execution_needs_original_height_even_when_later_tips_match() -> Result<()> {
    for issue in [DifferentState, DifferentBlock] {
        let (a, b, labs, mut review) = fixture();
        let bad = Some((42, issue));
        for h in [42, 46, 49] {
            let sample = review.sample(&a, Some(&b), &labs, &rpc(h, bad));
            review.observe(100 + h, &a, Some(9), sample);
            assert_eq!(review.status, issue);
            assert_eq!(review.brief()["conflict_height"], 42);
            review = serde_json::from_str(&serde_json::to_string(&review)?)?;
        }
        let outage = review.sample(&a, None, &labs, &rpc(50, None));
        review.observe(251, &a, Some(9), outage);
        assert_eq!(review.status, issue);
        let repaired = review.sample(&a, Some(&b), &labs, &rpc(52, None));
        review.observe(256, &a, Some(9), repaired);
        assert_eq!(review.status, Advancing);
        assert!(review.last_conflict.is_some() && review.conflict.is_none());
        let progress = review.sample(&a, Some(&b), &labs, &rpc(53, None));
        review.observe(261, &a, Some(9), progress);
        assert_eq!(review.status, Verified);
        assert_eq!(
            review.render(false)?["last_conflict"]["expected"]["height"],
            42
        );
    }
    Ok(())
}

#[test]
fn rewritten_witness_cannot_replace_the_expected_checkpoint() -> Result<()> {
    let (local, peer, labs, mut r) = fixture();
    let sample = r.sample(&local, Some(&peer), &labs, &|n, m, args| {
        if n.id == peer.id && m == "getstateroot" && args[0] == 40 {
            return Ok(json!({"index":40,"roothash":"be".repeat(32)}));
        }
        rpc(45, None)(n, m, args)
    });
    r.observe(107, &local, Some(9), sample);
    let c = r.conflict.as_ref().unwrap();
    assert_eq!(c.expected, r.baseline.point);
    assert!(c.observed_on_witness);
    assert!(r.render(false)?["summary"]
        .as_str()
        .unwrap()
        .contains("见证区块"));
    Ok(())
}

#[test]
fn both_clients_rewriting_an_old_height_cannot_erase_the_saved_checkpoint() {
    let (a, b, labs, mut review) = fixture();
    let ordinary = rpc(45, None);
    let altered = |node: &NodeConfig, m: &str, args: Value| {
        if m == "getstateroot" && args[0] == 40 {
            return Ok(json!({"index":40,"roothash":"ed".repeat(32)}));
        }
        ordinary(node, m, args)
    };
    for t in [105, 120, 130] {
        let result = review.sample(&a, Some(&b), &labs, &altered);
        review.observe(t, &a, Some(9), result);
        assert_eq!(review.status, DifferentState);
        assert_eq!(review.brief()["conflict_height"], 40);
    }
}

#[test]
fn restart_version_and_process_must_stay_stable_across_two_advances() {
    let (mut a, b, labs, mut r) = fixture();
    for (now, h, pid, seq, status) in [
        (105, 41, 1, 9, Advancing),
        (110, 41, 1, 9, Advancing),
        (115, 42, 2, 9, Advancing),
        (120, 43, 2, 10, Advancing),
        (125, 44, 2, 10, Verified),
    ] {
        a.pid = Some(pid);
        let result = r.sample(&a, Some(&b), &labs, &rpc(h, None));
        r.observe(now, &a, Some(seq), result);
        assert_eq!(r.status, status);
    }
    assert!(r.summary().contains("后续运行包"));
}

#[test]
fn missing_evidence_stays_pending_then_alerts_and_network_errors_alert_immediately() {
    for status in [
        Stalled,
        RpcUnavailable,
        WitnessUnavailable,
        Stopped,
        Behind,
        MissingRoot,
        WrongNetwork,
    ] {
        let (mut a, b, labs, mut r) = fixture();
        for t in [105, 190, 210] {
            let reading = match status {
                RpcUnavailable => {
                    r.sample(&a, Some(&b), &labs, &|_, _, _| anyhow::bail!("offline"))
                }
                Stopped => {
                    a.status = NodeStatus::Stopped;
                    r.sample(&a, Some(&b), &labs, &rpc(41, None))
                }
                WitnessUnavailable => r.sample(&a, None, &labs, &rpc(41, None)),
                Behind => r.sample(&a, Some(&b), &labs, &rpc(39, None)),
                MissingRoot => r.sample(&a, Some(&b), &labs, &rpc(41, Some((40, MissingRoot)))),
                WrongNetwork => r.sample(&a, Some(&b), &labs, &rpc(41, Some((0, WrongNetwork)))),
                _ => r.sample(&a, Some(&b), &labs, &rpc(40, None)),
            };
            r.observe(t, &a, Some(9), reading);
            assert_eq!(
                r.status,
                if t < 190 && status != WrongNetwork {
                    Pending
                } else {
                    status
                }
            );
            assert!(r.pending())
        }
    }
}

#[test]
fn evm_checkpoint_pins_the_requested_height_and_execution_root() {
    let mut a = node("local", 12300);
    a.node_type = NodeType::NeoXReth;
    let labs = Labs::new();
    let evm = |tip: u64, wrong: bool| {
        move |_: &NodeConfig, m: &str, args: Value| {
            Ok(match m {
                "eth_chainId" => json!("0x42"),
                "eth_blockNumber" => json!(format!("0x{tip:x}")),
                "eth_getBlockByNumber" => json!({"number":args[0],"hash":"ab".repeat(32),
                "stateRoot":if wrong&&args[0]=="0x28"{"cd".repeat(32)}else{"ef".repeat(32)}}),
                _ => anyhow::bail!("Unexpected call"),
            })
        }
    };
    let original = baseline(&a, None, &labs, &evm(40, false)).unwrap();
    let mut r = Review::new(1, original, 100);
    let result = r.sample(&a, None, &labs, &evm(41, true));
    r.observe(103, &a, Some(1), result);
    assert_eq!(r.status, DifferentState);
    assert_eq!(r.brief()["witness_required"], false);
}

#[test]
fn unavailable_root_or_disagreement_prevents_stopping_the_old_runtime() {
    let (a, b, labs, _) = fixture();
    for status in [MissingRoot, DifferentBlock, DifferentState] {
        assert_eq!(
            baseline(&a, Some(&b), &labs, &rpc(40, Some((40, status))))
                .unwrap_err()
                .0,
            status
        );
    }
}
#[test]
fn review_survives_reopen_and_serializes_only_its_network() -> Result<()> {
    use crate::{
        core::runtime_change::Plan,
        events::EventKind,
        runtime::{RuntimeInstallation, RuntimePlatform},
        types::NewNode,
    };
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("workspace.db");
    let repo = Repository::open(&path)?;
    let add = |id: &str, port, network| {
        repo.create_node(NewNode {
            name: id.into(),
            node_type: NodeType::NeoGo,
            network,
            binary_path: "old".into(),
            args: vec![],
            runtime_version: "0.121.0".into(),
            storage_engine: NodeType::NeoGo.default_storage_engine(),
            rpc_port: port,
            p2p_port: port + 1,
            ws_port: None,
        })
    };
    let subject = add("local", 32000, Network::Private)?;
    let other = add("other", 32002, Network::Private)?;
    let public = add("public", 32004, Network::Mainnet)?;
    let binary_path = dir.path().join("new");
    std::fs::write(&binary_path, b"fixture")?;
    let package = RuntimeInstallation {
        package_id: "go-v2".into(),
        label: "go".into(),
        node_type: NodeType::NeoGo,
        version: "0.122.0".into(),
        binary_path,
        bytes: 7,
        sha256: crate::snapshots::sha256_bytes(b"fixture"),
        signature_verified: false,
        signer_public_key: None,
        platform: RuntimePlatform::current(),
        installed_at_unix: 1,
    };
    repo.upsert_runtime_installation(&package)?;
    let mut live = subject.clone();
    live.status = NodeStatus::Running;
    live.pid = Some(17);
    let anchor = baseline(&live, None, &Labs::new(), &rpc(40, None)).unwrap();
    let waiting = Plan::for_operation(&repo, &other, &package, "scheduled")?;
    Plan::for_operation(&repo, &subject, &package, "scheduled")?.apply_checked(
        &repo,
        || Ok(()),
        Some(&anchor),
    )?;
    let repo = Repository::open(&path)?;
    let first = repo.upgrade_review(&subject.id)?.unwrap();
    assert_eq!(first.status, Pending);
    assert!(waiting.apply(&repo).is_err());
    assert_eq!(
        report(&repo, &other, false)?["network_hold"]["node_id"],
        subject.id
    );
    let held = report(&repo, &other, true)?;
    assert!(held["network_hold"].is_null());
    assert!(!held["summary"].as_str().unwrap().contains(&subject.id));
    assert!(repo.allow_upgrade(&public).is_ok());
    let now = first.started_at;
    let change = inspect(&repo, &subject.id, &first, now + 95)?.unwrap().1;
    assert_eq!(change.status, Stopped);
    assert!(inspect(&repo, &subject.id, &change, now + 101)?.is_none());
    let events = repo.list_recent_events(30)?;
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == EventKind::RuntimeUpgradeReview
                && e.severity == EventSeverity::Critical)
            .count(),
        1
    );
    assert!(inspect(&repo, &subject.id, &first, now + 120)?.is_none());
    repo.update_node_status(&subject.id, NodeStatus::Running, Some(67))?;
    let node = repo.node_by_name_or_id(&subject.id)?;
    let mut prior = repo.upgrade_review(&node.id)?.unwrap();
    for i in 1..=2 {
        let mut next = prior.clone();
        next.observe(
            now + 130 + i * 5,
            &node,
            Some(first.sequence),
            prior.sample(&node, None, &Labs::new(), &rpc(40 + i, None)),
        );
        if i == 2 {
            repo.update_node_status(&node.id, NodeStatus::Running, Some(68))?;
            assert!(!repo.publish_upgrade_review(
                &node,
                None,
                &prior,
                &next,
                Some(first.sequence)
            )?);
            assert!(repo.allow_upgrade(&other).is_err());
            repo.update_node_status(&node.id, NodeStatus::Running, Some(67))?;
        }
        assert!(repo.publish_upgrade_review(&node, None, &prior, &next, Some(first.sequence))?);
        prior = next;
    }
    assert_eq!(prior.status, Verified);
    assert!(repo.pending_upgrades()?.is_empty());
    assert!(repo.allow_upgrade(&other).is_ok());
    Ok(())
}
#[test]
fn a_transient_root_split_between_samples_cannot_hide_behind_a_matching_head() {
    let (a, b, labs, mut r) = fixture();
    let fork = r.sample(&a, Some(&b), &labs, &rpc(45, Some((43, DifferentState))));
    r.observe(110, &a, Some(9), fork);
    assert_eq!(r.status, DifferentState);
    assert_eq!(r.brief()["conflict_height"], 43);
    // An earlier newly observed difference must not erase the need to
    // recheck height 43, even if both RPC tips then fall below it.
    let earlier = r.sample(&a, Some(&b), &labs, &rpc(46, Some((41, DifferentBlock))));
    r.observe(120, &a, Some(9), earlier);
    let low = r.sample(&a, Some(&b), &labs, &rpc(42, None));
    r.observe(125, &a, Some(9), low);
    assert!(r.conflict.is_some());
    let pinned = r.sample(&a, Some(&b), &labs, &rpc(48, Some((43, DifferentState))));
    r.observe(130, &a, Some(9), pinned);
    assert_eq!(r.status, DifferentState);
    assert_eq!(r.brief()["conflict_height"], 43);
}

#[test]
fn a_large_gap_is_drained_in_order_without_faking_tip_progress() {
    let (a, b, labs, mut r) = fixture();
    let head = 40 + 2 * MAX_BLOCKS + 1;
    for (at, h, through, s) in [
        (105, head, 40 + MAX_BLOCKS, CatchingUp),
        (110, head, head - 1, CatchingUp),
        (115, head, head, Advancing),
        (120, head, head, Advancing),
        (125, head + 1, head + 1, Verified),
    ] {
        let sample = r.sample(&a, Some(&b), &labs, &rpc(h, None));
        r.observe(at, &a, Some(9), sample);
        assert_eq!(r.status, s);
        assert_eq!(r.progress.as_ref().unwrap().height, through);
    }
}

#[test]
fn process_or_binding_changes_recheck_the_entire_observation_period() {
    for (pid, version) in [(1, 9), (12001, 10)] {
        let (mut a, b, labs, mut r) = fixture();
        let sample = r.assess(&a, Some(&b), Some(9), &labs, &rpc(47, None));
        r.observe(105, &a, Some(9), sample);
        assert_eq!(r.status, Advancing);
        a.pid = Some(pid);
        let sample = r.assess(
            &a,
            Some(&b),
            Some(version),
            &labs,
            &rpc(48, Some((43, DifferentState))),
        );
        r.observe(110, &a, Some(version), sample);
        assert_eq!(r.status, DifferentState);
        assert_eq!(r.required_through, 47);
        assert_eq!(r.brief()["conflict_height"], 43);
    }
    let (a, b, labs, mut r) = fixture();
    let sample = r.assess(&a, Some(&b), None, &labs, &rpc(47, None));
    r.observe(105, &a, None, sample);
    assert_eq!(r.status, BindingChanged);
    assert!(r.pending());
}

#[test]
fn replacing_a_lost_witness_requires_the_original_evidence_and_restarts_coverage() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("review.db");
    let repo = Repository::open(&path)?;
    let add = |name: &str, port, network| -> Result<NodeConfig> {
        let n = repo.create_node(crate::types::NewNode {
            name: name.into(),
            node_type: NodeType::NeoGo,
            network,
            binary_path: "test".into(),
            args: vec![],
            runtime_version: "0.122.0".into(),
            storage_engine: NodeType::NeoGo.default_storage_engine(),
            rpc_port: port,
            p2p_port: port + 1,
            ws_port: None,
        })?;
        repo.update_node_status(&n.id, NodeStatus::Running, Some(u32::from(port)))?;
        repo.node_by_name_or_id(&n.id)
    };
    let local = add("local", 34160, Network::Private)?;
    let first = add("original", 34162, Network::Private)?;
    let other = add("replacement", 34164, Network::Private)?;
    let wrong = add("testnet", 34166, Network::Testnet)?;
    let labs = Labs::new();
    let anchor = baseline(&local, Some(&first), &labs, &rpc(40, None)).unwrap();
    let mut r = Review::new(7, anchor, 100);
    let result = r.assess(&local, Some(&first), Some(7), &labs, &rpc(46, None));
    r.observe(110, &local, Some(7), result);
    assert_eq!(r.status, Advancing);
    let db = rusqlite::Connection::open(&path)?;
    db.execute(
        "INSERT INTO node_upgrade_reviews(node_id,scope,pending,report) VALUES(?1,?2,1,?3)",
        rusqlite::params![local.id, r.baseline.scope, serde_json::to_string(&r)?],
    )?;
    let plan = |id: &str| WitnessChange::prepare(&repo, &local, id);
    assert!(plan(&other.id).is_err());
    repo.update_node_status(&first.id, NodeStatus::Stopped, None)?;
    assert!(plan(&wrong.id).is_err() && plan(&local.id).is_err());
    let proposed = plan(&other.name)?;
    for (h, bad) in [
        (0, WrongNetwork),
        (40, DifferentBlock),
        (46, DifferentState),
    ] {
        assert!(proposed
            .apply_with(&repo, &|_, m, p| rpc(50, Some((h, bad)))(
                &node("local", 31000),
                m,
                p
            ))
            .is_err());
    }
    assert!(proposed.apply_with(&repo, &rpc(45, None)).is_err());
    assert_eq!(repo.upgrade_review(&local.id)?, Some(r.clone()));
    repo.update_node_status(&other.id, NodeStatus::Running, Some(87))?;
    assert!(proposed.apply_with(&repo, &rpc(50, None)).is_err());
    let fresh = plan(&other.id)?;
    fresh.apply_with(&repo, &rpc(50, None))?;
    assert!(fresh.apply_with(&repo, &rpc(50, None)).is_err());
    let mut next = repo.upgrade_review(&local.id)?.unwrap();
    assert_eq!(next.render(false)?["active_witness"], other.id);
    assert_eq!(next.baseline.witness.as_deref(), Some(first.id.as_str()));
    assert!(next.progress.is_none() && next.pending());
    assert_eq!(next.required_through, 46);
    assert!(repo.allow_upgrade(&local).is_err());
    assert_eq!(
        next.assess(&local, Some(&first), Some(7), &labs, &rpc(50, None))
            .unwrap_err()
            .0,
        WitnessUnavailable
    );
    let fail = next
        .assess(&local, Some(&other), Some(7), &labs, &|n, m, p| {
            if n.id == local.id {
                rpc(50, Some((43, DifferentState)))(&node("local", 31000), m, p)
            } else {
                rpc(50, None)(n, m, p)
            }
        })
        .unwrap_err();
    assert_eq!(fail.0, DifferentState);
    let confined = report(&repo, &local, true)?;
    let text = serde_json::to_string(&confined)?;
    assert!(!text.contains(&first.id) && !text.contains(&other.id));
    assert!(confined["review"]["active_witness"].is_null());
    assert!(confined["review"]["baseline"]["witness"].is_null());
    assert!(confined["review"]["replacement"].is_null());
    Ok(())
}

/// Every string value in a payload, so a leak is caught wherever it hides.
fn strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| strings(x, out)),
        _ => {}
    }
}

#[test]
fn a_confined_review_never_names_its_witness() -> Result<()> {
    let (_, _, _, mut r) = fixture();
    r.replace_witness("replacement")?;
    assert_eq!(r.render(false)?["active_witness"], "replacement");
    let closed = r.render(true)?;
    assert!(closed["active_witness"].is_null());
    assert!(closed["replacement"].is_null());
    assert!(closed["baseline"]["witness"].is_null());
    let mut seen = vec![];
    strings(&closed, &mut seen);
    assert!(seen
        .iter()
        .all(|s| !s.contains("replacement") && !s.contains("other")));
    assert!(closed["summary"]
        .as_str()
        .unwrap()
        .contains("不在本次回答内"));
    Ok(())
}

/// An acceptance that can never pass used to hold its whole network for good:
/// nothing but a verified review released it, and a node whose chain data was
/// left unusable after the switch could never produce one. Abandoning keeps the
/// evidence, ends the hold, and is never reported as a verification.
#[test]
fn an_abandoned_acceptance_releases_the_network_hold_without_claiming_verification() -> Result<()> {
    use crate::events::EventKind;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("abandon.db");
    let repo = Repository::open(&path)?;
    let add = |name: &str, port: u16| -> Result<NodeConfig> {
        let created = repo.create_node(crate::types::NewNode {
            name: name.into(),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: "neo-go".into(),
            args: vec![],
            runtime_version: "0.122.0".into(),
            storage_engine: NodeType::NeoGo.default_storage_engine(),
            rpc_port: port,
            p2p_port: port + 1,
            ws_port: None,
        })?;
        repo.update_node_status(&created.id, NodeStatus::Running, Some(u32::from(port)))?;
        repo.node_by_name_or_id(&created.id)
    };
    let local = add("local", 35160)?;
    let other = add("other", 35162)?;
    let labs = Labs::new();
    let anchor = baseline(&local, Some(&other), &labs, &rpc(40, None)).unwrap();
    let mut r = Review::new(7, anchor, 100);
    let disputed = r.assess(&local, Some(&other), Some(7), &labs, &|n, m, p| {
        if n.id == local.id {
            rpc(46, Some((43, DifferentState)))(&node("local", 31000), m, p)
        } else {
            rpc(46, None)(n, m, p)
        }
    });
    r.observe(110, &local, Some(7), disputed);
    assert_eq!(r.status, DifferentState);
    let db = rusqlite::Connection::open(&path)?;
    db.execute(
        "INSERT INTO node_upgrade_reviews(node_id,scope,pending,report) VALUES(?1,?2,1,?3)",
        rusqlite::params![local.id, r.baseline.scope, serde_json::to_string(&r)?],
    )?;
    assert!(repo.allow_upgrade(&other).is_err());

    let plan = Abandonment::prepare(&repo, &local)?;
    let text = plan.summary();
    assert!(text.contains("放弃不等于核验通过"));
    assert!(text.contains("另外 1 台节点"));
    assert!(text.contains("未锁定版本"));
    plan.apply(&repo)?;

    let saved = repo.upgrade_review(&local.id)?.unwrap();
    assert_eq!(saved.status, Abandoned);
    assert!(!saved.pending());
    assert_eq!(saved.conflict.as_ref().map(|c| c.expected.height), Some(43));
    let summary = saved.summary();
    assert!(summary.contains("验收已放弃") && !summary.contains("验收通过"));
    assert!(repo.pending_upgrades()?.is_empty());
    assert!(repo.allow_upgrade(&other).is_ok());
    assert!(Abandonment::prepare(&repo, &local).is_err());
    assert!(repo
        .list_recent_events(30)?
        .iter()
        .any(|e| e.kind == EventKind::RuntimeUpgradeReview
            && e.severity == EventSeverity::Warning
            && e.message.contains("放弃")));

    // The hold is gone, not the record: the same node may enter a new
    // acceptance through the same statement the scheduler uses.
    let reopened = db.execute(
        "INSERT INTO node_upgrade_reviews(node_id,scope,pending,report) VALUES(?1,?2,1,?3)
         ON CONFLICT(node_id) DO UPDATE SET scope=excluded.scope,pending=1,report=excluded.report WHERE node_upgrade_reviews.pending=0",
        rusqlite::params![local.id, r.baseline.scope, serde_json::to_string(&r)?],
    )?;
    assert_eq!(reopened, 1);
    Ok(())
}
