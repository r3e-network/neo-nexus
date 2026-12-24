use super::*;

use std::path::PathBuf;

use crate::types::{Network, NodeConfig, NodeStatus, NodeType, StorageEngine};

fn nodes() -> Vec<NodeConfig> {
    vec![NodeConfig {
        id: "node-1".to_string(),
        name: "rpc-1".to_string(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: PathBuf::from("/opt/neo/neo-go"),
        args: Vec::new(),
        runtime_version: "0.122".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 30332,
        p2p_port: 30333,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    }]
}

/// A page served before the engine's first tick still gets a reading. Returning
/// nothing would leave the surfaces with an absence to render that has nothing
/// to do with the host.
#[test]
fn the_first_reader_gets_a_snapshot_rather_than_nothing() {
    let store = MetricsStore::default();
    let snapshot = store.snapshot(&nodes());
    assert!(snapshot.captured_at_unix > 0);
    assert!(snapshot.system.total_memory_bytes > 0);
    assert!(snapshot.system.process_count > 0);
    assert_eq!(store.history().len(), 1, "and the reading is kept");
}

/// The first reading is settled rather than the constructor baseline: two
/// readings a minimum interval apart, so its CPU figure is a measurement.
#[test]
fn the_first_reading_is_settled_rather_than_a_constructor_sample() {
    let store = MetricsStore::default();
    let snapshot = store.snapshot(&nodes());
    assert_eq!(
        store.lock().collector.readings(),
        2,
        "the first snapshot must sample twice, not reuse one baseline reading"
    );
    assert!(snapshot.system.cpu_usage_percent.is_finite());
    assert_eq!(store.history().len(), 1);
}

#[test]
fn supervision_leaves_a_busy_collector_to_the_reader() {
    let store = MetricsStore::default();
    let held = store.lock();
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        let metrics = &store;
        scope.spawn(move || {
            let due = metrics.refresh_due();
            metrics.refresh_if_due(&[]);
            let _ = tx.send(due);
        });
        let result = rx.recv_timeout(Duration::from_secs(1));
        drop(held);
        assert_eq!(result, Ok(false), "supervision waited on a reader");
    });
    assert_eq!(store.lock().collector.readings(), 0);
    assert!(store.refresh_due());
}

#[test]
fn supervision_primes_once_and_an_explicit_reader_finishes_the_same_sample() {
    let store = MetricsStore::default();
    assert!(store.refresh_due());
    store.refresh_if_due(&[]);
    assert!(store.history().is_empty());
    assert!(!store.refresh_due());
    store.refresh_if_due(&[]);
    assert_eq!(store.lock().collector.readings(), 1);
    let snapshot = store.snapshot(&[]);
    assert!(snapshot.node_processes.is_empty());
    assert_eq!(store.lock().collector.readings(), 2);
    assert_eq!(store.history().len(), 1);
    assert!(!store.refresh_due());
    store.refresh_if_due(&[]);
    assert_eq!(store.lock().collector.readings(), 2);
}

#[test]
fn the_next_supervision_tick_settles_even_after_lock_poisoning() {
    let store = MetricsStore::default();
    let mut node = nodes().remove(0);
    node.status = NodeStatus::Running;
    node.pid = Some(std::process::id());
    let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = store.lock();
        panic!("simulated reader failure");
    }));
    assert!(poisoned.is_err());
    assert!(store.refresh_due());
    store.refresh_if_due(std::slice::from_ref(&node));
    assert!(store.history().is_empty());
    std::thread::sleep(crate::metrics::collector::CPU_SETTLE);
    assert!(store.refresh_due());
    store.refresh_if_due(&[]);
    assert!(!store.refresh_due());
    assert_eq!(store.history().len(), 1);
    assert_eq!(store.lock().collector.readings(), 2);
    let published = store.snapshot(&[]);
    assert!(published.node_processes.is_empty());
    assert_eq!(store.lock().collector.readings(), 2);
}

