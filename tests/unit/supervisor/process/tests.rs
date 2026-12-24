//! The dedup contract of the log collector's sync progress.
//!
//! The dedup state may only move once the event batch that carries the
//! progress has actually reached the database. Marking it earlier turns one
//! failed write into a permanently suppressed sample: the retrying round
//! compares against a number the operator never saw and finds no news.

use std::sync::Arc;

use super::ProcessSupervisor;
use crate::{
    logs::observations::LogObservations,
    types::{Network, NodeStatus, NodeType, StorageEngine},
};

fn queue_node() -> crate::types::NodeConfig {
    crate::types::NodeConfig {
        id: "node-queue".to_string(),
        name: "queue node".to_string(),
        node_type: NodeType::NeoCli,
        network: Network::Testnet,
        binary_path: std::env::current_exe().expect("test executable path"),
        args: Vec::new(),
        runtime_version: "test".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    }
}

struct LogFixture {
    dir: tempfile::TempDir,
    repository: crate::repository::Repository,
    node: crate::types::NodeConfig,
    supervisor: ProcessSupervisor,
    cursors: super::CursorStore,
}

impl LogFixture {
    fn new(node_type: NodeType, baseline: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut fixture = Self {
            repository: crate::repository::Repository::open(dir.path().join("events.db")).unwrap(),
            node: crate::types::NodeConfig {
                node_type,
                ..queue_node()
            },
            supervisor: ProcessSupervisor::default(),
            cursors: super::CursorStore::new(),
            dir,
        };
        fixture.append(baseline);
        fixture.collect().unwrap();
        fixture
    }

    fn append(&self, text: &str) {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(self.dir.path().join("node.log"))
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    fn collect(&mut self) -> anyhow::Result<()> {
        let parser = self
            .supervisor
            .adapters
            .get_log_parser(&self.node.node_type)
            .unwrap();
        ProcessSupervisor::collect_single_node_logs(
            &self.repository,
            &self.node,
            parser,
            &self.dir.path().join("node.log"),
            &self.supervisor.log_observations,
            &mut self.cursors,
        )
    }

    fn events(&self, kind: super::EventKind) -> Vec<crate::events::RuntimeEvent> {
        self.repository
            .list_events(crate::events::RuntimeEventFilter::default())
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == kind)
            .collect()
    }

    fn offset(&self) -> u64 {
        self.cursors.get_cursor(&self.node.id).unwrap().byte_offset
    }
}

#[test]
fn a_quiet_log_still_reports_the_first_new_fatal_after_another_node_writes() {
    let mut fixture = LogFixture::new(NodeType::NeoRs, "fatal: history\n");
    fixture
        .cursors
        .get_cursor_mut(&fixture.node.id)
        .unwrap()
        .updated_at = 0;
    let (bytes, lines) = fixture.cursors.acquire_budget(68, 1);
    fixture.cursors.release_budget(bytes, lines);
    fixture.append("fatal: new\n");
    fixture.collect().unwrap();
    fixture.collect().unwrap();
    let recorded = fixture.events(super::EventKind::LogFatalErrorDetected);
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0]
        .message
        .contains("log tail line 1: [PANIC/FATAL]"));
}

#[test]
fn empty_baselines_do_not_suppress_the_first_fatal() {
    let mut fixture = LogFixture::new(NodeType::NeoRs, "");
    fixture.append("fatal: new\n");
    fixture.collect().unwrap();
    assert_eq!(
        fixture
            .events(super::EventKind::LogFatalErrorDetected)
            .len(),
        1
    );
}

#[test]
fn line_dense_baselines_do_not_replay_fatals() {
    for count in [8191, 8192, 9000, 70000] {
        let history = format!("{}fatal: old\n", "\n".repeat(count));
        let mut fixture = LogFixture::new(NodeType::NeoRs, &history);
        assert_eq!(fixture.offset(), history.len() as u64);
        fixture.collect().unwrap();
        assert!(fixture
            .events(super::EventKind::LogFatalErrorDetected)
            .is_empty());
        fixture.append("fatal: new\n");
        fixture.collect().unwrap();
        assert_eq!(
            fixture
                .events(super::EventKind::LogFatalErrorDetected)
                .len(),
            1
        );
    }
}

