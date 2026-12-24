use std::{
    path::PathBuf,
    sync::{atomic::Ordering, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use super::{
    launch::launch_node,
    startup::reconcile_startup,
    state::{EngineState, LoopState},
    Engine,
};
use crate::{
    core::{lifecycle::LaunchAction, node::NodeConfig},
    events::{EventKind, RuntimeEventFilter},
    repository::Repository,
    signing::SignerRegistry,
    supervisor::{log_path_for, ProcessSupervisor},
    types::{Network, NewNode, NodeStatus, NodeType, StorageEngine},
    watchdog::{RestartPolicy, Watchdog},
};

#[path = "upgrade/tests.rs"]
mod upgrade;

#[path = "alerts.rs"]
mod alerts;

#[path = "ownership.rs"]
mod ownership;

/// Wake the engine's log collector out of its 30-second `park_timeout` so a test
/// can drive the next sampling round deterministically instead of sleeping. The
/// handle is private to `supervision`, and this test module is a child of it.
fn wake_collector(engine: &Engine) {
    engine
        .log_collection_handle
        .as_ref()
        .expect("a running engine owns its collector handle")
        .thread()
        .unpark();
}

pub(super) fn log_collection_state(directory: &std::path::Path) -> (EngineState, NodeConfig) {
    let repository = Repository::open(directory.join("workspace.db")).unwrap();
    let node = repository
        .create_node(NewNode {
            name: "log collection node".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: std::env::current_exe().unwrap(),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 20332,
            p2p_port: 20333,
            ws_port: None,
        })
        .unwrap();
    (
        EngineState {
            repository,
            data_dir: directory.to_path_buf(),
            supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
            signer_registry: SignerRegistry::empty(),
            metrics: Arc::new(crate::metrics::MetricsStore::default()),
        },
        node,
    )
}

/// Wait for an event, waking the collector on every poll.
///
/// One unpark is one sampling round, and a round whose database write lost a
/// momentary race is a round whose event never appears. Waking on every poll
/// gives the collector another chance instead of making it wait out the
/// 30-second interval — which is longer than the whole deadline below.
fn wait_for_log_event_while_waking(
    repository: &Repository,
    kind: EventKind,
    text: &str,
    wake: impl Fn(),
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        wake();
        let events = repository
            .list_events(RuntimeEventFilter::default())
            .unwrap();
        if events
            .iter()
            .any(|event| event.kind == kind && event.message.contains(text))
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "missing {kind}: {text}; events: {events:?}"
        );
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn engine_collects_workspace_logs_and_joins_collector_without_tokio() {
    use std::io::Write;

    let directory = tempfile::tempdir().unwrap();
    let (state, node) = log_collection_state(directory.path());
    let log_path = log_path_for(directory.path().join("logs"), &node);
    std::fs::create_dir_all(log_path.parent().unwrap()).unwrap();
    std::fs::write(
        &log_path,
        "height 10 of 80\nheight 50 of 80\nFATAL database unavailable\n",
    )
    .unwrap();

    let engine = Engine::start(state.clone()).unwrap();
    // Baseline sync event should be recorded immediately.
    wait_for_log_event_while_waking(
        &state.repository,
        EventKind::SyncProgressRecorded,
        "50/80 blocks (62.5%)",
        || wake_collector(&engine),
    );
    // Baseline suppresses historical fatals - no fatal events yet.

    drop(state.supervisor());

    // Append new content + new fatal for append-only detection
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .open(&log_path)
        .unwrap();
    writeln!(log, "FATAL database corruption").unwrap();
    wake_collector(&engine);
    thread::sleep(Duration::from_millis(300)); // Give round time to process

    // Confirm a fatal event was now emitted (append only)
    wait_for_log_event_while_waking(
        &state.repository,
        EventKind::LogFatalErrorDetected,
        "FATAL/PANIC",
        || wake_collector(&engine),
    );

    let stop = Arc::clone(&engine.stop);
    let shutdown = thread::spawn(move || {
        drop(engine); // sets stop=true, unparks worker, joins handle
    });
    // The join completes quickly because we unpark in Drop.
    shutdown
        .join()
        .expect("collector shutdown must complete within 1s");
    assert!(stop.load(Ordering::Relaxed));
}

#[test]
fn engine_log_collection_bounds_reads_and_tolerates_missing_logs() {
    let directory = tempfile::tempdir().unwrap();
    let (state, node) = log_collection_state(directory.path());
    let engine = Engine::start(state.clone()).unwrap();
    // File absent on start - collector parks and waits.
    // Write a large baseline + fatal in the file after start.
    let log_path = log_path_for(directory.path().join("logs"), &node);
    std::fs::create_dir_all(log_path.parent().unwrap()).unwrap();
    let mut content = String::from("FATAL old archived failure\n");
    content.push_str(&"old line\n".repeat(10_000));
    content.push_str("height 37 of 100\n");
    std::fs::write(&log_path, content).unwrap();
    // The collector samples first and parks for 30 seconds afterwards, so
    // without waking it, whether it sees the file at all depends on whether
    // its first round landed before or after the write above. The wait below
    // keeps waking it, so a round that lost a momentary race is retried
    // instead of waiting out the interval past the deadline.
    wait_for_log_event_while_waking(
        &state.repository,
        EventKind::SyncProgressRecorded,
        "37/100 blocks (37.0%)",
        || wake_collector(&engine),
    );

    // Baseline suppresses historical fatals - confirm none recorded
    drop(engine);
    let events = state
        .repository
        .list_events(RuntimeEventFilter::default())
        .unwrap();
    assert!(!events
        .iter()
        .any(|event| event.kind == EventKind::LogFatalErrorDetected));
}

#[test]
fn registered_log_parsers_never_invent_sync_targets_or_percentages() {
    let supervisor = ProcessSupervisor::default();
    let cases = [
        (
            NodeType::NeoCli,
            "height 37 of 100 peers=3",
            "height 37",
            "height 37 of 0",
        ),
        (
            NodeType::NeoGo,
            "blockHeight=37 targetHeight=100 peers=3",
            "blockHeight=37",
            "blockHeight=37 targetHeight=0",
        ),
        (
            NodeType::NeoXGeth,
            "Chain imported block=37 of 100 peers=3",
            "Chain imported block=37",
            "Chain imported block=37 of 0",
        ),
        (
            NodeType::NeoXReth,
            "Block #37 state root targetHeight=100 peers=3",
            "Block #37 state root",
            "Block #37 state root targetHeight=0",
        ),
    ];
    for (node_type, measured, missing_target, zero_target) in cases {
        let parser = supervisor.adapters().get_log_parser(&node_type).unwrap();
        let progress = parser.extract_sync_progress(&[measured]).unwrap();
        assert_eq!((progress.current_height, progress.target_height), (37, 100));
        assert_eq!(progress.sync_percentage, 37.0);
        assert_eq!(progress.peers_connected, 3);
        assert!(parser.extract_sync_progress(&[missing_target]).is_none());
        assert!(parser.extract_sync_progress(&[zero_target]).is_none());
        assert!(parser
            .extract_sync_progress(&["ordinary log message"])
            .is_none());
    }
}

#[test]
fn failed_watchdog_attempt_schedules_the_next_attempt() {
    let directory = tempfile::tempdir().unwrap();
    let repository = Repository::open(directory.path().join("workspace.db")).unwrap();
    let created = repository
        .create_node(NewNode {
            name: "retry node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("/missing/neo-go"),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 20332,
            p2p_port: 20333,
            ws_port: None,
        })
        .unwrap();
    repository
        .update_node_status(&created.id, NodeStatus::Error, None)
        .unwrap();
    let node = repository.list_nodes().unwrap().into_iter().next().unwrap();
    let policy =
        RestartPolicy::with_enabled(true, 3, Duration::from_secs(1), Duration::from_secs(4));
    let now = Instant::now();
    let mut loop_state = LoopState::with_policy(policy, false);
    loop_state.watchdog.record_failure(&node.id, now);
    assert_eq!(
        loop_state
            .watchdog
            .due_restarts(now + Duration::from_secs(1))[0]
            .attempt,
        1
    );
    let state = EngineState {
        repository,
        data_dir: directory.path().to_path_buf(),
        supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
        signer_registry: SignerRegistry::empty(),
        metrics: Arc::new(crate::metrics::MetricsStore::default()),
    };

    loop_state.schedule_restart(&state, &node, "attempt one failed");
    assert!(matches!(
        loop_state.watchdog.status(&node.id, now),
        crate::watchdog::WatchdogStatus::Pending { attempt: 2, .. }
    ));
}

#[test]
fn launch_refuses_ports_owned_by_another_active_node() {
    let directory = tempfile::tempdir().unwrap();
    let repository = Repository::open(directory.path().join("workspace.db")).unwrap();
    let binary = std::env::current_exe().unwrap();
    let active = repository
        .create_node(NewNode {
            name: "active node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary.clone(),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 30332,
            p2p_port: 30333,
            ws_port: None,
        })
        .unwrap();
    repository
        .update_node_status(&active.id, NodeStatus::Running, Some(4242))
        .unwrap();
    let target = repository
        .create_node(NewNode {
            name: "target node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 30332,
            p2p_port: 31333,
            ws_port: None,
        })
        .unwrap();
    let state = EngineState {
        repository,
        data_dir: directory.path().to_path_buf(),
        supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
        signer_registry: SignerRegistry::empty(),
        metrics: Arc::new(crate::metrics::MetricsStore::default()),
    };

    let error = launch_node(&state, &target, LaunchAction::Start)
        .expect_err("an active inventory conflict must block launch before spawn");
    assert!(error
        .to_string()
        .contains("overlaps with active active node RPC"));
    assert!(!state.supervisor().is_managing(&target.id));
}

#[test]
fn route_alerts_skips_info_burst_and_delivers_later_critical_in_one_tick() {
    let directory = tempfile::tempdir().unwrap();
    let repository = Repository::open(directory.path().join("workspace.db")).unwrap();
    let policy = crate::alerts::AlertRoutingPolicy {
        enabled: true,
        min_severity: crate::events::EventSeverity::Critical,
        provider: crate::alerts::AlertProvider::Generic,
        webhook_url: Some("http://127.0.0.1:1/hook".to_string()),
        ..Default::default()
    };
    repository.save_alert_routing_policy(policy).unwrap();

    for idx in 0..5 {
        repository
            .record_event(crate::events::NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::NodeStarted,
                severity: crate::events::EventSeverity::Info,
                message: format!("info {idx}"),
            })
            .unwrap();
    }
    let critical = repository
        .record_event(crate::events::NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: EventKind::NodeExited,
            severity: crate::events::EventSeverity::Critical,
            message: "critical failure".to_string(),
        })
        .unwrap();

    let state = EngineState {
        repository,
        data_dir: directory.path().to_path_buf(),
        supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
        signer_registry: SignerRegistry::empty(),
        metrics: Arc::new(crate::metrics::MetricsStore::default()),
    };
    super::alerts::route_alerts(&state);
    let deliveries = state.repository.list_alert_deliveries(10).unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0].event_id, critical.id);
}

