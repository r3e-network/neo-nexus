use std::path::PathBuf;

use crate::{
    observe::{Evidence, NodeSample, NotSampled, Observation},
    repository::Repository,
    types::{Network, NewNode, NodeType, StorageEngine},
};

fn workspace() -> (tempfile::TempDir, Repository) {
    let dir = tempfile::tempdir().unwrap();
    let repository = Repository::open(dir.path().join("n.db")).unwrap();
    (dir, repository)
}

fn node(repository: &Repository, name: &str, rpc_port: u16) -> String {
    repository
        .create_node(NewNode {
            name: name.to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: PathBuf::from("/opt/neo/neo-go"),
            args: Vec::new(),
            runtime_version: "0.122".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port,
            p2p_port: rpc_port + 1,
            ws_port: None,
        })
        .unwrap()
        .id
}

/// A round that answered, with a deliberate mix: one value present, one value
/// present *and zero*, and one value never read.
fn answered(node_id: &str, at: u64, height: u64) -> NodeSample {
    let evidence = |field: &'static str, value: String| {
        Evidence::recorded("getblockcount", field, value, "http://127.0.0.1:30332", at)
    };
    let mut sample = NodeSample::unreachable(
        node_id,
        at,
        "http://127.0.0.1:30332",
        NotSampled::CallFailed {
            method: "getblockcount",
            detail: "connection refused".to_string(),
        },
    );
    sample.head_ok = true;
    sample.head_latency_ms = Some(0);
    sample.block_height = Observation::Known(height, evidence("block_height", height.to_string()));
    sample.peers_connected = Observation::Known(0, evidence("peers_connected", "0".to_string()));
    sample
}

/// The reason this table exists. The console it replaces printed `0` where it
/// had no number, and an operator cannot tell a node with no peers — which is
/// an incident — from a client that was never asked for its peer count.
///
/// Zero has to survive as zero and absence has to survive as absence across a
/// write and a read, or the type that makes that distinction in memory is
/// undone the moment anything is saved.
#[test]
fn a_zero_stays_a_zero_and_an_absence_stays_an_absence() {
    let (_dir, repository) = workspace();
    let id = node(&repository, "rpc-1", 30332);

    repository
        .record_node_sample(&answered(&id, 1_770_000_000, 8_421))
        .unwrap();
    let stored = repository.latest_node_sample(&id).unwrap().unwrap();

    assert_eq!(stored.peers_connected.value().copied(), Some(0));
    assert_eq!(stored.block_height.value().copied(), Some(8_421));

    // The mempool was never read this round, and must not read as an empty one.
    assert!(!stored.mempool_verified.is_known());
    assert_ne!(
        stored.mempool_verified.render(|depth| depth.to_string()),
        "0"
    );

    // A latency that was measured as zero is not a latency that was not
    // measured; `Option<u32>` carries that and the column must preserve it.
    assert_eq!(stored.head_latency_ms, Some(0));
}

/// Which absence it is survives too, reconstructed from the row rather than
/// guessed. After a restart there is no live round, so the stored row is the
/// whole of what an operator has: a node with no RPC port must not read the
/// same as a node that is down.
#[test]
fn the_three_kinds_of_absence_read_back_as_three_different_sentences() {
    let (_dir, repository) = workspace();
    let disabled = node(&repository, "no-rpc", 0);
    let down = node(&repository, "down", 30432);
    let partial = node(&repository, "partial", 30532);

    repository
        .record_node_sample(&NodeSample::not_observable(&disabled, 1_770_000_000))
        .unwrap();
    repository
        .record_node_sample(&NodeSample::unreachable(
            &down,
            1_770_000_000,
            "http://127.0.0.1:30432",
            NotSampled::CallFailed {
                method: "getblockcount",
                detail: "connection refused".to_string(),
            },
        ))
        .unwrap();
    repository
        .record_node_sample(&answered(&partial, 1_770_000_000, 12))
        .unwrap();

    let read = |id: &str| {
        repository
            .latest_node_sample(id)
            .unwrap()
            .unwrap()
            .mempool_verified
            .render(|depth| depth.to_string())
    };

    let sentences = [read(&disabled), read(&down), read(&partial)];
    assert!(sentences[0].contains("RPC is disabled"));
    assert!(sentences[1].contains("did not answer"));
    assert!(sentences[2].contains("not recorded"));

    for sentence in &sentences {
        assert!(
            sentence.parse::<u64>().is_err(),
            "{sentence} must not read as a measurement"
        );
    }
    assert_eq!(
        sentences
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        3,
        "each kind of absence must be distinguishable: {sentences:?}"
    );
}