#[test]
fn node_lookup_never_scans_or_reuses_another_process_sample() {
    let store = MetricsStore::default();
    let mut node = nodes().remove(0);
    node.pid = Some(std::process::id());
    node.status = NodeStatus::Running;
    assert!(store.latest_node_process(&node, 0, None).is_none());
    assert!(store.inner.get().is_none());
    store.refresh_if_due(std::slice::from_ref(&node));
    assert!(store.latest_node_process(&node, 0, None).is_none());
    let captured = store.snapshot(std::slice::from_ref(&node)).captured_at_unix;
    let (stamp, process) = store.latest_node_process(&node, captured, None).unwrap();
    assert_eq!(stamp, captured);
    assert_eq!(process.pid, std::process::id());
    assert!(process.memory_bytes > 0);
    for age in [PROCESS_MAX_AGE - 1, PROCESS_MAX_AGE] {
        assert!(store
            .latest_node_process(&node, captured + age, Some(captured - 1))
            .is_some());
    }
    for now in [captured - 1, captured + PROCESS_MAX_AGE + 1, u64::MAX] {
        assert!(
            store.latest_node_process(&node, now, None).is_none(),
            "stale or future sample"
        );
    }
    assert!(store
        .latest_node_process(&node, captured, Some(captured))
        .is_none());
    {
        let _busy = store.lock();
        assert!(store.latest_node_process(&node, captured, None).is_none());
    }
    node.status = NodeStatus::Stopped;
    assert!(store.latest_node_process(&node, captured, None).is_none());
    node.status = NodeStatus::Running;
    node.pid = Some(std::process::id().wrapping_add(1));
    assert!(store.latest_node_process(&node, captured, None).is_none());
}

/// Readers share the tick's reading rather than each taking their own.
///
/// Two collectors sampling the host at unrelated moments is how the Health page
/// and the fleet overview came to disagree about the same machine — and, worse,
/// how every one of them ended up reporting its constructor's first sample,
/// because a fresh collector refreshed twice inside `sysinfo`'s minimum CPU
/// interval.
#[test]
fn every_reader_sees_the_same_reading() {
    let store = MetricsStore::default();
    let nodes = nodes();
    let first = store.snapshot(&nodes);
    let second = store.snapshot(&nodes);
    assert_eq!(first.captured_at_unix, second.captured_at_unix);
    assert_eq!(
        store.history().len(),
        1,
        "reading twice is not sampling twice"
    );
}

/// The ring is bounded, so a workspace left open for a week does not grow a
/// sample per ten seconds forever.
#[test]
fn the_history_is_bounded_and_keeps_the_newest() {
    let store = MetricsStore::default();
    let base_snapshot = {
        let mut inner = store.lock();
        inner.collector.refresh(&[], std::time::Instant::now())
    };
    {
        let mut inner = store.lock();
        for round in 0..(HISTORY_SAMPLES + 25) {
            let mut snapshot = base_snapshot.clone();
            snapshot.captured_at_unix = 1_770_000_000 + round as u64;
            inner.remember(snapshot);
        }
    }
    let history = store.history();
    assert_eq!(history.len(), HISTORY_SAMPLES);
    assert_eq!(
        history.last().map(|sample| sample.at_unix),
        Some(1_770_000_000 + (HISTORY_SAMPLES + 24) as u64),
        "the newest reading must survive"
    );
    assert!(
        history
            .first()
            .is_some_and(|sample| sample.at_unix > 1_770_000_000),
        "and the oldest must have been dropped"
    );
}

/// Samples come back oldest first, because that is the order a line is drawn
/// in and a chart that plots them backwards is worse than no chart.
#[test]
fn history_reads_oldest_first() {
    let store = MetricsStore::default();
    let base_snapshot = {
        let mut inner = store.lock();
        inner.collector.refresh(&[], std::time::Instant::now())
    };
    {
        let mut inner = store.lock();
        for round in 0..4u64 {
            let mut snapshot = base_snapshot.clone();
            snapshot.captured_at_unix = 1_770_000_000 + round;
            inner.remember(snapshot);
        }
    }
    let stamps: Vec<u64> = store
        .history()
        .into_iter()
        .map(|sample| sample.at_unix)
        .collect();
    assert_eq!(
        stamps,
        vec![1_770_000_000, 1_770_000_001, 1_770_000_002, 1_770_000_003]
    );
}

/// The interval is above `sysinfo`'s minimum, without which consecutive
/// refreshes are discarded and the CPU delta is never recomputed — the defect
/// this store exists to fix.
#[test]
fn the_sample_interval_clears_the_floor_that_froze_every_cpu_figure() {
    assert!(SAMPLE_INTERVAL >= std::time::Duration::from_millis(200));
    assert_eq!(
        SAMPLE_INTERVAL.as_secs() * HISTORY_SAMPLES as u64,
        3_600,
        "the retained window is the hour the chart's axis claims"
    );
}