#[test]
fn idle_ticks_read_only_for_external_exits_and_due_metrics() {
    use super::state::FLEET_READS;

    let dir = tempfile::tempdir().unwrap();
    let (state, _) = log_collection_state(dir.path());
    let mut supervisor = LoopState::bootstrap(&state);
    FLEET_READS.set(0);
    supervisor.tick(&state);
    let first = FLEET_READS.replace(0);
    assert!(state.metrics.history().is_empty());
    // The regular one-second tick can publish the first CPU delta.
    thread::sleep(Duration::from_secs(1));
    supervisor.tick(&state);
    let settled = FLEET_READS.replace(0);
    supervisor.tick(&state);
    let idle = FLEET_READS.replace(0);
    assert_eq!((first, settled, idle), (2, 2, 1));
    assert_eq!(state.metrics.history().len(), 1);
}

#[test]
fn an_unreadable_fleet_keeps_a_due_restart_and_retries_cold_metrics() {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = log_collection_state(dir.path());
    let policy =
        RestartPolicy::with_enabled(true, 2, Duration::from_secs(1), Duration::from_secs(2));
    let mut supervisor = LoopState::with_policy(policy, false);
    let before = Instant::now() - Duration::from_secs(30);
    supervisor.watchdog.record_failure("missing-node", before);
    let moved = dir.path().join("moved.db");
    let db = dir.path().join("workspace.db");
    std::fs::rename(&db, &moved).unwrap();
    supervisor.run_due_restarts(&state);
    assert!(supervisor.watchdog.has_pending_restart());
    supervisor.tick(&state);
    assert!(state.metrics.history().is_empty());
    std::fs::rename(moved, db).unwrap();
    supervisor.run_due_restarts(&state);
    assert!(!supervisor.watchdog.has_pending_restart());
    supervisor.tick(&state);
    assert!(state.metrics.history().is_empty());
    thread::sleep(Duration::from_secs(1));
    supervisor.tick(&state);
    assert_eq!(state.metrics.history().len(), 1);
}

