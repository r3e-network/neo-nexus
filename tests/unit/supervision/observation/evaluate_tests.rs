use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use super::*;
use crate::{
    events::{EventKind, RuntimeEventFilter},
    observe::{derive, Evidence, HealthState, NodeSample, Observation},
    repository::Repository,
    signing::SignerRegistry,
    supervisor::ProcessSupervisor,
    types::{ChainFamily, Network, NewNode, NodeStatus, NodeType, StorageEngine},
};

const NOW: u64 = 1_770_000_000;
const INTERVAL: u64 = crate::rpc_health::RpcHealthMonitorPolicy::DEFAULT_INTERVAL_SECONDS;

fn workspace(directory: &std::path::Path) -> EngineState {
    let repository = Repository::open(directory.join("workspace.db")).unwrap();
    EngineState {
        repository,
        data_dir: directory.to_path_buf(),
        supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
        signer_registry: SignerRegistry::empty(),
        metrics: Arc::new(crate::metrics::MetricsStore::default()),
    }
}

fn node(state: &EngineState, name: &str, rpc_port: u16, status: NodeStatus) -> NodeConfig {
    let node = state
        .repository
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
        .unwrap();
    state
        .repository
        .update_node_status(&node.id, status, Some(4321))
        .unwrap();
    state
        .repository
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|stored| stored.id == node.id)
        .unwrap()
}

/// A round in which the node answered at `height`, with the protocol constants
/// a `getversion` would have supplied.
fn answered(node: &NodeConfig, height: u64, at: u64, magic: u64) -> NodeSample {
    let endpoint = format!("http://127.0.0.1:{}", node.rpc_port);
    let evidence = |field: &'static str, value: String| {
        Evidence::recorded("getblockcount", field, value, &endpoint, at)
    };
    let mut sample = NodeSample::not_observable(&node.id, at);
    sample.endpoint = endpoint.clone();
    sample.head_ok = true;
    sample.head_latency_ms = Some(9);
    sample.block_height = Observation::Known(height, evidence("block_height", height.to_string()));
    sample.peers_connected = Observation::Known(6, evidence("peers_connected", "6".to_string()));
    sample.observed_magic = Observation::Known(magic, evidence("magic", magic.to_string()));
    sample.ms_per_block = Observation::Known(15_000, evidence("ms_per_block", "15000".to_string()));
    sample
}

/// The evaluator answers with what it could read, and a round that could not
/// read the stored verdicts has nothing to judge. Every test here judges, so
/// they all unwrap; the round that cannot read is covered where it is seen.
fn evaluate_fleet(
    state: &EngineState,
    scheduler: &Scheduler,
    nodes: &[NodeConfig],
    tracker: &mut HealthTracker,
    now_unix: u64,
) -> BTreeMap<String, Vec<NodeSample>> {
    super::evaluate_fleet(state, scheduler, nodes, tracker, now_unix, INTERVAL).unwrap()
}

/// Run the evaluator enough times to get past the two-evaluation debounce.
fn settle(state: &EngineState, nodes: &[NodeConfig], tracker: &mut HealthTracker, now_unix: u64) {
    let scheduler = Scheduler::default();
    evaluate_fleet(state, &scheduler, nodes, tracker, now_unix);
    evaluate_fleet(state, &scheduler, nodes, tracker, now_unix);
}

fn record_start(state: &EngineState, node: &NodeConfig, at: u64) {
    state
        .repository
        .record_health_transition(&HealthTransition {
            node_id: node.id.clone(),
            at_unix: at,
            from: None,
            to: HealthState::Starting,
            reason: "fixture process change".to_string(),
        })
        .unwrap();
}

#[test]
fn a_busy_health_refresh_waits_once_and_recovers_on_the_next_round() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let nodes: Vec<_> = (0..4)
        .map(|i| {
            node(
                &state,
                &format!("busy-{i}"),
                33500 + i * 2,
                NodeStatus::Stopped,
            )
        })
        .collect();
    let mut tracker = HealthTracker::default();
    let scheduler = Scheduler::default();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW);
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let started = std::time::Instant::now();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 10);
    // Even one regular five-second connection timeout would exceed this.
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    assert_eq!(tracker.unrecorded.len(), nodes.len());
    assert!(state
        .repository
        .list_node_health()
        .unwrap()
        .iter()
        .all(|h| h.evaluated_at_unix == NOW));
    db.execute_batch("ROLLBACK").unwrap();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 11);
    assert!(tracker.unrecorded.is_empty());
    assert!(state
        .repository
        .list_node_health()
        .unwrap()
        .iter()
        .all(|h| h.evaluated_at_unix == NOW + 11));
}

#[test]
fn a_partial_history_read_still_filters_process_boundaries_and_old_endpoints() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let mut nodes: Vec<_> = (0..3)
        .map(|i| {
            node(
                &state,
                &format!("partial-{i}"),
                34500 + i * 2,
                NodeStatus::Running,
            )
        })
        .collect();
    for n in &nodes {
        state
            .repository
            .record_node_sample(&answered(n, 42, NOW, 42))
            .unwrap();
    }
    record_start(&state, &nodes[1], NOW);
    nodes[2].rpc_port = 35000;
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute(
        "UPDATE node_samples SET block_height = 'not-a-number' WHERE node_id = ?1",
        [&nodes[0].id],
    )
    .unwrap();
    let mut tracker = HealthTracker::default();
    let histories = evaluate_fleet(&state, &Scheduler::default(), &nodes, &mut tracker, NOW + 1);
    assert!(!histories.contains_key(&nodes[0].id));
    assert!(histories[&nodes[1].id].is_empty());
    assert!(histories[&nodes[2].id].is_empty());
}