/// Derivations walk backwards from the head — "has the height moved in the last
/// five minutes" — so the newest round has to come first without the caller
/// sorting anything.
#[test]
fn rounds_come_back_newest_first() {
    let (_dir, repository) = workspace();
    let id = node(&repository, "rpc-1", 30332);

    for (at, height) in [(1_770_000_030, 3), (1_770_000_000, 1), (1_770_000_015, 2)] {
        repository
            .record_node_sample(&answered(&id, at, height))
            .unwrap();
    }

    let heights: Vec<u64> = repository
        .recent_node_samples(&id, 10)
        .unwrap()
        .iter()
        .filter_map(|sample| sample.block_height.value().copied())
        .collect();
    assert_eq!(heights, vec![3, 2, 1]);
}

#[test]
fn schema_26_preserves_previous_samples_on_upgrade_and_backup_reopen() {
    let (dir, repo) = workspace();
    let id = node(&repo, "rpc-upgrade", 30332);
    let path = dir.path().join("n.db");
    let backup = dir.path().join("backup-26.db");
    drop(repo);
    let db = rusqlite::Connection::open(&path).unwrap();
    if db
        .prepare("SELECT sparse_failures FROM node_samples")
        .is_ok()
    {
        db.execute_batch("ALTER TABLE node_samples DROP COLUMN sparse_failures")
            .unwrap();
    }
    db.execute_batch("PRAGMA user_version=26").unwrap();
    db.execute("INSERT INTO node_samples (node_id,sampled_at_unix,endpoint,head_ok,block_height,observed_magic,peers_connected)
      VALUES (?1,100,'http://127.0.0.1:30332',1,1,42,0), (?1,101,'http://127.0.0.1:30332',1,2,NULL,NULL)",
      [&id]).unwrap();
    drop(db);
    // This is a closed, disposable workspace. Both copies must migrate independently.
    std::fs::copy(&path, &backup).unwrap();
    for database in [&path, &backup] {
        for _ in 0..2 {
            let repo = Repository::open(database).unwrap();
            let db = rusqlite::Connection::open(database).unwrap();
            let version: u32 = db
                .pragma_query_value(None, "user_version", |r| r.get(0))
                .unwrap();
            assert!(version >= 27);
            assert_eq!(version, crate::repository::supported_schema_version());
            let failures: i64 = db
                .query_row("SELECT SUM(sparse_failures) FROM node_samples", [], |row| {
                    row.get(0)
                })
                .unwrap();
            assert_eq!(failures, 0);
            let history = repo.recent_node_samples(&id, 3).unwrap();
            assert_eq!(history.len(), 2);
            assert!(matches!(
                history[0].observed_magic,
                Observation::Unknown(NotSampled::NotRecorded)
            ));
            assert_eq!(crate::observe::latest_identity(&history), Some((42, 100)));
            assert_eq!(history[1].peers_connected.value(), Some(&0));
            let integrity =
                crate::workspace_integrity::WorkspaceIntegrityChecker::check(database, "test")
                    .unwrap();
            assert!(integrity
                .required_tables
                .iter()
                .all(|t| t.present && t.missing_columns.is_empty()));
            assert!(integrity.required_indexes.iter().all(|i| i.present));
        }
    }
}

#[test]
fn sparse_failures_survive_storage_without_reviving_old_zeroes_or_error_text() {
    use crate::observe::{derive, ReferenceHead};
    let (dir, repo) = workspace();
    let id = node(&repo, "rpc-sparse", 30332);
    let base = |at| {
        let mut sample =
            NodeSample::unreachable(&id, at, "http://127.0.0.1:30332", NotSampled::NeverSampled);
        sample.head_ok = true;
        sample.block_height = Observation::Known(
            at,
            Evidence::recorded("getblockcount", "result", at.to_string(), "", at),
        );
        sample
    };
    let value = |v: u64| {
        Observation::Known(
            v,
            Evidence::recorded("fixture", "value", v.to_string(), "", 100),
        )
    };
    let mut prior = base(100);
    prior.observed_magic = value(42);
    prior.ms_per_block = value(15000);
    prior.mempool_capacity = value(10);
    prior.mempool_verified = value(2);
    prior.mempool_unverified = value(1);
    prior.head_block_time_unix = value(97);
    prior.peers_connected = value(0).map(|v| v as u32);
    let failed = NotSampled::CallFailed {
        method: "fixture",
        detail: "never-store-this-failure".into(),
    };
    for (case, reason) in [failed, NotSampled::MethodUnsupported { method: "fixture" }]
        .into_iter()
        .enumerate()
    {
        for field in 0..7 {
            let at = 110 + case as u64 * 100 + field * 4;
            let mut fresh = prior.clone();
            fresh.sampled_at_unix = at;
            let mut error = base(at + 1);
            let unknown = Observation::Unknown(reason.clone());
            match field {
                0 => error.observed_magic = unknown,
                1 => error.ms_per_block = unknown,
                2 => error.mempool_capacity = unknown,
                3 => error.mempool_verified = unknown,
                4 => error.mempool_unverified = unknown,
                5 => error.head_block_time_unix = unknown,
                _ => error.peers_connected = Observation::Unknown(reason.clone()),
            }
            let rows = [base(at + 2), error, fresh];
            for row in rows.iter().rev() {
                repo.record_node_sample(row).unwrap();
            }
            let stored = repo.recent_node_samples(&id, 3).unwrap();
            let expected = derive(&rows, &ReferenceHead::SelfOnly, at + 2);
            let observed = derive(&stored, &ReferenceHead::SelfOnly, at + 2);
            assert_eq!(observed, expected, "{case} {field}");
            assert_eq!(
                observed.peers_connected,
                if field == 6 { None } else { Some(0) }
            );
            assert_eq!(
                observed.mempool_utilisation,
                if (2..=4).contains(&field) {
                    None
                } else {
                    Some(0.3)
                }
            );
        }
    }
    let bytes = std::fs::read(dir.path().join("n.db")).unwrap();
    let marker = b"never-store-this-failure";
    assert!(!bytes.windows(marker.len()).any(|w| w == marker));
}

