use super::*;
use crate::types::{NewNode, NodeStatus, NodeType};
use axum::{routing::post, Json, Router};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[test]
fn paired_cache_detects_a_transient_fork_and_rejects_stale_publication() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("cache.db");
    let repo = Repository::open(&path)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let genesis = "0x9d3276785e7306daf59a3f3b9e31912c095598bbfb8a4476b821b0e59be4c57a";
    let magic = crate::config::network_magic(Network::Testnet);
    let mode = Arc::new(AtomicUsize::new(0));
    let make = |name: &str, kind: NodeType, port, mode: Arc<AtomicUsize>| -> Result<NodeConfig> {
        let app=Router::new().route("/",post(move |Json(req):Json<Value>|{
            let h=req["params"][0].as_u64().unwrap_or(0);
            let mode=mode.load(Ordering::SeqCst);
            let val=match req["method"].as_str(){
                Some("getversion")=>json!({"protocol":{"network":magic}}),
                Some("getblockcount")=>json!(6),
                Some("getblockhash") if h==0 && mode!=5=>json!(genesis),
                Some("getblockhash") if h==3 && mode==3=>json!(format!("0x{:064x}",333)),
                Some("getblockhash")=>json!(format!("0x{h:064x}")),
                Some("getstateroot") if mode==2 && h==2=>Value::Null,
                Some("getstateroot")=>json!({"index":if mode==4 && h==2 {8}else{h},"roothash":format!("0x{:064x}",if mode==1 && h==2 {222}else{h})}),
                _=>Value::Null,
            };
            async move{Json(json!({"jsonrpc":"2.0","id":req["id"],"result":val}))}
        }));
        let rpc_port = runtime.block_on(async {
            let sock = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let p = sock.local_addr().unwrap().port();
            tokio::spawn(async move { axum::serve(sock, app).await.unwrap() });
            p
        });
        let n = repo.create_node(NewNode {
            name: name.into(),
            node_type: kind,
            network: Network::Testnet,
            binary_path: "fixture".into(),
            args: vec![],
            runtime_version: "1".into(),
            storage_engine: kind.default_storage_engine(),
            rpc_port,
            p2p_port: port,
            ws_port: None,
        })?;
        repo.update_node_status(&n.id, NodeStatus::Running, None)?;
        repo.node_by_name_or_id(&n.id)
    };
    let a = make("left", NodeType::NeoGo, 24571, Default::default())?;
    let b = make("right", NodeType::NeoRs, 24572, mode.clone())?;
    let db = Connection::open(&path)?;
    db.execute_batch("DROP TRIGGER protect_cache_backfill; DROP TABLE n3_cache_backfills; DROP TRIGGER protect_cache_witness; DROP TRIGGER protect_cache_witness_deletion; DROP TABLE n3_cache_witnesses; PRAGMA user_version=14;")?;
    let repo = Repository::open(&path)?;
    assert!(repo.cache_witness(magic)?.is_none());
    assert!(Change::prepare(&repo, &a, Some(&a.name)).is_err());
    mode.store(5, Ordering::SeqCst);
    assert!(Change::prepare(&repo, &a, Some(&b.name)).is_err());
    mode.store(0, Ordering::SeqCst);
    let old = PolicyChange::prepare(&repo, &b, Some(1))?;
    let change = Change::prepare(&repo, &a, Some(&b.id))?;
    db.execute_batch(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
    )?;
    let journaled = change.apply(&repo, &a)?;
    assert!(
        journaled.contains("journal entry could not be recorded")
            && journaled.contains("journal unavailable test"),
        "a witness change whose audit entry was refused must say so: {journaled}"
    );
    db.execute_batch("DROP TRIGGER refuse_journal")?;
    assert!(old.apply(&repo, &b).is_err());
    assert!(change.apply(&repo, &a).is_err());
    assert!(PolicyChange::prepare(&repo, &b, Some(1)).is_err());
    let binding = repo.cache_witness(magic)?.unwrap();
    db.execute_batch("DROP TRIGGER protect_cache_backfill; DROP TABLE n3_cache_backfills; PRAGMA user_version=15;")?;
    let repo = Repository::open(&path)?;
    assert_eq!(repo.cache_witness(magic)?.as_ref(), Some(&binding));
    db.execute_batch("DROP TABLE n3_cache_conflicts; PRAGMA user_version=16;")?;
    let repo = Repository::open(&path)?;
    repo.require_clear_cache(magic)?;
    assert_eq!(repo.cache_witness(magic)?.as_ref(), Some(&binding));
    let first = super::super::backfill::Job {
        magic,
        source_id: a.id.clone(),
        generation: binding.generation.clone(),
        target: 4,
        hash: format!("0x{:064x}", 4),
        id: "first".into(),
    };
    let replacement = super::super::backfill::Job {
        id: "second".into(),
        ..first.clone()
    };
    repo.start_backfill(&first, &a, &binding, &b)?;
    let repo = Repository::open(&path)?;
    assert_eq!(repo.backfill_job(magic)?.as_ref(), Some(&first));
    assert!(repo.start_backfill(&replacement, &a, &binding, &b).is_err());
    assert!(repo
        .set_cache_witness(magic, &a, Some(&binding), None)
        .is_err());
    assert!(db
        .execute("UPDATE nodes SET rpc_port=0 WHERE id=?1", [&a.id])
        .is_err());
    assert!(repo.mark_backfill(&first, Some("paused"))?);
    let mut actions = vec![];
    let scoped = super::super::backfill::diagnostic(&repo, &a, &mut actions)?;
    assert_eq!(scoped["status"], "unavailable");
    assert_eq!(scoped["last_attempt_failed"], true);
    assert!(!scoped.to_string().contains("paused") && !scoped.to_string().contains(&b.id));
    assert!(super::super::backfill::diagnostic(&repo, &b, &mut actions)?.is_null());
    assert_eq!(actions.len(), 1);
    assert!(!repo.mark_backfill(&first, Some("paused"))?);
    assert!(repo.finish_backfill(&first)?);
    repo.start_backfill(&replacement, &a, &binding, &b)?;
    assert!(!repo.finish_backfill(&first)?);
    assert!(!repo.mark_backfill(&first, Some("stale"))?);
    assert!(repo.backfill_failure(&replacement)?.is_none());
    assert!(repo.finish_backfill(&replacement)?);
    let resolve = || {
        Pair::open(&repo, &a, magic, genesis, repo.cache_witness(magic)?)?
            .context("expected witness")
    };
    let pair = resolve()?;
    let mut batch = (1..=4u32)
        .map(|height| {
            (
                Tip {
                    magic,
                    height,
                    genesis: genesis.into(),
                    hash: format!("0x{height:064x}"),
                    bytes: 1,
                    transactions: 0,
                },
                vec![],
            )
        })
        .collect::<Vec<_>>();
    let check = |m, rows: &[(Tip, Vec<u8>)]| {
        mode.store(m, Ordering::SeqCst);
        pair.admit(&repo, &a, rows)
    };
    assert_eq!(check(0, &batch)?.len(), 4);
    assert!(check(2, &batch).is_err());
    assert!(check(4, &batch).is_err());
    assert!(repo.open_chain_disputes(None)?.is_empty());
    let error = check(1, &batch).unwrap_err();
    let refusal = error.downcast_ref::<Refusal>().unwrap();
    assert_eq!(refusal.evidence["operation"], "N3 block cache admission");
    assert_eq!(refusal.evidence["cross_client"], true);
    assert_eq!(refusal.evidence["from"], 1);
    assert_eq!(refusal.evidence["through"], 4);
    assert_eq!(refusal.evidence["state_mismatches"], 1);
    assert_eq!(refusal.evidence["first_observed"], 2);
    let payload = refusal.evidence.to_string();
    assert!(!payload.contains(&a.id) && !payload.contains(&b.id) && !payload.contains("node_id"));
    assert!(check(1, &batch).is_err());
    let issue = repo.open_chain_disputes(Some(&a.id))?.remove(0);
    assert_eq!((issue.height, issue.through), (2, 2));
    assert_eq!(issue.first_evidence.unwrap()["origin"], "cache_admission");
    assert_eq!(
        repo.list_recent_events(40)?
            .iter()
            .filter(|e| e.kind == EventKind::ChainComparisonChanged)
            .count(),
        1
    );
    assert!(check(3, &batch).is_err());
    let issue = repo.open_chain_disputes(Some(&b.id))?.remove(0);
    assert_eq!((issue.height, issue.through), (2, 3));
    assert_eq!(issue.first_evidence.unwrap()["height"], 2);
    batch[1].0.hash = format!("0x{:064x}", 900);
    let error = check(0, &batch).unwrap_err();
    let issue = error.downcast_ref::<Refusal>().unwrap();
    assert_eq!(issue.evidence["local_conflict"], "block_hash");
    assert_eq!(issue.evidence["live_pair_agrees"], true);
    assert_eq!(issue.evidence["first_observed"], 2);
    assert!(!repo.open_chain_disputes(None)?.is_empty());
    crate::core::chain_comparison::run_audit_pass(&repo, &a, &b)?;
    assert!(repo.open_chain_disputes(None)?.is_empty());
    let publish =
        || repo.publish_cache_batch(magic, &a, Some((&pair.config, &b)), None, |_| Ok(()));
    publish()?;
    repo.update_node_status(&b.id, NodeStatus::Stopped, None)?;
    assert!(resolve().is_err());
    assert!(publish().is_err());
    assert!(repo.delete_node(&b.id).is_err());
    assert!(db
        .execute("UPDATE nodes SET rpc_port=0 WHERE id=?1", [&b.id])
        .is_err());
    repo.update_node_status(&b.id, NodeStatus::Running, None)?;
    Change::prepare(&repo, &a, None)?.apply(&repo, &a)?;
    Change::prepare(&repo, &a, Some(&b.id))?.apply(&repo, &a)?;
    assert!(publish().is_err());
    assert!(repo
        .publish_cache_batch(magic, &a, None, None, |_| Ok(()))
        .is_err());
    assert!(!super::super::path(&repo)?.exists());
    Ok(())
}