#[test]
fn the_verdict_uses_the_interval_chosen_before_sampling() {
    use crate::rpc_health::RpcHealthMonitorPolicy;

    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let nodes = [node(&state, "sampled", 30332, NodeStatus::Running)];
    let repo = &state.repository;
    repo.save_rpc_health_monitor_policy(RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: 120,
    })
    .unwrap();
    let monitor = repo.observation_snapshot().unwrap().monitor;
    let age = stale_sample_seconds(INTERVAL) + 1;
    assert!(age < stale_sample_seconds(monitor.interval_seconds));
    repo.record_node_sample(&answered(&nodes[0], 42, NOW - age, 1_230_000))
        .unwrap();

    // A later settings edit applies to the next pass. Re-reading here would
    // retroactively expire this measurement while judging it.
    repo.save_rpc_health_monitor_policy(RpcHealthMonitorPolicy::enabled_default())
        .unwrap();
    let mut tracker = HealthTracker::default();
    for _ in 0..2 {
        super::evaluate_fleet(
            &state,
            &Scheduler::default(),
            &nodes,
            &mut tracker,
            NOW,
            monitor.interval_seconds,
        )
        .unwrap();
    }
    assert_eq!(
        repo.load_node_health(&nodes[0].id).unwrap().unwrap().state,
        HealthState::Healthy
    );
}

#[test]
fn unchanged_verdicts_refresh_in_one_commit_and_keep_their_start_time() {
    use std::io::{Read, Seek, SeekFrom};

    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let path = dir.path().join("workspace.db");
    let nodes: Vec<_> = (0..4)
        .map(|i| {
            node(
                &state,
                &format!("refresh-{i}"),
                33000 + i * 2,
                NodeStatus::Stopped,
            )
        })
        .collect();
    let mut tracker = HealthTracker::default();
    let scheduler = Scheduler::default();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW);
    // In rollback mode SQLite increments the file change counter once per
    // write transaction. No other connection is writing this fixture.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("PRAGMA journal_mode=DELETE")
        .unwrap();
    let change_counter = || {
        let mut file = std::fs::File::open(&path).unwrap();
        file.seek(SeekFrom::Start(24)).unwrap();
        let mut bytes = [0u8; 4];
        file.read_exact(&mut bytes).unwrap();
        u32::from_be_bytes(bytes)
    };
    let before = change_counter();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 30);
    assert_eq!(change_counter().wrapping_sub(before), 1);
    let health = state.repository.list_node_health().unwrap();
    assert_eq!(health.len(), nodes.len());
    assert!(health.iter().all(|h| h.state == HealthState::Stopped
        && h.since_unix == NOW
        && h.evaluated_at_unix == NOW + 30));
    let before = change_counter();
    evaluate_fleet(&state, &scheduler, &[], &mut tracker, NOW + 30);
    assert_eq!(change_counter(), before);
}

#[test]
fn a_failed_refresh_is_isolated_from_other_refreshes_and_real_changes() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let mut nodes: Vec<_> = (0..4)
        .map(|i| {
            node(
                &state,
                &format!("partial-{i}"),
                34000 + i * 2,
                NodeStatus::Stopped,
            )
        })
        .collect();
    let mut tracker = HealthTracker::default();
    let scheduler = Scheduler::default();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW);
    nodes[3].status = NodeStatus::Running;
    state
        .repository
        .record_node_sample(&answered(&nodes[3], 42, NOW + 1, 123))
        .unwrap();
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute_batch(&format!("CREATE TRIGGER refuse_one BEFORE UPDATE ON node_health_state WHEN NEW.node_id='{}' BEGIN SELECT RAISE(ABORT, 'fixture refusal'); END;", nodes[1].id)).unwrap();
    for at in [NOW + 1, NOW + 2] {
        evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, at);
    }
    for (i, node) in nodes.iter().enumerate() {
        let health = state
            .repository
            .load_node_health(&node.id)
            .unwrap()
            .unwrap();
        assert_eq!(health.evaluated_at_unix, if i == 1 { NOW } else { NOW + 2 });
        assert_eq!(health.since_unix, if i == 3 { NOW + 2 } else { NOW });
        assert_eq!(
            health.state,
            if i == 3 {
                HealthState::Healthy
            } else {
                HealthState::Stopped
            }
        );
    }
    assert_eq!(tracker.unrecorded.len(), 1);
    let events = state
        .repository
        .list_events(RuntimeEventFilter::default())
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == EventKind::NodeHealthUnrecorded)
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e.kind == EventKind::NodeHealthChanged)
            .count(),
        5
    );
    db.execute_batch("DROP TRIGGER refuse_one").unwrap();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 3);
    assert!(tracker.unrecorded.is_empty());
    assert!(state
        .repository
        .list_node_health()
        .unwrap()
        .iter()
        .all(|h| h.evaluated_at_unix == NOW + 3));
}

