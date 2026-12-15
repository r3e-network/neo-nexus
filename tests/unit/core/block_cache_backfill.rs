use super::*;

/// A failure the monitor must never describe as "waiting to retry".
///
/// `snapshot` refuses three permanent states: no local block cache at all, no
/// rows for this network, and a target that is not in the cache. Each returns
/// the same error on every later round, so the typed marker is what lets the
/// monitor tell the operator to stop the job instead of promising progress
/// that cannot arrive.
#[test]
fn a_permanent_snapshot_failure_is_typed_as_unrecoverable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;

    let missing = snapshot(&repo, 7, None).expect_err("no local block cache");
    assert!(missing.downcast_ref::<Unrecoverable>().is_some());
    assert_eq!(missing.to_string(), "尚无可补验的本地区块。");

    // An empty cache file is just as permanent: this network has no rows, and
    // no amount of retrying will put the target height there.
    writer(&repo)?;
    let empty = snapshot(&repo, 7, None).expect_err("no rows for this network");
    assert!(empty.downcast_ref::<Unrecoverable>().is_some());
    assert_eq!(empty.to_string(), "该网络暂无缓存。");
    Ok(())
}

#[test]
fn a_backfill_diagnostic_names_the_cache_inspection_failure() -> Result<()> {
    use crate::types::{NewNode, NodeType, StorageEngine};
    let dir = tempfile::tempdir()?;
    let workspace_db = dir.path().join("workspace.db");
    let repo = Repository::open(&workspace_db)?;
    let node = repo.create_node(NewNode {
        name: "backfill source".into(),
        node_type: NodeType::NeoGo,
        network: Network::Testnet,
        binary_path: "neo-go".into(),
        args: vec![],
        runtime_version: "test".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: None,
    })?;
    let connection = rusqlite::Connection::open(&workspace_db)?;
    connection.execute(
        "INSERT INTO n3_cache_witnesses(magic,node_id,genesis,generation) VALUES(?1,?2,?3,?4)",
        rusqlite::params![7u32, &node.id, "0xgenesis", "generation-1"],
    )?;
    connection.execute(
        "INSERT INTO n3_cache_backfills(magic,source_id,generation,target,target_hash,job_id) VALUES(?1,?2,?3,?4,?5,?6)",
        rusqlite::params![7u32, &node.id, "generation-1", 5u32, "0xblock", "job-1"],
    )?;
    drop(connection);
    std::fs::create_dir(dir.path().join("n3-blocks.sqlite3"))?;
    let mut actions = Vec::new();
    let value = diagnostic(&repo, &node, &mut actions)?;
    assert_eq!(value["status"], "unavailable");
    assert!(
        actions
            .iter()
            .any(|action| action.contains("共享区块库路径不是普通文件")),
        "{actions:?}"
    );
    Ok(())
}

#[test]
fn a_refused_backfill_review_names_a_failed_journal_write() -> Result<()> {
    use crate::core::block_cache::admission::Refusal;
    use crate::events::{EventKind, EventSeverity};
    use crate::types::{NewNode, NodeType, StorageEngine};
    let dir = tempfile::tempdir()?;
    let workspace_db = dir.path().join("workspace.db");
    let repo = Repository::open(&workspace_db)?;
    let node = repo.create_node(NewNode {
        name: "backfill review".into(),
        node_type: NodeType::NeoGo,
        network: Network::Testnet,
        binary_path: "neo-go".into(),
        args: vec![],
        runtime_version: "test".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: None,
    })?;
    let tip = Tip {
        magic: 7,
        height: 8,
        genesis: format!("0x{:064x}", 0),
        hash: format!("0x{:064x}", 8),
        bytes: 0,
        transactions: 0,
    };
    let refusal = || anyhow::Error::msg(Refusal::local(&tip, true, true, true));
    let error = record_critical_refusal(&repo, &node, refusal());
    assert!(
        error.downcast_ref::<Refusal>().is_some(),
        "an accepted journal write keeps the typed refusal"
    );
    let events = repo.list_recent_events(10)?;
    assert!(events.iter().any(|event| {
        event.kind == EventKind::BlockCacheReviewed
            && event.severity == EventSeverity::Critical
            && event.node_id.as_deref() == Some(node.id.as_str())
    }));

    rusqlite::Connection::open(&workspace_db)?.execute_batch(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
    )?;
    let original = refusal().to_string();
    let error = record_critical_refusal(&repo, &node, refusal());
    let text = error.to_string();
    assert!(text.contains(&original), "the refusal text stays: {text}");
    assert!(text.contains("审计事件未能记录"), "{text}");
    assert!(text.contains("journal unavailable test"), "{text}");

    rusqlite::Connection::open(&workspace_db)?.execute_batch("DROP TRIGGER refuse_journal")?;
    let plain = record_critical_refusal(&repo, &node, anyhow::anyhow!("ordinary failure"));
    assert_eq!(plain.to_string(), "ordinary failure");
    assert_eq!(
        repo.list_recent_events(20)?
            .iter()
            .filter(|event| event.kind == EventKind::BlockCacheReviewed)
            .count(),
        1,
        "a failure that is not a live-pair refusal writes nothing"
    );
    Ok(())
}