#[test]
fn watchdog_stability_window_tracks_repeated_crashes_and_respects_hold() {
    let policy =
        RestartPolicy::with_enabled(true, 2, Duration::from_secs(1), Duration::from_secs(2));
    let mut watchdog = Watchdog::new(policy);
    let now = Instant::now();
    assert!(matches!(
        watchdog.record_failure("node-a", now),
        crate::watchdog::RestartOutcome::Scheduled { attempt: 1, .. }
    ));
    let _ = watchdog.due_restarts(now + Duration::from_secs(2));
    watchdog.mark_restarted("node-a", now + Duration::from_secs(2));
    // Crash again before stability window expires -> attempt 2, NOT reset to 1.
    assert!(matches!(
        watchdog.record_failure("node-a", now + Duration::from_secs(10)),
        crate::watchdog::RestartOutcome::Scheduled { attempt: 2, .. }
    ));
    // Policy update with enabled=true keeps pending schedule.
    watchdog.update_policy(RestartPolicy::with_enabled(
        true,
        4,
        Duration::from_secs(1),
        Duration::from_secs(5),
    ));
    assert!(watchdog.has_pending_restart());
}

/// A workspace that cannot be read is not an empty workspace.
///
/// `nodes()` turned a failed read into an empty fleet, and every caller that
/// decides something from the list then acted on "there are no nodes": finished
/// processes were dropped without a journal entry, scheduled restarts were
/// cancelled, and the observation loop forgot everything it remembered.
#[test]
fn an_unreadable_workspace_is_not_an_empty_fleet() {
    let directory = tempfile::tempdir().unwrap();
    let (state, _node) = log_collection_state(directory.path());
    assert!(state.nodes().is_ok(), "a workspace that exists reads");

    std::fs::rename(
        directory.path().join("workspace.db"),
        directory.path().join("moved.db"),
    )
    .unwrap();

    assert!(
        state.nodes().is_err(),
        "a workspace whose file is gone must be an error, not an empty list"
    );
}