/// Two rounds can land in the same second on a fast local node. Ordering by
/// time alone would then make "the latest sample" whichever row SQLite happened
/// to return, so the insertion order breaks the tie.
#[test]
fn rounds_in_the_same_second_keep_the_order_they_were_written() {
    let (_dir, repository) = workspace();
    let id = node(&repository, "rpc-1", 30332);

    for height in [10, 11, 12] {
        repository
            .record_node_sample(&answered(&id, 1_770_000_000, height))
            .unwrap();
    }

    let latest = repository.latest_node_sample(&id).unwrap().unwrap();
    assert_eq!(latest.block_height.value().copied(), Some(12));
}

#[test]
fn historical_client_versions_are_bounded_without_rewriting_the_row() {
    let (dir, repo) = workspace();
    let id = node(&repo, "versions", 30332);
    repo.record_node_sample(&answered(&id, 100, 10)).unwrap();
    let db = rusqlite::Connection::open(dir.path().join("n.db")).unwrap();
    for (version, keep) in [
        ("界".repeat(341) + "x", true),
        ("界".repeat(341) + "xx", false),
        (" \u{2003} ".to_owned(), false),
        ("bad\rversion".to_owned(), false),
        ("x".repeat(2_095_104), false),
    ] {
        db.execute("UPDATE node_samples SET client_version = ?1", [&version])
            .unwrap();
        let latest = repo.latest_node_sample(&id).unwrap().unwrap();
        assert_eq!(latest.block_height.value(), Some(&10));
        assert_eq!(latest.client_version.is_known(), keep);
        assert_eq!(latest.client_version.evidence().is_some(), keep);
        let bytes: usize = db
            .query_row(
                "SELECT length(CAST(client_version AS BLOB)) FROM node_samples",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bytes, version.len());
    }
}

#[test]
fn fleet_history_keeps_limits_order_and_empty_nodes_independent() {
    let (_dir, repository) = workspace();
    let busy = node(&repository, "busy", 30332);
    let quiet = node(&repository, "quiet", 30432);
    let empty = node(&repository, "empty", 30532);
    for height in [1, 2, 3] {
        repository
            .record_node_sample(&answered(&busy, 1_770_000_000, height))
            .unwrap();
    }
    repository
        .record_node_sample(&answered(&quiet, 1_770_000_000, 20))
        .unwrap();
    let nodes = repository.list_nodes().unwrap();
    let batch = repository.fleet_sample_histories(&nodes, 2).unwrap();
    assert_eq!(batch.len(), 3);
    assert_eq!(batch[&busy].len(), 2);
    assert_eq!(batch[&busy][0].block_height.value(), Some(&3));
    assert_eq!(batch[&busy][1].block_height.value(), Some(&2));
    assert_eq!(batch[&quiet].len(), 1);
    assert_eq!(batch[&quiet][0].block_height.value(), Some(&20));
    assert!(batch[&empty].is_empty());
}