#[test]
fn a_sustained_rollback_and_recovery_each_need_two_evaluations() {
    for (network, magic) in [
        (Network::Mainnet, 860_833_102),
        (Network::Testnet, 894_710_606),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let state = workspace(dir.path());
        let repo = &state.repository;
        let mut n = node(&state, "rollback", 33000, NodeStatus::Running);
        n.node_type = NodeType::NeoRs;
        n.network = network;
        let nodes = std::slice::from_ref(&n);
        let mut tracker = HealthTracker::default();
        let scheduler = Scheduler::default();
        repo.record_node_sample(&answered(&n, 2, NOW, magic))
            .unwrap();
        settle(&state, nodes, &mut tracker, NOW);
        use HealthState::{Degraded, Healthy};
        for (elapsed, count, expected, pending, transitions) in [
            (30, 1, Healthy, Some(Degraded), 1),
            (60, 1, Degraded, None, 2),
            (90, 2, Degraded, Some(Healthy), 2),
            (120, 3, Healthy, None, 3),
        ] {
            let now = NOW + elapsed;
            repo.record_node_sample(&answered(&n, count, now, magic))
                .unwrap();
            evaluate_fleet(&state, &scheduler, nodes, &mut tracker, now);
            let stored = repo.load_node_health(&n.id).unwrap().unwrap();
            assert_eq!(stored.state, expected, "{network:?}, t+{elapsed}");
            assert_eq!(tracker.pending.get(&n.id).map(|p| p.state), pending);
            assert_eq!(
                repo.recent_health_transitions(&n.id, 10).unwrap().len(),
                transitions
            );
            let views = crate::core::node_health::fleet_chain_view(repo, nodes, now).unwrap();
            assert_eq!(
                views[0].derived.height_regressed,
                (count < 2).then_some((2, 1))
            );
        }
    }
}

#[test]
fn a_rollback_cannot_be_confirmed_across_a_restart_or_expired_peak() {
    use crate::rpc_health::RpcHealthMonitorPolicy;

    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let repo = &state.repository;
    let nodes = [
        node(&state, "ongoing", 33200, NodeStatus::Running),
        node(&state, "restarted", 33202, NodeStatus::Running),
        node(&state, "expired", 33204, NodeStatus::Running),
        node(&state, "recovered", 33206, NodeStatus::Running),
    ];
    let interval = 60;
    repo.save_rpc_health_monitor_policy(RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: interval,
    })
    .unwrap();
    let mut tracker = HealthTracker::default();
    let scheduler = Scheduler::default();
    for (i, n) in nodes.iter().enumerate() {
        // At the second low reading the third node's peak is one second too old.
        let at = if i == 2 { NOW - interval - 1 } else { NOW };
        repo.record_node_sample(&answered(n, 5, at, 123)).unwrap();
    }
    settle(&state, &nodes, &mut tracker, NOW);
    for step in 1..=2 {
        let now = NOW + step * interval;
        for (i, n) in nodes.iter().enumerate() {
            let count = if step == 1 {
                2
            } else if i == 3 {
                5
            } else {
                3
            };
            repo.record_node_sample(&answered(n, count, now, 123))
                .unwrap();
        }
        super::evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, now, interval).unwrap();
        if step == 1 {
            assert_eq!(tracker.pending.len(), nodes.len());
            record_start(&state, &nodes[1], now);
        }
    }
    let views =
        crate::core::node_health::fleet_chain_view(repo, &nodes, NOW + 2 * interval).unwrap();
    for view in views {
        let ongoing = view.node_id == nodes[0].id;
        assert_eq!(view.derived.height_regressed, ongoing.then_some((5, 3)));
        let expected = if ongoing {
            HealthState::Degraded
        } else {
            HealthState::Healthy
        };
        assert_eq!(view.health.unwrap().state, expected);
    }
    assert!(tracker.pending.is_empty());
}

#[test]
fn the_evaluator_and_chain_view_share_the_strict_process_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let mut nodes = Vec::new();
    for (i, (network, magic)) in [
        (Network::Mainnet, 860_833_102),
        (Network::Testnet, 894_710_606),
    ]
    .into_iter()
    .enumerate()
    {
        for (j, start) in [NOW - 11, NOW - 10, NOW - 1, NOW].into_iter().enumerate() {
            let mut n = node(
                &state,
                &format!("fixture-{i}-{j}"),
                31000 + (i * 8 + j * 2) as u16,
                NodeStatus::Running,
            );
            n.node_type = NodeType::NeoRs;
            n.network = network;
            let mut old = answered(&n, 9000, NOW - 10, magic);
            let evidence = old.block_height.evidence().unwrap().clone();
            old.peers_connected = Observation::Known(0, evidence.clone());
            old.head_block_time_unix = Observation::Known(NOW - 430, evidence);
            state.repository.record_node_sample(&old).unwrap();
            record_start(&state, &n, start);
            let mut latest = answered(&n, 9001, NOW, magic);
            latest.peers_connected = Observation::Unknown(crate::observe::NotSampled::NotRecorded);
            latest.observed_magic = Observation::Unknown(crate::observe::NotSampled::NotRecorded);
            latest.head_block_time_unix =
                Observation::Unknown(crate::observe::NotSampled::NotRecorded);
            state.repository.record_node_sample(&latest).unwrap();
            nodes.push(n);
        }
    }
    let mut tracker = HealthTracker::default();
    let scheduler = Scheduler::default();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 1);
    let histories = evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 2);
    let views =
        crate::core::node_health::fleet_chain_view(&state.repository, &nodes, NOW + 2).unwrap();
    for (index, n) in nodes.iter().enumerate() {
        let history = &histories[&n.id];
        let view = views.iter().find(|view| view.node_id == n.id).unwrap();
        let latest = derive(history, &ReferenceHead::SelfOnly, NOW + 2);
        assert_eq!(history.len(), [2, 1, 1, 0][index % 4]);
        assert_eq!(latest.observed_magic, view.derived.observed_magic);
        assert_eq!(latest.peers_connected, view.derived.peers_connected);
        assert_eq!(latest.chain_lag_seconds, view.derived.chain_lag_seconds);
        assert_eq!(view.reference, ReferenceHead::SelfOnly);
        assert_eq!(
            view.health.as_ref().unwrap().state,
            [
                HealthState::Isolated,
                HealthState::Healthy,
                HealthState::Healthy,
                HealthState::Unknown
            ][index % 4]
        );
    }
}

