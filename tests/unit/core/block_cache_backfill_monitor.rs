use super::*;
use crate::types::{Network, NewNode, NodeType, StorageEngine};

/// An unrecoverable failure must not be journalled as "waiting to retry".
///
/// The operator would keep waiting for progress the job can never make, and the
/// one way out — stopping the job and keeping the evidence — was never named.
#[test]
fn an_unrecoverable_failure_tells_the_operator_to_stop_the_job() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("workspace.db");
    let repo = Repository::open(&path)?;
    let node = repo.create_node(NewNode {
        name: "source".into(),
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
    let job = Job {
        magic: crate::config::network_magic(Network::Testnet),
        source_id: node.id.clone(),
        generation: "generation".into(),
        target: 4,
        hash: format!("0x{:064x}", 4),
        id: "permanent".into(),
    };
    // The monitor only records an outcome for a job the workspace still holds,
    // and a job exists only against a bound witness.
    let db = Connection::open(&path)?;
    db.execute(
        "INSERT INTO n3_cache_witnesses(magic,node_id,genesis,generation) VALUES(?1,?2,?3,?4)",
        params![job.magic, node.id, "genesis", job.generation],
    )?;
    let insert = "INSERT INTO n3_cache_backfills(magic,source_id,generation,target,target_hash,job_id) VALUES(?1,?2,?3,?4,?5,?6)";
    db.execute(
        insert,
        params![
            job.magic,
            job.source_id,
            job.generation,
            job.target,
            job.hash,
            job.id
        ],
    )?;

    finish(
        &repo,
        &job,
        &node,
        Err(anyhow::Error::new(Unrecoverable("目标高度尚未缓存。"))),
        &mut |_, _| {},
    )?;
    let permanent = repo
        .list_recent_events(10)?
        .into_iter()
        .find(|e| e.kind == EventKind::BlockCacheReviewed)
        .context("the outcome must be journalled")?;
    assert_eq!(permanent.severity, EventSeverity::Warning);
    assert!(permanent.message.contains("历史补验无法继续"));
    assert!(permanent.message.contains("请先停止补验"));
    assert!(!permanent.message.contains("等待重试"));

    // A failure a later round can clear keeps the retry wording. One magic
    // holds one job, so the finished one makes room for the next.
    assert!(repo.finish_backfill(&job)?);
    let transient = Job {
        id: "transient".into(),
        ..job.clone()
    };
    db.execute(
        insert,
        params![
            transient.magic,
            transient.source_id,
            transient.generation,
            transient.target,
            transient.hash,
            transient.id
        ],
    )?;
    finish(
        &repo,
        &transient,
        &node,
        Err(anyhow::anyhow!("节点未响应。")),
        &mut |_, _| {},
    )?;
    let retried = repo
        .list_recent_events(10)?
        .into_iter()
        .find(|e| e.message.contains("等待重试"))
        .context("a retryable failure keeps its wording")?;
    assert!(retried.message.contains("历史补验暂停"));
    assert!(!retried.message.contains("历史补验无法继续"));
    Ok(())
}

/// The round hangs off one read of the job list. When that read fails no
/// step starts, and it used to say nothing — so a job whose progress had
/// stopped looked exactly like one that was waiting.
#[test]
fn an_unreadable_job_list_stops_the_round_and_says_so_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("workspace.db");
    let repo = Repository::open(&path)?;
    let node = repo.create_node(NewNode {
        name: "source".into(),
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
    let magic = crate::config::network_magic(Network::Testnet);
    // `Repository::connection` is private to the repository module, so the rows
    // are written through the workspace file itself.
    let db = Connection::open(&path)?;
    db.execute(
        "INSERT INTO n3_cache_witnesses(magic,node_id,genesis,generation) VALUES(?1,?2,?3,?4)",
        params![magic, node.id, "genesis", "generation"],
    )?;
    // A target height this build cannot hold: the write lands, the read fails,
    // and every other writer in the workspace keeps working.
    let unreadable =
        "INSERT INTO n3_cache_backfills(magic,source_id,generation,target,target_hash,job_id)
                      VALUES(?1,?2,?3,?4,?5,?6)";
    let readable = "DELETE FROM n3_cache_backfills WHERE magic=?1";
    db.execute(
        unreadable,
        params![
            magic,
            node.id,
            "generation",
            5_000_000_000i64,
            "0x00",
            "permanent"
        ],
    )?;

    let journalled = || -> Result<Vec<_>> {
        repo.list_events(
            crate::events::RuntimeEventFilter::of_kind(EventKind::BackfillJobsUnreadable, 20)
                .at_severity(EventSeverity::Warning),
        )
    };
    let recovered = || -> Result<Vec<_>> {
        repo.list_events(
            crate::events::RuntimeEventFilter::of_kind(EventKind::BackfillJobsUnreadable, 20)
                .at_severity(EventSeverity::Info),
        )
    };

    let nodes = vec![node.clone()];
    let mut monitor = Monitor::default();
    monitor.tick(&repo, &nodes, true, |_, _| {});
    monitor.tick(&repo, &nodes, true, |_, _| {});
    let events = journalled()?;
    assert_eq!(
        events.len(),
        1,
        "a round that keeps failing must say so once, not once an interval: {events:?}"
    );
    assert_eq!(events[0].severity, EventSeverity::Warning);
    assert!(
        events[0].message.contains("started no step"),
        "the entry must say what did not run: {}",
        events[0].message
    );

    // The read recovers, and the journal says the outage ended.
    db.execute(readable, params![magic])?;
    monitor.tick(&repo, &nodes, true, |_, _| {});
    assert_eq!(
        journalled()?.len(),
        1,
        "a recovered read is not a new failure"
    );
    let recoveries = recovered()?;
    assert_eq!(
        recoveries.len(),
        1,
        "a recovered read must be journalled once: {recoveries:?}"
    );
    assert!(
        recoveries[0].message.contains("recheck resumes"),
        "the entry must say what resumes: {}",
        recoveries[0].message
    );
    db.execute(
        unreadable,
        params![
            magic,
            node.id,
            "generation",
            5_000_000_000i64,
            "0x00",
            "permanent"
        ],
    )?;
    monitor.tick(&repo, &nodes, true, |_, _| {});
    assert_eq!(
        journalled()?.len(),
        2,
        "a failure after a recovery is a new failure"
    );
    Ok(())
}
