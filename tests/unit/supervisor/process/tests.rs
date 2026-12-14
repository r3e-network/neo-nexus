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
fn a_log_that_cannot_be_inspected_is_not_treated_as_absent() {
    let missing = super::log_file_size(
        std::path::Path::new("logs/node.log"),
        Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
    )
    .expect("NotFound is a normal absent log");
    assert_eq!(missing, None);

    let dir = tempfile::tempdir().expect("tempdir");
    let log = dir.path().join("node.log");
    std::fs::write(&log, b"hello").expect("write log");
    let size = super::log_file_size(&log, std::fs::metadata(&log)).expect("inspect log");
    assert_eq!(size, Some(5));

    let error = super::log_file_size(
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