#[test]
fn a_first_sighting_does_not_confirm_a_replacement_process_or_network() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let mut nodes = Vec::new();
    for i in 0..6 {
        let n = node(
            &state,
            &format!("source-{i}"),
            32000 + i * 2,
            NodeStatus::Running,
        );
        state
            .repository
            .record_node_sample(&answered(&n, 42, NOW, 123))
            .unwrap();
        nodes.push(n);
    }
    let scheduler = Scheduler::default();
    let mut tracker = HealthTracker::default();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW);
    record_start(&state, &nodes[0], NOW + 1);
    nodes[1].pid = Some(4322);
    nodes[2].network = Network::Mainnet;
    nodes[3].node_type = NodeType::NeoRs;
    nodes[4].rpc_port = 32500;
    for (i, n) in nodes.iter().enumerate() {
        state
            .repository
            .record_node_sample(&answered(n, 43, NOW + 2, if i == 5 { 124 } else { 123 }))
            .unwrap();
    }
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 2);
    assert!(state.repository.list_node_health().unwrap().is_empty());
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 3);
    let health = state.repository.list_node_health().unwrap();
    assert_eq!(health.len(), nodes.len());
    assert!(health
        .iter()
        .all(|h| h.state == HealthState::Healthy && h.since_unix == NOW + 3));
}

#[test]
fn unreadable_process_boundaries_prevent_an_unscoped_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let nodes = [node(&state, "boundary", 30332, NodeStatus::Running)];
    state
        .repository
        .record_node_sample(&answered(&nodes[0], 42, NOW, 123))
        .unwrap();
    let mut tracker = HealthTracker::default();
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute_batch("ALTER TABLE node_health_transitions RENAME TO hidden_transitions")
        .unwrap();
    assert!(super::evaluate_fleet(
        &state,
        &Scheduler::default(),
        &nodes,
        &mut tracker,
        NOW,
        INTERVAL
    )
    .is_err());
    assert!(tracker.pending.is_empty());
    db.execute_batch("ALTER TABLE hidden_transitions RENAME TO node_health_transitions")
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW);
    assert_eq!(state.repository.list_node_health().unwrap().len(), 1);
}

/// One late round must not put an entry in a node's timeline and a webhook in
/// someone's inbox. A new state has to be seen twice before it replaces the
/// stored one.
#[test]
fn a_new_state_is_held_until_it_has_been_seen_twice() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "rpc-1", 30332, NodeStatus::Running);
    let nodes = vec![node.clone()];
    let scheduler = Scheduler::default();
    let mut tracker = HealthTracker::default();

    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW, 1_230_000))
        .unwrap();

    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW);
    assert!(
        state
            .repository
            .load_node_health(&node.id)
            .unwrap()
            .is_none(),
        "one sighting is not a verdict"
    );

    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW);
    let health = state
        .repository
        .load_node_health(&node.id)
        .unwrap()
        .unwrap();
    assert_eq!(health.state, HealthState::Healthy);
}

/// A lab whose membership could not be read is not a fleet with no labs. The
/// expected peer count is what separates a solitary lab node (expected 0) from
/// a node that should have peers; reading the failure as "no labs" made the
/// classifier tell a healthy solitary lab node it had nobody to talk to.
#[test]
fn unreadable_lab_membership_stops_the_evaluation_instead_of_dropping_expectations() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "lab-1", 30332, NodeStatus::Running);
    let nodes = vec![node.clone()];
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute(
        "INSERT INTO lab_members (node_id, magic, position, profile, wallet_digest) values (?1, 123, 0, 'not-json', NULL)",
        rusqlite::params![node.id],
    )
    .unwrap();

    let error = super::evaluate_fleet(
        &state,
        &Scheduler::default(),
        &nodes,
        &mut HealthTracker::default(),
        NOW,
        INTERVAL,
    )
    .expect_err("a lab membership that cannot be read must stop the evaluation");
    assert!(
        error
            .to_string()
            .contains("failed to read the private lab membership expected peers"),
        "the failure names the read: {error:#}"
    );
    assert!(
        state
            .repository
            .load_node_health(&node.id)
            .unwrap()
            .is_none(),
        "a round that could not read the lab membership wrote a verdict"
    );
}

/// A stop is a fact, not an inference. Making an operator who has just pressed
/// Stop wait two monitoring intervals while the console says `Unreachable` is
/// the console arguing with something they did on purpose.
#[test]
fn stopping_a_node_is_reflected_without_waiting_to_be_confirmed() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "rpc-1", 30332, NodeStatus::Stopped);
    let nodes = vec![node.clone()];

    evaluate_fleet(
        &state,
        &Scheduler::default(),
        &nodes,
        &mut HealthTracker::default(),
        NOW,
    );
    let health = state
        .repository
        .load_node_health(&node.id)
        .unwrap()
        .unwrap();
    assert_eq!(health.state, HealthState::Stopped);
}