#[test]
fn a_rotated_or_truncated_log_starts_a_new_baseline_once() {
    let mut fixture = LogFixture::new(NodeType::NeoRs, "previous generation of the file\n");
    let path = fixture.dir.path().join("node.log");
    std::fs::write(&path, "fatal: old\n").unwrap();
    fixture.collect().unwrap();
    assert!(fixture
        .events(super::EventKind::LogFatalErrorDetected)
        .is_empty());
    fixture.append("fatal: first\n");
    fixture.collect().unwrap();
    std::fs::remove_file(&path).unwrap();
    fixture.collect().unwrap();
    assert_eq!(fixture.offset(), 0);
    fixture.append("fatal: replacement history\n");
    fixture.collect().unwrap();
    fixture.append("fatal: second\n");
    fixture.collect().unwrap();
    fixture.collect().unwrap();
    assert_eq!(
        fixture
            .events(super::EventKind::LogFatalErrorDetected)
            .len(),
        2
    );
}

#[test]
fn a_fatal_summary_keeps_separate_causes_remedies_and_line_ranges() {
    use crate::supervisor::model::log_parsers::{LogEntry, LogParserAdapter, SyncProgress};

    #[derive(Debug)]
    struct FixtureParser;
    impl LogParserAdapter for FixtureParser {
        fn parse_line(&self, _: &str) -> Option<LogEntry> {
            None
        }
        fn extract_sync_progress(&self, _: &[&str]) -> Option<SyncProgress> {
            None
        }
        fn fatal_pattern(&self, line: &str) -> Option<(&'static str, &'static str)> {
            match line {
                "A" => Some(("first", "one")),
                "B" => Some(("first", "two")),
                "C" => Some(("second", "one")),
                _ => None,
            }
        }
    }
    let errors = FixtureParser.detect_fatal_errors("A\nB\nC\nok\nA\n");
    assert_eq!(errors.len(), 3);
    assert_eq!(
        (
            errors[0].occurrences,
            errors[0].line_number,
            errors[0].last_line_number
        ),
        (2, 1, 5)
    );
    assert_eq!(errors[1].suggestion, "two");
    assert_eq!(errors[2].pattern, "second");
}

#[test]
fn a_fatal_burst_does_not_stall_the_next_observation() {
    let mut fixture = LogFixture::new(NodeType::NeoRs, "baseline\n");
    for count in [65, 63, 64, 8192] {
        fixture.append(&"fatal: fixture\n".repeat(count));
        let start = fixture.offset();
        fixture.collect().unwrap();
        assert_eq!(
            fixture.offset(),
            start + ("fatal: fixture\n".len() * count) as u64
        );
        let recorded = fixture.events(super::EventKind::LogFatalErrorDetected);
        assert_eq!(recorded[0].severity, super::EventSeverity::Critical);
        assert!(recorded[0]
            .message
            .contains(&format!("{count} occurrences")));
        assert!(recorded[0]
            .message
            .contains(&format!("lines 1-{count}: [PANIC/FATAL]")));
    }
    fixture.append("fatal: after\n");
    fixture.collect().unwrap();
    fixture.collect().unwrap();
    let recorded = fixture.events(super::EventKind::LogFatalErrorDetected);
    assert_eq!(recorded.len(), 5);
    assert!(recorded[0]
        .message
        .contains("log tail line 1: [PANIC/FATAL]"));
}