/// A read-only node that merely carries a dormant signer binding must launch
/// without a registered backend.
///
/// `launch_node` resolved the signer unconditionally, so the browser and the
/// watchdog refused to start a node the CLI had always started — the CLI asks
/// for a registry only when a duty actually signs, and both
/// `prepare_node_signer_launch` and `expected_config_context` already assume
/// the same. Two surfaces disagreeing about whether a node can start is the
/// worst kind of inconsistency.
#[test]
fn a_read_only_node_with_a_dormant_binding_does_not_need_a_registered_backend() {
    let directory = tempfile::tempdir().unwrap();
    let repository = Repository::open(directory.path().join("workspace.db")).unwrap();
    let binary = std::env::current_exe().unwrap();
    let active = repository
        .create_node(NewNode {
            name: "active node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary.clone(),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 30332,
            p2p_port: 30333,
            ws_port: None,
        })
        .unwrap();
    repository
        .update_node_status(&active.id, NodeStatus::Running, Some(4242))
        .unwrap();
    let target = repository
        .create_node(NewNode {
            name: "target node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: binary,
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 30332,
            p2p_port: 31333,
            ws_port: None,
        })
        .unwrap();
    let key = crate::signing::SignerKeyRef::new("absent-backend", "absent-key").unwrap();
    repository
        .set_node_signer_key(&target.id, Some(&key))
        .unwrap();

    let state = EngineState {
        repository,
        data_dir: directory.path().to_path_buf(),
        supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
        signer_registry: SignerRegistry::empty(),
        metrics: Arc::new(crate::metrics::MetricsStore::default()),
    };

    let error = launch_node(&state, &target, LaunchAction::Start)
        .expect_err("the port conflict still blocks the launch");
    let message = error.to_string();
    assert!(
        message.contains("overlaps with active active node RPC"),
        "the launch must be refused for its own reason, not for a backend a read-only duty never uses: {message}"
    );
}
/// A held node that the watchdog finds crashed is marked Error and left
/// alone. When that status write fails the row still says the node runs, so
/// the skip entry has to say the workspace could not record the stop rather
/// than reporting only that restarts are held.
#[test]
fn a_held_crash_whose_status_cannot_be_recorded_says_so_in_the_journal() {
    let directory = tempfile::tempdir().unwrap();
    let repository = Repository::open(directory.path().join("workspace.db")).unwrap();
    let created = repository
        .create_node(NewNode {
            name: "held node".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("/missing/neo-go"),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 22332,
            p2p_port: 22333,
            ws_port: None,
        })
        .unwrap();
    repository
        .update_node_status(&created.id, NodeStatus::Running, Some(4343))
        .unwrap();
    repository
        .hold_node_restarts(&created.id, "operator is editing", 1_700_000_000)
        .unwrap();
    let node = repository
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == created.id)
        .unwrap();
    rusqlite::Connection::open(directory.path().join("workspace.db"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER block_held_crash BEFORE UPDATE ON nodes
             WHEN NEW.status = 'error'
             BEGIN SELECT RAISE(ABORT, 'held crash refused by test'); END;",
        )
        .unwrap();
    let state = EngineState {
        repository: repository.clone(),
        data_dir: directory.path().to_path_buf(),
        supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
        signer_registry: SignerRegistry::empty(),
        metrics: Arc::new(crate::metrics::MetricsStore::default()),
    };
    let mut loop_state = LoopState::with_policy(
        RestartPolicy::with_enabled(true, 3, Duration::from_secs(1), Duration::from_secs(4)),
        false,
    );
    loop_state.schedule_restart(&state, &node, "crash detected");

    let event = repository
        .list_events(RuntimeEventFilter::of_kind(EventKind::WatchdogSkipped, 20))
        .unwrap()
        .into_iter()
        .next()
        .expect("the held crash must be journalled");
    assert_eq!(event.severity, crate::events::EventSeverity::Warning);
    assert!(
        event
            .message
            .contains("automatic restart is held for this node: operator is editing"),
        "the entry must still carry the hold reason: {}",
        event.message
    );
    assert!(
        event
            .message
            .contains("could not record that the node is not running"),
        "the entry must name the refused status write: {}",
        event.message
    );
    let after = repository
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == created.id)
        .unwrap();
    assert_eq!(
        after.status,
        NodeStatus::Running,
        "a refused status write leaves the row as it was"
    );
}