/// A crashed node is evaluated even though nothing polls it, and reads as
/// unreachable rather than as unchecked. Sampling only ever visits running
/// nodes, so a node that died would otherwise keep the verdict it held while
/// it was alive.
#[test]
fn a_node_that_died_is_judged_even_though_nothing_samples_it() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "rpc-1", 30332, NodeStatus::Running);
    let mut nodes = vec![node.clone()];
    let mut tracker = HealthTracker::default();

    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW, 1_230_000))
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW);
    assert_eq!(
        state
            .repository
            .load_node_health(&node.id)
            .unwrap()
            .unwrap()
            .state,
        HealthState::Healthy
    );

    state
        .repository
        .update_node_status(&node.id, NodeStatus::Error, None)
        .unwrap();
    nodes[0].status = NodeStatus::Error;
    settle(&state, &nodes, &mut tracker, NOW + 60);

    let health = state
        .repository
        .load_node_health(&node.id)
        .unwrap()
        .unwrap();
    assert_eq!(health.state, HealthState::Unreachable);
    assert!(health.reason.contains("no process"));
}

/// The moment a state was entered is what an operator reads as "stalled for
/// twelve minutes", and it must survive every re-confirmation of that state.
/// Refreshing it each round would turn a long incident into a permanently
/// fresh-looking one.
#[test]
fn re_confirming_a_state_keeps_the_time_it_was_entered() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "rpc-1", 30332, NodeStatus::Running);
    let nodes = vec![node.clone()];
    let mut tracker = HealthTracker::default();

    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW, 1_230_000))
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW);
    let entered = state
        .repository
        .load_node_health(&node.id)
        .unwrap()
        .unwrap()
        .since_unix;

    // Five minutes later, still healthy, with the height moving as it should.
    for round in 1..=20u64 {
        state
            .repository
            .record_node_sample(&answered(&node, 8_421 + round, NOW + round * 15, 1_230_000))
            .unwrap();
    }
    evaluate_fleet(
        &state,
        &Scheduler::default(),
        &nodes,
        &mut tracker,
        NOW + 300,
    );

    let health = state
        .repository
        .load_node_health(&node.id)
        .unwrap()
        .unwrap();
    assert_eq!(health.state, HealthState::Healthy);
    assert_eq!(health.since_unix, entered, "the state did not change");
    assert_eq!(
        health.evaluated_at_unix,
        NOW + 300,
        "but the judgement is current"
    );
    assert_eq!(health.held_for_seconds(NOW + 300), 300);
}

/// A change of state is recorded once, in the timeline and in the journal, so
/// "it was fine an hour ago" is a question the workspace answers.
#[test]
fn a_change_of_state_is_written_to_the_timeline_and_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "rpc-1", 30332, NodeStatus::Running);
    let nodes = vec![node.clone()];
    let mut tracker = HealthTracker::default();

    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW, 1_230_000))
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW);

    // The height has not moved for well over the stall threshold.
    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW + 600, 1_230_000))
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW + 600);

    let timeline = state
        .repository
        .recent_health_transitions(&node.id, 10)
        .unwrap();
    assert_eq!(timeline.len(), 2, "first verdict, then the change");
    assert_eq!(timeline[0].from, Some(HealthState::Healthy));
    assert_eq!(timeline[0].to, HealthState::Stalled);
    assert_eq!(
        timeline[1].from, None,
        "the first verdict came from nowhere"
    );

    let journalled = state
        .repository
        .list_events(RuntimeEventFilter::default())
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EventKind::NodeHealthChanged)
        .count();
    assert_eq!(journalled, 2);
}

/// Lag is measured against the chain a node **actually joined**, read from its
/// own `getversion`, not the network it was configured with.
///
/// A node set to a private network that fell back to compiled-in MainNet
/// defaults is on MainNet. Comparing its height against the other private
/// nodes' would report a lag of several hundred million blocks instead of the
/// configuration error that produced it — so the two do not share a reference
/// head at all.
#[test]
fn nodes_are_compared_only_against_the_chain_they_actually_joined() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let ahead = node(&state, "private-1", 30332, NodeStatus::Running);
    let behind = node(&state, "private-2", 30432, NodeStatus::Running);
    let stray = node(&state, "stray", 30532, NodeStatus::Running);
    let nodes = vec![ahead.clone(), behind.clone(), stray.clone()];

    const PRIVATE: u64 = 1_230_000;
    const MAINNET: u64 = 860_833_102;
    for (node, height, magic) in [
        (&ahead, 9_000, PRIVATE),
        (&behind, 8_000, PRIVATE),
        (&stray, 6_500_000, MAINNET),
    ] {
        state
            .repository
            .record_node_sample(&answered(node, height, NOW, magic))
            .unwrap();
    }

    let histories: std::collections::BTreeMap<String, Vec<NodeSample>> = nodes
        .iter()
        .map(|node| {
            (
                node.id.clone(),
                state.repository.recent_node_samples(&node.id, 8).unwrap(),
            )
        })
        .collect();
    let heads = reference_heads(&nodes, &histories, NOW, stale_sample_seconds(30));

    assert_eq!(
        heads.get(&behind.id),
        Some(&ReferenceHead::Known {
            height: 9_000,
            source: "private-1".to_string()
        }),
        "the private pair share a head"
    );
    assert!(
        !heads.contains_key(&stray.id),
        "a node alone on its chain has nothing to be compared against"
    );
}