#[test]
fn retention_matches_reverse_time_and_id_for_all_three_histories() {
    type Prune = fn(&Repository, usize) -> anyhow::Result<usize>;
    let (dir, repository) = workspace();
    let db = rusqlite::Connection::open(dir.path().join("n.db")).unwrap();
    let first = node(&repository, "one", 30432);
    let second = node(&repository, "two", 30434);
    // Include a row from an old inventory. Cleanup enumerates the histories,
    // so the absence of a current node cannot leave unbounded stale records.
    db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    for (table, time, insert, prune) in [
        ("node_samples", "sampled_at_unix",
         "INSERT INTO node_samples(node_id,sampled_at_unix,endpoint,head_ok) VALUES(?1,?2,'',1)",
         Repository::prune_node_samples_keep_recent_per_node as Prune),
        ("rpc_health_checks", "checked_at_unix",
         "INSERT INTO rpc_health_checks(node_id,checked_at_unix,node_name,endpoint,status,message) VALUES(?1,?2,'fixture','','healthy','')",
         Repository::prune_rpc_health_keep_recent_per_node as Prune),
        ("node_health_transitions", "at_unix",
         "INSERT INTO node_health_transitions(node_id,at_unix,to_state,reason) VALUES(?1,?2,'healthy','fixture')",
         Repository::prune_health_transitions_keep_recent_per_node as Prune),
    ] {
        let ids = || {
            db.prepare(&format!("SELECT node_id,id FROM {table} ORDER BY node_id, {time} DESC, id DESC"))
                .unwrap().query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))
                .unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap()
        };
        assert_eq!(prune(&repository, 1).unwrap(), 0);
        for id in [first.as_str(), second.as_str(), "old-inventory"] {
            for at in [4, 1, 5, 5, 4] {
                db.execute(insert, rusqlite::params![id, at]).unwrap();
            }
        }
        let original = ids();
        db.execute_batch(&format!("CREATE TRIGGER reject_prune BEFORE DELETE ON {table}
            WHEN (SELECT count(*) FROM {table}) < 14 BEGIN SELECT RAISE(ABORT,'fixture'); END;")).unwrap();
        assert!(prune(&repository, 0).is_err());
        assert_eq!(ids(), original);
        db.execute_batch("DROP TRIGGER reject_prune").unwrap();
        for keep in [usize::MAX, usize::MAX / 2 + 1, 6, 5, 4, 2, 1, 0] {
            let before = ids();
            let expected: Vec<_> = before.chunk_by(|a,b| a.0 == b.0)
                .flat_map(|group| group.iter().take(keep)).cloned().collect();
            assert_eq!(prune(&repository, keep).unwrap(), before.len() - expected.len());
            assert_eq!(ids(), expected, "{table}, keep {keep}");
        }
    }
}

/// Pruning is per node. A single global cap would let one node sampled every
/// fifteen seconds evict the history of a node sampled every two minutes — and
/// the quiet node is exactly the one whose last known height gets looked up
/// after an outage.
#[test]
fn pruning_keeps_each_nodes_own_history() {
    let (_dir, repository) = workspace();
    let chatty = node(&repository, "chatty", 30332);
    let quiet = node(&repository, "quiet", 30432);

    for round in 0..10u64 {
        repository
            .record_node_sample(&answered(&chatty, 1_770_000_000 + round, round))
            .unwrap();
    }
    repository
        .record_node_sample(&answered(&quiet, 1_770_000_000, 500))
        .unwrap();

    let removed = repository
        .prune_node_samples_keep_recent_per_node(3)
        .unwrap();
    assert_eq!(removed, 7);

    let kept: Vec<u64> = repository
        .recent_node_samples(&chatty, 10)
        .unwrap()
        .iter()
        .filter_map(|sample| sample.block_height.value().copied())
        .collect();
    assert_eq!(kept, vec![9, 8, 7], "pruning must keep the newest rounds");

    assert_eq!(
        repository.recent_node_samples(&quiet, 10).unwrap().len(),
        1,
        "a quiet node must keep its history when a chatty one is pruned"
    );
}

/// A node that has never been sampled is not a node reporting nothing. The
/// caller has to be able to tell those apart to render "not checked yet".
#[test]
fn a_node_that_was_never_sampled_has_no_latest_round() {
    let (_dir, repository) = workspace();
    let id = node(&repository, "rpc-1", 30332);
    assert!(repository.latest_node_sample(&id).unwrap().is_none());
    assert!(repository.recent_node_samples(&id, 10).unwrap().is_empty());
}

/// Node ids come from URLs and API payloads, so the same validation every other
/// node-scoped table applies guards this one — a read for one node must not be
/// expressible as a read across all of them.
#[test]
fn a_malformed_node_id_is_refused_rather_than_queried() {
    let (_dir, repository) = workspace();
    assert!(repository.recent_node_samples("' OR 1=1 --", 10).is_err());
    assert!(repository
        .record_node_sample(&NodeSample::not_observable("' OR 1=1 --", 1_770_000_000))
        .is_err());
}
