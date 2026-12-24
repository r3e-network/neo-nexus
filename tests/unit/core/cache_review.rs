use super::*;
use crate::types::{NewNode, NodeType, StorageEngine};

fn prior() -> Review {
    Review {
        node_id: "test".into(),
        magic: 7,
        revision: 1,
        genesis: "genesis".into(),
        client: "neo-go".into(),
        version: "test".into(),
        checked_at_unix: 1,
        live_height: 40,
        cache_height: 40,
        sampled: vec![1, 40],
        independent_matches: 2,
        self_matches: 0,
        hash_only: 0,
        next_height: 0,
        issues: Vec::new(),
        corroboration: None,
    }
}

fn problem(h: u32) -> Issue {
    Issue {
        height: h,
        problem: Problem::DifferentState,
        requires_root: true,
        source: None,
        expected_hash: None,
        actual_hash: None,
        expected_root: None,
        actual_root: None,
        rechecked_root: None,
    }
}

#[test]
fn rotates_older_boundaries_without_skipping_held_heights_or_the_tip() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE n3_checkpoints(magic INTEGER,height INTEGER);")?;
    for h in 1..=40 {
        db.execute("INSERT INTO n3_checkpoints VALUES(7,?1)", [h])?;
    }
    let mut saved = prior();
    saved.issues.push(problem(17));
    let mut seen = BTreeSet::new();
    for _ in 0..10 {
        let (sampled, next) = schedule(&db, 7, 40, 40, Some(&saved))?;
        assert!(sampled.contains(&17) && sampled.contains(&40) && sampled.len() <= 8);
        saved.next_height = next;
        seen.extend(sampled);
    }
    assert_eq!(seen, (1..=40).collect::<BTreeSet<_>>());
    let (regressed, _) = schedule(&db, 7, 4, 40, Some(&saved))?;
    assert!(regressed.contains(&17) && regressed.contains(&4));
    let (missing, _) = schedule(&db, 7, 41, 41, None)?;
    assert!(missing.contains(&41));
    Ok(())
}

#[test]
fn scheduled_cache_checks_pin_the_registered_magic_until_publication() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("test.db");
    let repo = Repository::open(&path)?;
    let db = Connection::open(&path)?;
    let add = |name: &str, rpc_port: u16| {
        repo.create_node(NewNode {
            name: name.into(),
            network: Network::Private,
            node_type: NodeType::NeoGo,
            binary_path: "/opt/neo-go".into(),
            args: vec![],
            runtime_version: "test".into(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port,
            p2p_port: rpc_port + 1,
            ws_port: None,
        })
    };
    let node = add("fixture", 20332)?;
    let other = add("other", 20334)?;
    // All checks here are local. No RPC is attempted without a matching tip.
    assert!(scheduled_tip(&repo, &node)?.is_none());
    db.execute(
        "INSERT INTO lab_members (node_id, magic, position, profile) VALUES (?1, 7, 0, '{}')",
        [&node.id],
    )?;
    assert!(scheduled_tip(&repo, &node)?.is_none());
    let cache = writer(&repo)?;
    cache.execute(
        "INSERT INTO n3_blocks VALUES(7,0,'genesis',X'', '',0,0)",
        [],
    )?;
    let tip = scheduled_tip(&repo, &node)?.unwrap();
    assert_eq!((tip.magic, tip.height), (7, 0));
    let mut held = prior();
    held.node_id = node.id.clone();
    held.issues.push(problem(9));
    repo.save_cache_review(&node, &held)?;
    let mut next = prior();
    next.node_id = node.id.clone();
    next.revision = 2;
    db.execute("UPDATE lab_members SET magic=8", [])?;
    assert!(scheduled_tip(&repo, &node)?.is_none());
    assert!(repo.save_cache_review(&node, &next).is_err());
    assert!(repo.cache_review(&node.id, 8)?.is_none());
    db.execute("UPDATE lab_members SET magic=-1", [])?;
    assert!(scheduled_tip(&repo, &node).is_err());
    assert!(repo.save_cache_review(&node, &next).is_err());
    db.execute("DELETE FROM lab_members", [])?;
    assert!(scheduled_tip(&repo, &node)?.is_none());
    assert!(repo.save_cache_review(&node, &next).is_err());
    assert_eq!(repo.cache_review(&node.id, 7)?.unwrap().revision, 1);
    db.execute(
        "INSERT INTO lab_members (node_id, magic, position, profile) VALUES (?1, 7, 0, '{}')",
        [&node.id],
    )?;
    repo.save_cache_review(&node, &next)?;
    assert_eq!(repo.cache_review(&node.id, 7)?.unwrap().revision, 2);

    // A different member's broken record cannot disable this independent
    // review. The complete manual inventory remains strict.
    db.execute(
        "INSERT INTO lab_members (node_id, magic, position, profile) VALUES (?1, -1, 0, '{}')",
        [&other.id],
    )?;
    assert_eq!(scheduled_tip(&repo, &node)?, Some(tip));
    assert!(scheduled_tip(&repo, &other).is_err());
    assert!(status(&repo, &node).is_err());
    let mut public = node;
    public.network = Network::Testnet;
    assert!(scheduled_tip(&repo, &public)?.is_none());
    cache.execute(
        "INSERT INTO n3_blocks VALUES(?1,0,'other',X'', '',0,0)",
        [crate::config::network_magic(public.network)],
    )?;
    assert!(scheduled_tip(&repo, &public).is_err());
    Ok(())
}