/// A node alone on its chain reports no reference head at all.
///
/// Comparing a node against itself always puts it exactly at the head, and
/// "0 blocks behind" on a single-node private chain is a number that means
/// nothing while reading as reassurance.
#[test]
fn a_node_alone_on_its_chain_is_not_compared_against_itself() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let only = node(&state, "solo", 30332, NodeStatus::Running);
    let nodes = vec![only.clone()];

    state
        .repository
        .record_node_sample(&answered(&only, 42, NOW, 1_230_000))
        .unwrap();
    let histories: std::collections::BTreeMap<String, Vec<NodeSample>> = nodes
        .iter()
        .map(|node| {
            (
                node.id.clone(),
                state.repository.recent_node_samples(&node.id, 8).unwrap(),
            )
        })
        .collect();

    assert!(reference_heads(&nodes, &histories, NOW, stale_sample_seconds(30)).is_empty());
    assert_eq!(
        NodeSample::not_observable(&only.id, NOW).chain_key(ChainFamily::NeoN3),
        None,
        "and a node that has not reported its magic cannot be grouped either"
    );
}

/// A node whose sampling stopped while it was ahead must not stay the
/// yardstick for the rest of the chain.
///
/// The guard chain already refuses to judge a node from a reading older than
/// three monitoring intervals. Before this rule the same reading could still
/// be elected reference head, so every healthy node on the chain was reported
/// as behind a height nobody was producing — and the one node that had
/// actually failed was the one the fleet was measured against.
#[test]
fn a_reading_too_old_to_judge_a_node_cannot_be_the_reference_head() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let ahead = node(&state, "ahead", 30332, NodeStatus::Running);
    let behind = node(&state, "behind", 30432, NodeStatus::Running);
    let nodes = vec![ahead.clone(), behind.clone()];

    const PRIVATE: u64 = 1_230_000;
    let stale_after = stale_sample_seconds(30);
    state
        .repository
        .record_node_sample(&answered(&ahead, 9_000, NOW - stale_after - 1, PRIVATE))
        .unwrap();
    state
        .repository
        .record_node_sample(&answered(&behind, 8_000, NOW, PRIVATE))
        .unwrap();

    let histories: std::collections::BTreeMap<String, Vec<NodeSample>> = nodes
        .iter()
        .map(|node| {
            (
                node.id.clone(),
                state.repository.recent_node_samples(&node.id, 8).unwrap(),
            )
        })
        .collect();

    assert!(
        reference_heads(&nodes, &histories, NOW, stale_after).is_empty(),
        "the stale height is not a head, and one node left on the chain has nothing to compare against"
    );
}

#[test]
fn fleet_references_require_a_current_running_source_and_consistent_identity() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let mut a = node(&state, "a", 30332, NodeStatus::Running);
    let b = node(&state, "b", 30432, NodeStatus::Running);
    // Configuration labels can differ. Compare the magic actually observed.
    a.network = Network::Mainnet;
    let reference = answered(&b, 11, NOW, 42);
    let heads = |candidate: &NodeConfig, readings: Vec<NodeSample>| {
        let histories = std::collections::BTreeMap::from([
            (a.id.clone(), vec![answered(&a, 10, NOW, 42)]),
            (b.id.clone(), readings),
        ]);
        reference_heads(&[a.clone(), candidate.clone()], &histories, NOW, 90)
    };
    assert_eq!(heads(&b, vec![reference.clone()]).len(), 2);
    for case in 0..8 {
        let mut sample = reference.clone();
        let mut candidate = b.clone();
        match case {
            0 => candidate.status = NodeStatus::Stopped,
            1 => candidate.rpc_port += 2,
            2 => sample.node_id = a.id.clone(),
            3 => sample.endpoint.clear(),
            4 => sample.head_ok = false,
            5 => sample.sampled_at_unix = NOW + 1,
            6 => sample = answered(&b, 11, NOW, 41),
            _ => sample = answered(&b, u64::MAX, NOW, 42),
        }
        assert!(heads(&candidate, vec![sample]).is_empty(), "case {case}");
    }
    let mut sparse = answered(&b, 12, NOW, 42);
    sparse.observed_magic = Observation::Unknown(crate::observe::NotSampled::NotRecorded);
    let prior = answered(&b, 11, NOW - 15, 42);
    assert_eq!(heads(&b, vec![sparse.clone(), prior.clone()]).len(), 2);
    let mut failure = answered(&b, 11, NOW - 5, 42);
    failure.head_ok = false;
    assert!(heads(&b, vec![sparse, failure, prior]).is_empty());
}

#[test]
fn saturated_neo_rs_count_is_not_a_fleet_reference_or_a_stall() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let mut rs = node(&state, "rs", 30482, NodeStatus::Running);
    rs.node_type = NodeType::NeoRs;
    let go = node(&state, "go", 30484, NodeStatus::Running);
    let max = u64::from(u32::MAX);
    let nodes = [rs.clone(), go.clone()];
    for ago in [420, 0] {
        state
            .repository
            .record_node_sample(&answered(&rs, max, NOW - ago, 42))
            .unwrap();
    }
    state
        .repository
        .record_node_sample(&answered(&go, max, NOW, 42))
        .unwrap();
    let mut tracker = HealthTracker::default();
    settle(&state, &nodes, &mut tracker, NOW);
    let health = |n: &NodeConfig| {
        state
            .repository
            .load_node_health(&n.id)
            .unwrap()
            .unwrap()
            .state
    };
    assert_eq!(health(&rs), HealthState::Unknown);
    assert_eq!(health(&go), HealthState::Healthy);
    let views = crate::core::node_health::fleet_chain_view(&state.repository, &nodes, NOW).unwrap();
    assert!(views.iter().all(|v| v.reference == ReferenceHead::SelfOnly));
    assert!(views[0].derived.height_unchanged_seconds.is_none());
    assert_eq!(views[1].derived.height_unchanged_seconds, Some(0));
    state
        .repository
        .record_node_sample(&answered(&rs, max + 1, NOW + 15, 42))
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW + 15);
    assert_eq!(health(&rs), HealthState::Healthy);
    let views =
        crate::core::node_health::fleet_chain_view(&state.repository, &nodes, NOW + 15).unwrap();
    assert_eq!(views[1].derived.head_lag, Some(1));
}