/// An outage entry whose journal write was refused is retried on later ticks
/// instead of being suppressed for the rest of the outage.
#[test]
fn an_unreported_policy_read_failure_is_retried_until_journalled() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let repository = Repository::open(directory.path().join("workspace.db"))?;
    let state = EngineState {
        repository,
        data_dir: directory.path().to_path_buf(),
        supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
        signer_registry: SignerRegistry::empty(),
        metrics: Arc::new(crate::metrics::MetricsStore::default()),
    };
    rusqlite::Connection::open(state.repository.db_path())?.execute(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        [],
    )?;
    let mut loop_state = LoopState::with_policy(crate::watchdog::default_restart_policy(), false);
    let count = || -> usize {
        state
            .repository
            .list_events(RuntimeEventFilter::of_kind(
                EventKind::WatchdogPolicyUnreadable,
                10,
            ))
            .map(|events| events.len())
            .unwrap_or(0)
    };
    loop_state.note_policy_read_failure(&state, &anyhow::anyhow!("policy unavailable"));
    assert_eq!(count(), 0);
    rusqlite::Connection::open(state.repository.db_path())?
        .execute_batch("DROP TRIGGER refuse_journal;")?;
    loop_state.note_policy_read_failure(&state, &anyhow::anyhow!("policy unavailable"));
    assert_eq!(
        count(),
        1,
        "the refused outage entry is retried once the journal works"
    );
    loop_state.note_policy_read_failure(&state, &anyhow::anyhow!("policy unavailable"));
    assert_eq!(count(), 1, "one entry per outage");
    Ok(())
}