#[test]
fn stale_pass_cannot_clear_an_incident_or_follow_a_deleted_node() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("test.db"))?;
    let node = repo.create_node(NewNode {
        name: "test".into(),
        network: Network::Testnet,
        node_type: NodeType::NeoGo,
        binary_path: "/opt/neo-go".into(),
        args: vec![],
        runtime_version: "test".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: None,
    })?;
    let mut good = prior();
    good.node_id = node.id.clone();
    assert!(good.verified());
    repo.save_cache_review(&node, &good)?;
    good.revision = 2;
    let mut bad = prior();
    bad.node_id = node.id.clone();
    bad.revision = 2;
    bad.issues.push(problem(23));
    assert_eq!(bad.severity(), EventSeverity::Critical);
    repo.save_cache_review(&node, &bad)?;
    assert!(repo.save_cache_review(&node, &good).is_err());
    let stored = repo.cache_review(&node.id, 7)?.unwrap();
    assert!(stored.require_clear("genesis").is_err());
    assert!(!stored.verified());
    assert!(repo.cache_review(&node.id, 8)?.is_none());
    repo.delete_node(&node.id)?;
    assert!(repo.cache_review(&node.id, 7)?.is_none());
    good.revision = 3;
    assert!(repo.save_cache_review(&node, &good).is_err());
    Ok(())
}

#[test]
fn hash_only_and_same_source_cannot_claim_independent_verification() {
    let mut report = prior();
    report.self_matches = 1;
    assert!(!report.verified());
    report.self_matches = 0;
    report.hash_only = 1;
    assert_eq!(report.severity(), EventSeverity::Warning);
    assert!(!report.verified());
    assert!(report.require_clear("another genesis").is_err());
}

#[test]
fn review_visits_missing_supplements_and_continues_into_sparse_tail() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("review.db"))?;
    let db = writer(&repo)?;
    db.execute_batch("INSERT INTO n3_recheck_heads VALUES(7,15,'last');
        INSERT INTO n3_rechecks VALUES(7,15,'last','root','digest',0,'a','neo-go','1','b','neo-rs','2');
        INSERT INTO n3_checkpoints VALUES(7,30,'hash','root','a','neo-go','1');")?;
    let mut saved = prior();
    let mut seen = BTreeSet::new();
    for _ in 0..3 {
        let (sampled, next) = schedule(&db, 7, 40, 40, Some(&saved))?;
        assert!(sampled.len() <= LIMIT && sampled.contains(&40));
        seen.extend(sampled);
        saved.next_height = next;
    }
    assert_eq!(seen, (1..=15).chain([30, 40]).collect::<BTreeSet<_>>());
    Ok(())
}
/// The peer that would corroborate an issue is chosen from the lab membership
/// and the fleet. Folding a failed read into "no peer" saved a review with no
/// corroboration, which reads as if every other live node had been considered
/// and none could help. The pass now fails with the read named instead.
#[test]
fn an_unreadable_lab_membership_fails_the_corroboration_instead_of_omitting_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("test.db");
    let repo = Repository::open(&db_path)?;
    let node = repo.create_node(NewNode {
        name: "test".into(),
        network: Network::Testnet,
        node_type: NodeType::NeoGo,
        binary_path: "/opt/neo-go".into(),
        args: vec![],
        runtime_version: "test".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: None,
    })?;
    let mut report = prior();
    report.node_id = node.id.clone();
    report.issues.push(problem(23));
    assert!(
        corroboration::gather(&repo, &node, &report)?.is_none(),
        "a readable lab table and no other node is no corroboration at all"
    );
    let connection = rusqlite::Connection::open(&db_path)?;
    connection.execute(
        "INSERT INTO lab_members (node_id, magic, position, profile, wallet_digest)
         VALUES (?1, 5000000000, 0, 'not-json', NULL)",
        rusqlite::params![node.id],
    )?;
    let error = corroboration::gather(&repo, &node, &report)
        .expect_err("an unreadable lab membership must fail the corroboration");
    assert!(
        error
            .to_string()
            .contains("failed to read the private lab membership for corroboration"),
        "the failure names the read: {error:#}"
    );
    Ok(())
}