#[test]
fn a_fatal_burst_and_progress_retry_as_one_atomic_observation() {
    let mut fixture = LogFixture::new(NodeType::NeoCli, "baseline\n");
    let db = rusqlite::Connection::open(fixture.dir.path().join("events.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_progress BEFORE INSERT ON runtime_events
        WHEN NEW.message LIKE '% blocks (%' BEGIN SELECT RAISE(ABORT, 'synthetic rejection'); END;",
    )
    .unwrap();
    fixture.append(&"FATAL fixture\n".repeat(64));
    fixture.append("height 50 of 80\n");
    let before = fixture.offset();
    let budget = fixture.cursors.remaining_budget();
    assert!(fixture.collect().is_err());
    assert_eq!(fixture.offset(), before);
    assert_eq!(fixture.cursors.remaining_budget(), budget);
    assert!(fixture
        .events(super::EventKind::LogFatalErrorDetected)
        .is_empty());
    assert!(fixture
        .supervisor
        .log_observations
        .last_published(&fixture.node)
        .is_none());
    db.execute_batch("DROP TRIGGER reject_progress").unwrap();
    fixture.collect().unwrap();
    fixture.collect().unwrap();
    let fatals = fixture.events(super::EventKind::LogFatalErrorDetected);
    assert_eq!(fatals.len(), 1);
    assert!(fatals[0].message.contains("64 occurrences"));
    assert_eq!(
        fixture.events(super::EventKind::SyncProgressRecorded).len(),
        1
    );
}

#[test]
fn a_batch_that_never_committed_leaves_the_progress_unpublished() {
    let observations = Arc::new(LogObservations::default());
    let node = queue_node();

    let mut first_batch = Vec::new();
    let first = ProcessSupervisor::queue_sync_if_changed(
        &observations,
        &node,
        &mut first_batch,
        37,
        100,
        37.0,
        3,
    );
    assert!(first.is_some(), "a first sample always queues");
    assert_eq!(first_batch.len(), 1);

    // The batch above was never handed to the database, so the retrying round
    // sees the same file region again. It must queue the progress again —
    // the operator has not been shown anything yet.
    let mut retry_batch = Vec::new();
    let retried = ProcessSupervisor::queue_sync_if_changed(
        &observations,
        &node,
        &mut retry_batch,
        37,
        100,
        37.0,
        3,
    );
    assert!(retried.is_some(), "an uncommitted sample must re-queue");
    assert_eq!(retry_batch.len(), 1);
}

#[test]
fn a_committed_progress_stops_queueing_while_it_is_unchanged() {
    let observations = Arc::new(LogObservations::default());
    let node = queue_node();

    let mut batch = Vec::new();
    let (progress, epoch) = ProcessSupervisor::queue_sync_if_changed(
        &observations,
        &node,
        &mut batch,
        37,
        100,
        37.0,
        3,
    )
    .expect("a first sample always queues");

    // The commit path: the batch reached the database, so the progress counts
    // as shown and an unchanged sample is not news.
    observations.publish(&node, epoch, Some(Arc::new(progress)));

    let mut retry_batch = Vec::new();
    let deduplicated = ProcessSupervisor::queue_sync_if_changed(
        &observations,
        &node,
        &mut retry_batch,
        37,
        100,
        37.0,
        3,
    );
    assert!(
        deduplicated.is_none(),
        "an unchanged committed sample is not news"
    );
    assert!(retry_batch.is_empty());
}

#[test]
fn log_progress_is_scoped_to_one_running_process_client_and_network() {
    let observations = LogObservations::default();
    let mut node = queue_node();
    node.status = NodeStatus::Running;
    node.pid = Some(201);
    let progress = Arc::new(crate::supervisor::model::SyncProgress {
        current_height: 20,
        target_height: 100,
        sync_percentage: 20.0,
        peers_connected: 1,
    });
    observations.publish(&node, 0, Some(progress.clone()));
    assert_eq!(
        observations.sync_progress(&node).unwrap().current_height,
        20
    );
    for case in 0..10 {
        let mut changed = node.clone();
        match case {
            0 => changed.network = Network::Mainnet,
            1 => changed.rpc_port += 1,
            2 => changed.p2p_port += 1,
            3 => changed.ws_port = Some(23456),
            4 => changed.node_type = NodeType::NeoGo,
            5 => changed.pid = Some(202),
            6 => changed.status = NodeStatus::Stopped,
            7 => changed.status = NodeStatus::Error,
            8 => changed.status = NodeStatus::Starting,
            _ => changed.id = "other".into(),
        }
        assert!(
            observations.sync_progress(&changed).is_none(),
            "case {case}"
        );
    }
    observations.invalidate(&node.id);
    observations.publish(&node, 0, Some(progress.clone()));
    assert!(observations.sync_progress(&node).is_none());
    observations.publish(&node, 1, Some(progress));
    assert!(observations.sync_progress(&node).is_some());
}

#[test]
fn a_log_that_cannot_be_inspected_is_not_treated_as_absent() {
    let missing = super::log_file_identity(
        std::path::Path::new("logs/node.log"),
        Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
    )
    .expect("NotFound is a normal absent log");
    assert_eq!(missing, None);

    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("node.log");
    std::fs::write(&log, b"hello").expect("write log");
    let size = super::log_file_identity(&log, std::fs::metadata(&log)).expect("inspect log");
    assert_eq!(size.map(|identity| identity.file_size), Some(5));

    let error = super::log_file_identity(
        std::path::Path::new("logs/node.log"),
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "access denied",
        )),
    )
    .expect_err("a metadata failure is an error");
    let text = format!("{error:#}");
    assert!(text.contains("failed to inspect log"), "{text}");
    assert!(text.contains("access denied"), "{text}");
}

#[test]
fn a_log_read_that_cannot_be_inspected_is_not_treated_as_an_empty_round() {
    let missing = super::optional_log_read(Err(anyhow::Error::new(std::io::Error::from(
        std::io::ErrorKind::NotFound,
    ))))
    .expect("a vanished log is absence");
    assert!(missing.is_none());

    let denied = super::optional_log_read(Err(anyhow::Error::new(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "access denied",
    ))));
    let error = denied.expect_err("a read failure must reach the collector");
    let text = format!("{error:#}");
    assert!(text.contains("access denied"), "{text}");

    let read = super::optional_log_read(Ok((3, "abc".to_string()))).expect("a real read");
    assert_eq!(read, Some((3, "abc".to_string())));
}