/// Deleting a node must not leave the debounce holding its id for the life of
/// the process.
#[test]
fn a_deleted_node_is_dropped_from_the_debounce() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "rpc-1", 30332, NodeStatus::Running);
    let nodes = vec![node.clone()];
    let mut tracker = HealthTracker::default();

    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW, 1_230_000))
        .unwrap();
    evaluate_fleet(&state, &Scheduler::default(), &nodes, &mut tracker, NOW);
    assert_eq!(tracker.pending.len(), 1, "held, awaiting confirmation");

    tracker.unrecorded.insert(node.id.clone());
    tracker.unreadable_history.insert(node.id.clone());
    tracker.forget(&node.id);
    assert!(tracker.pending.is_empty());
    assert!(tracker.unrecorded.is_empty());
    assert!(tracker.unreadable_history.is_empty());
}

/// A round that judged a node and could not store the verdict leaves every
/// surface reading the previous one. The failure has to be named in the
/// journal instead of vanishing, and once per outage rather than every
/// monitoring interval.
#[test]
fn a_verdict_that_cannot_be_stored_is_named_once_in_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "rpc-1", 30332, NodeStatus::Running);
    let nodes = vec![node.clone()];
    let mut tracker = HealthTracker::default();

    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW, 1_230_000))
        .unwrap();
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse_health_insert BEFORE INSERT ON node_health_state \
         BEGIN SELECT RAISE(ABORT, 'health storage blocked'); END;",
    )
    .unwrap();

    settle(&state, &nodes, &mut tracker, NOW);
    settle(&state, &nodes, &mut tracker, NOW + 30);

    assert!(
        state
            .repository
            .load_node_health(&node.id)
            .unwrap()
            .is_none(),
        "a verdict that could not be stored must not read as stored"
    );
    let unrecorded = state
        .repository
        .list_events(RuntimeEventFilter::default())
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EventKind::NodeHealthUnrecorded)
        .collect::<Vec<_>>();
    assert_eq!(
        unrecorded.len(),
        1,
        "one outage is reported once, not on every round"
    );
    assert!(
        unrecorded[0].message.contains("health storage blocked"),
        "the entry names the write failure: {}",
        unrecorded[0].message
    );
    assert!(
        unrecorded[0]
            .message
            .contains("could not store that verdict"),
        "the entry says what the workspace failed to keep: {}",
        unrecorded[0].message
    );

    db.execute_batch("DROP TRIGGER refuse_health_insert;")
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW + 60);
    let health = state
        .repository
        .load_node_health(&node.id)
        .unwrap()
        .unwrap();
    assert_eq!(health.state, HealthState::Healthy);
    assert_eq!(
        state
            .repository
            .list_events(RuntimeEventFilter::default())
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::NodeHealthUnrecorded)
            .count(),
        1,
        "recovery does not add another failure entry"
    );
}

/// The state held and only its freshness could not be written. The page still
/// reads the older judgement time, so the round has to say the refresh failed
/// instead of leaving an operator with a timestamp nobody could update.
#[test]
fn a_verdict_that_cannot_be_refreshed_says_the_console_is_showing_older_numbers() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "rpc-1", 30332, NodeStatus::Running);
    let nodes = vec![node.clone()];
    let mut tracker = HealthTracker::default();
    let scheduler = Scheduler::default();

    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW, 1_230_000))
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW);

    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    let refuse_refresh = "CREATE TRIGGER refuse_health_refresh BEFORE INSERT ON node_health_state \
         WHEN (SELECT COUNT(*) FROM node_health_state WHERE node_id = NEW.node_id) > 0 \
         BEGIN SELECT RAISE(ABORT, 'refresh storage blocked'); END;";
    db.execute_batch(refuse_refresh).unwrap();

    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 30);
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 45);

    let health = state
        .repository
        .load_node_health(&node.id)
        .unwrap()
        .unwrap();
    assert_eq!(health.state, HealthState::Healthy);
    assert_eq!(
        health.evaluated_at_unix, NOW,
        "the stored judgement time could not move"
    );
    let unrecorded = state
        .repository
        .list_events(RuntimeEventFilter::default())
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EventKind::NodeHealthUnrecorded)
        .collect::<Vec<_>>();
    assert_eq!(unrecorded.len(), 1, "reported once for one outage");
    assert!(
        unrecorded[0]
            .message
            .contains("could not refresh its stored verdict"),
        "the entry says the stored verdict was not refreshed: {}",
        unrecorded[0].message
    );
    assert!(
        unrecorded[0].message.contains("refresh storage blocked"),
        "and names the write failure: {}",
        unrecorded[0].message
    );

    db.execute_batch("DROP TRIGGER refuse_health_refresh;")
        .unwrap();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 60);
    assert_eq!(
        state
            .repository
            .load_node_health(&node.id)
            .unwrap()
            .unwrap()
            .evaluated_at_unix,
        NOW + 60,
        "the next successful round makes the judgement current"
    );

    db.execute_batch(refuse_refresh).unwrap();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 75);
    assert_eq!(
        state
            .repository
            .list_events(RuntimeEventFilter::default())
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::NodeHealthUnrecorded)
            .count(),
        2,
        "a failure after the storage recovered is news again"
    );
}