#[test]
fn a_stopped_row_whose_dead_pid_cannot_be_cleared_is_retried_until_settled() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (state, node) = log_collection_state(directory.path());
    let repo = &state.repository;
    let binary = crate::stub_runtime::clean_late_runtime_binary();
    let node = repo.rebind_node_runtime(&node.id, binary, vec![])?;
    launch_node(&state, &node, LaunchAction::Start)?;
    let running = repo.node_by_name_or_id(&node.id)?;
    let pid = running.pid.expect("a launched node records its process");
    // Another controller asked for a stop; the process has not exited yet.
    repo.update_node_status(&node.id, NodeStatus::Stopped, Some(pid))?;
    rusqlite::Connection::open(repo.db_path())?.execute_batch(
        "CREATE TRIGGER refuse_pid_clear BEFORE UPDATE ON nodes WHEN NEW.status = 'stopped' AND NEW.pid IS NULL BEGIN SELECT RAISE(ABORT, 'pid clear unavailable test'); END",
    )?;
    let mut loop_state = LoopState::with_policy(
        RestartPolicy::with_enabled(true, 3, Duration::from_secs(1), Duration::from_secs(4)),
        false,
    );
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut reaped = false;
    while Instant::now() < deadline {
        loop_state.reconcile_exits(&state);
        let node_now = repo.node_by_name_or_id(&node.id)?;
        if !state.supervisor().is_managing(&node.id) && node_now.pid == Some(pid) {
            reaped = true;
        }
        if reaped
            && repo.list_recent_events(30)?.iter().any(|event| {
                event.kind == EventKind::NodeExited
                    && event
                        .message
                        .contains("could not clear its recorded process identity")
            })
        {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    assert!(reaped, "the process should have exited and been reaped");
    let events = repo.list_recent_events(30)?;
    let warning = events
        .iter()
        .find(|event| {
            event.kind == EventKind::NodeExited
                && event
                    .message
                    .contains("could not clear its recorded process identity")
        })
        .expect("the refusal is journalled");
    assert!(
        warning.message.contains("pid clear unavailable test"),
        "{}",
        warning.message
    );
    assert!(
        warning.message.contains("will retry"),
        "{}",
        warning.message
    );
    assert_eq!(
        repo.node_by_name_or_id(&node.id)?.pid,
        Some(pid),
        "the refused clear leaves the stale pid while the trigger stands"
    );
    rusqlite::Connection::open(repo.db_path())?.execute_batch("DROP TRIGGER refuse_pid_clear")?;
    loop_state.reconcile_exits(&state);
    let settled = repo.node_by_name_or_id(&node.id)?;
    assert_eq!(settled.status, NodeStatus::Stopped);
    assert_eq!(
        settled.pid, None,
        "the retry clears the recorded identity once the workspace accepts it"
    );
    loop_state.reconcile_exits(&state);
    assert_eq!(repo.node_by_name_or_id(&node.id)?.pid, None);
    Ok(())
}

#[test]
fn an_unrecorded_startup_recovery_is_retried_until_journalled() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let (state, node) = log_collection_state(directory.path());
    let repo = &state.repository;
    repo.update_node_status(&node.id, NodeStatus::Running, Some(4_294_967_290))?;
    rusqlite::Connection::open(repo.db_path())?.execute_batch(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
    )?;
    let pending = reconcile_startup(&state).expect("the refused recovery summary is kept");
    assert_eq!(pending.kind, EventKind::RuntimeRecovered);
    assert!(
        pending
            .message
            .contains("Recovered 1 stale runtime state records"),
        "{}",
        pending.message
    );
    assert_eq!(
        repo.node_by_name_or_id(&node.id)?.status,
        NodeStatus::Stopped
    );
    assert!(repo
        .list_recent_events(10)?
        .iter()
        .all(|event| event.kind != EventKind::RuntimeRecovered));

    let mut loop_state = LoopState::with_policy(
        RestartPolicy::with_enabled(true, 3, Duration::from_secs(1), Duration::from_secs(4)),
        false,
    );
    loop_state.pending_startup_event = Some(pending);
    loop_state.record_pending_startup_event(&state);
    assert!(
        loop_state.pending_startup_event.is_some(),
        "the refused entry stays pending"
    );
    assert!(repo
        .list_recent_events(10)?
        .iter()
        .all(|event| event.kind != EventKind::RuntimeRecovered));

    rusqlite::Connection::open(repo.db_path())?.execute_batch("DROP TRIGGER refuse_journal")?;
    loop_state.record_pending_startup_event(&state);
    assert!(loop_state.pending_startup_event.is_none());
    let events = repo.list_recent_events(10)?;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RuntimeRecovered)
            .count(),
        1,
        "the retried entry lands once"
    );
    loop_state.record_pending_startup_event(&state);
    let events = repo.list_recent_events(10)?;
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == EventKind::RuntimeRecovered)
            .count(),
        1,
        "a later tick writes no duplicate"
    );
    Ok(())
}