/// The new verdict reached the stored row but its timeline entry was refused.
/// The change event is the only place an operator can learn the history is
/// missing the change, so it has to carry the failure.
#[test]
fn a_transition_that_cannot_be_timelined_is_named_on_the_change() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = node(&state, "rpc-1", 30332, NodeStatus::Running);
    let nodes = vec![node.clone()];
    let mut tracker = HealthTracker::default();

    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW, 1_230_000))
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW);
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER refuse_transition_insert BEFORE INSERT ON node_health_transitions \
         BEGIN SELECT RAISE(ABORT, 'timeline storage blocked'); END;",
    )
    .unwrap();

    state
        .repository
        .record_node_sample(&answered(&node, 8_421, NOW + 600, 1_230_000))
        .unwrap();
    settle(&state, &nodes, &mut tracker, NOW + 600);

    let health = state
        .repository
        .load_node_health(&node.id)
        .unwrap()
        .unwrap();
    assert_eq!(health.state, HealthState::Stalled);
    assert_eq!(
        state
            .repository
            .recent_health_transitions(&node.id, 10)
            .unwrap()
            .len(),
        1,
        "the refused timeline insertion left only the first verdict"
    );
    let changes = state
        .repository
        .list_events(RuntimeEventFilter::default())
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EventKind::NodeHealthChanged)
        .collect::<Vec<_>>();
    assert_eq!(changes.len(), 2);
    let stalled = changes
        .iter()
        .find(|event| event.message.contains("Stalled"))
        .expect("the stalled change was journalled");
    assert!(
        stalled.message.contains("timeline storage blocked"),
        "the change names the timeline failure: {}",
        stalled.message
    );
    assert!(
        stalled
            .message
            .contains("could not be added to the node timeline"),
        "and says what is missing from the history: {}",
        stalled.message
    );
}

/// The fleet snapshot read failed and one node's individual history refused
/// to load too. Judging that node from an empty history would replace its
/// stored verdict with one derived from missing rows, while the other node
/// can still be judged. It is skipped, reported once, and re-judged when the
/// history reads again.
#[test]
fn an_unreadable_sample_history_skips_the_node_instead_of_judging_it_from_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let first = node(&state, "rpc-1", 30332, NodeStatus::Running);
    let second = node(&state, "rpc-2", 30432, NodeStatus::Running);
    let nodes = vec![first.clone(), second.clone()];
    let mut tracker = HealthTracker::default();
    let scheduler = Scheduler::default();
    const PRIVATE: u64 = 1_230_000;

    for item in [&first, &second] {
        state
            .repository
            .record_node_sample(&answered(item, 8_421, NOW, PRIVATE))
            .unwrap();
    }
    settle(&state, &nodes, &mut tracker, NOW);

    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute(
        "UPDATE node_samples SET block_height = 'not-a-number' WHERE node_id = ?1",
        rusqlite::params![first.id],
    )
    .unwrap();
    state
        .repository
        .record_node_sample(&answered(&second, 8_422, NOW + 60, PRIVATE))
        .unwrap();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 60);

    let first_health = state
        .repository
        .load_node_health(&first.id)
        .unwrap()
        .unwrap();
    assert_eq!(first_health.state, HealthState::Healthy);
    assert_eq!(
        first_health.evaluated_at_unix, NOW,
        "the unreadable node must not be re-judged from an empty history"
    );
    let second_health = state
        .repository
        .load_node_health(&second.id)
        .unwrap()
        .unwrap();
    assert_eq!(second_health.state, HealthState::Healthy);
    assert_eq!(
        second_health.evaluated_at_unix,
        NOW + 60,
        "the node whose history loaded is still judged"
    );

    let unreadable = state
        .repository
        .list_events(RuntimeEventFilter::default())
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EventKind::NodeHistoryUnreadable)
        .collect::<Vec<_>>();
    assert_eq!(unreadable.len(), 1);
    assert!(
        unreadable[0]
            .message
            .contains("sample history for rpc-1 could not be read"),
        "the entry names the node and the read: {}",
        unreadable[0].message
    );
    assert!(
        unreadable[0]
            .message
            .contains("left its stored verdict unchanged"),
        "and says the stored verdict was not replaced: {}",
        unreadable[0].message
    );

    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 75);
    assert_eq!(
        state
            .repository
            .list_events(RuntimeEventFilter::default())
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::NodeHistoryUnreadable)
            .count(),
        1,
        "one outage is reported once, not on every round"
    );

    db.execute(
        "UPDATE node_samples SET block_height = 8421 WHERE node_id = ?1",
        rusqlite::params![first.id],
    )
    .unwrap();
    state
        .repository
        .record_node_sample(&answered(&first, 8_423, NOW + 90, PRIVATE))
        .unwrap();
    state
        .repository
        .record_node_sample(&answered(&second, 8_423, NOW + 90, PRIVATE))
        .unwrap();
    evaluate_fleet(&state, &scheduler, &nodes, &mut tracker, NOW + 90);
    let recovered = state
        .repository
        .load_node_health(&first.id)
        .unwrap()
        .unwrap();
    assert_eq!(recovered.evaluated_at_unix, NOW + 90);
}
