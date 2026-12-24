use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use super::*;
use crate::{
    observe::{NotSampled, Observation, SampleClass},
    repository::Repository,
    rpc_health::RpcHealthMonitorPolicy,
    signing::SignerRegistry,
    supervisor::ProcessSupervisor,
    types::{Network, NewNode, NodeStatus, NodeType},
};

pub(super) fn workspace(directory: &std::path::Path) -> EngineState {
    let repository = Repository::open(directory.join("workspace.db")).unwrap();
    EngineState {
        repository,
        data_dir: directory.to_path_buf(),
        supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
        signer_registry: SignerRegistry::empty(),
        metrics: Arc::new(crate::metrics::MetricsStore::default()),
    }
}

/// A node marked running, so the pass will consider it. `rpc_port` decides
/// whether it can be asked anything at all.
fn running_node(
    state: &EngineState,
    name: &str,
    node_type: NodeType,
    rpc_port: u16,
    p2p_port: u16,
) -> NodeConfig {
    let node = state
        .repository
        .create_node(NewNode {
            name: name.to_string(),
            node_type,
            network: Network::Private,
            binary_path: PathBuf::from("/opt/neo/node"),
            args: Vec::new(),
            runtime_version: "0.122".to_string(),
            storage_engine: node_type.default_storage_engine(),
            rpc_port,
            p2p_port,
            ws_port: None,
        })
        .unwrap();
    state
        .repository
        .update_node_status(&node.id, NodeStatus::Running, Some(4321))
        .unwrap();
    state
        .repository
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|stored| stored.id == node.id)
        .unwrap()
}

// Most storage fixtures supply a prebuilt round. Use the same one-shot
// connection as the live loop without issuing any RPC.
fn record_round(
    state: &EngineState,
    nodes: &[NodeConfig],
    samples: &[NodeSample],
    observation: &mut ObservationState,
) -> RoundWrites {
    let writer = state.repository.observation_snapshot().unwrap().writer;
    super::record_round(state, writer, nodes, samples, observation)
}

fn record(
    state: &EngineState,
    node: &NodeConfig,
    sample: &NodeSample,
    observation: &mut ObservationState,
) {
    record_round(
        state,
        std::slice::from_ref(node),
        std::slice::from_ref(sample),
        observation,
    );
}

fn answered_head(node: &NodeConfig, height: u64) -> NodeSample {
    let mut sample = NodeSample::not_observable(&node.id, 1_770_000_000);
    sample.endpoint = format!("http://127.0.0.1:{}", node.rpc_port);
    sample.head_ok = true;
    sample.head_latency_ms = Some(7);
    sample.block_height = Observation::Known(
        height,
        crate::observe::Evidence::recorded(
            head_method(node.node_type.family()),
            "result",
            height.to_string(),
            &sample.endpoint,
            1_770_000_000,
        ),
    );
    sample
}

/// The bug that made this rewrite necessary, pinned in the compatibility layer.
///
/// The probe this replaces called `getversion` and `getblockcount` and derived
/// status from how many of the two answered. A Neo X node implements neither
/// spelling, so a node serving every request put to it read as `Degraded`
/// forever. Here the node answered its liveness call, and that is the whole
/// question — the classes that were not due carry no verdict.
#[test]
fn a_node_that_answered_is_healthy_even_when_nothing_else_was_asked() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "neox-1", NodeType::NeoXGeth, 8545, 30303);

    let sample = answered_head(&node, 4_002);
    assert!(
        !sample.client_version.is_known(),
        "the identity class was not due this round"
    );

    let report = legacy_report(&node, &sample);
    assert_eq!(report.status, RpcHealthStatus::Healthy);
    assert_eq!(report.block_count, Some(4_002));
    assert_eq!(report.version, None);
}

#[test]
fn invalid_counts_do_not_announce_healthy_until_a_usable_count_arrives() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "bad-count", NodeType::NeoRs, 10332, 10333);
    let mut observation = ObservationState::default();
    let valid = answered_head(&node, u64::from(u32::MAX));
    let mut bad = valid.clone();
    bad.block_height = Observation::Unknown(NotSampled::CallFailed {
        method: "getblockcount",
        detail: "invalid fixture-private".into(),
    });
    let report = legacy_report(&node, &bad);
    assert!(bad.head_ok && !report.methods[0].ok);
    assert_eq!(report.status, RpcHealthStatus::Degraded);
    assert_eq!(report.block_count, None);
    assert!(!report.message().contains("fixture-private"));
    for sample in [&bad, &bad, &valid] {
        record(&state, &node, sample, &mut observation);
    }
    let rows = state.repository.list_rpc_health(&node.id, 3).unwrap();
    assert_eq!(rows[0].status, RpcHealthStatus::Healthy);
    assert_eq!(rows[0].block_count, Some(u64::from(u32::MAX)));
    assert!(rows[1..]
        .iter()
        .all(|row| row.status == RpcHealthStatus::Degraded));
    let events = state.repository.list_all_events().unwrap();
    let rpc: Vec<_> = events
        .iter()
        .filter(|e| e.kind == EventKind::RpcHealthChecked)
        .collect();
    assert_eq!(rpc.len(), 2);
    assert_eq!(rpc[0].severity, EventSeverity::Info);
    assert_eq!(rpc[1].severity, EventSeverity::Warning);
    assert!(rpc[1].message.contains("block count unavailable"));
}

/// A failure report has to name the call that was actually made. Neo X is asked
/// `eth_blockNumber`; blaming `getblockcount` would send an operator to check a
/// method their client does not have.
#[test]
fn a_failure_names_the_method_the_family_was_actually_asked() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let neox = running_node(&state, "neox-1", NodeType::NeoXGeth, 8545, 30303);
    let neo_n3 = running_node(&state, "n3-1", NodeType::NeoGo, 10332, 10333);

    let down = |node: &NodeConfig| {
        let sample = NodeSample::unreachable(
            &node.id,
            1_770_000_000,
            format!("http://127.0.0.1:{}", node.rpc_port),
            NotSampled::CallFailed {
                method: head_method(node.node_type.family()),
                detail: "connection refused".to_string(),
            },
        );
        legacy_report(node, &sample)
    };

    let evm = down(&neox);
    assert_eq!(evm.status, RpcHealthStatus::Unreachable);
    assert_eq!(evm.methods[0].method, "eth_blockNumber");
    assert!(
        evm.message().contains("connection refused"),
        "the sampler's own reason must survive: {}",
        evm.message()
    );

    let n3 = down(&neo_n3);
    assert_eq!(n3.methods[0].method, "getblockcount");
}

/// One round, both tables, from the same evidence — so the new health surface
/// and the console's existing RPC panel cannot tell an operator two different
/// stories about the same moment.
#[test]
fn a_pass_writes_the_round_and_its_compatibility_row_together() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    // Port 1 is not listening, so the call is refused immediately rather than
    // spending the policy timeout.
    let node = running_node(&state, "n3-1", NodeType::NeoGo, 1, 10333);

    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);

    let sample = state
        .repository
        .latest_node_sample(&node.id)
        .unwrap()
        .expect("the pass records what it learned");
    assert!(!sample.head_ok);
    assert!(
        !sample.block_height.is_known(),
        "a refused call must not produce a height"
    );

    let legacy = state
        .repository
        .latest_rpc_health(&node.id)
        .unwrap()
        .expect("the compatibility row is written from the same round");
    assert_eq!(legacy.status, RpcHealthStatus::Unreachable);
    assert_eq!(legacy.block_count, None);

    assert_eq!(
        observation.scheduler.consecutive_failures(&node.id),
        1,
        "the pass must tell the scheduler to back off"
    );
}

/// "We cannot ask this node" is not "this node did not answer". The probe this
/// replaces skipped RPC-less nodes entirely, and writing an endpoint-less
/// `unreachable` row for one would turn a configuration fact into an outage on
/// every surface that still reads the old table.
#[test]
fn a_node_with_no_rpc_port_is_recorded_without_being_called_unreachable() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "consensus-1", NodeType::NeoGo, 0, 10333);

    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);

    let sample = state
        .repository
        .latest_node_sample(&node.id)
        .unwrap()
        .expect("the node is still recorded, so its row says why it is blank");
    assert!(sample.endpoint.is_empty());
    assert!(sample
        .block_height
        .render(|height| height.to_string())
        .contains("RPC is disabled"));

    assert!(
        state
            .repository
            .latest_rpc_health(&node.id)
            .unwrap()
            .is_none(),
        "an RPC-less node must not appear in the RPC health table at all"
    );
}

/// One round that got no answer is a blip. It used to write a Critical journal
/// entry — and reach a webhook — while the health state machine was still
/// waiting for three consecutive failures before it would call the node
/// unreachable, so the two surfaces disagreed about the same moment.
#[test]
fn a_blip_is_not_journalled_but_a_sustained_outage_is_announced_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "n3-1", NodeType::NeoGo, 1, 10333);
    let down = || {
        NodeSample::unreachable(
            &node.id,
            1_770_000_000,
            format!("http://127.0.0.1:{}", node.rpc_port),
            NotSampled::CallFailed {
                method: head_method(node.node_type.family()),
                detail: "connection refused".to_string(),
            },
        )
    };
    let journalled = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::RpcHealthChecked)
            .collect::<Vec<_>>()
    };

    let mut observation = ObservationState::default();
    let now = Instant::now();
    observation
        .scheduler
        .record(&node.id, &[SampleClass::Head], now, false);
    record(&state, &node, &down(), &mut observation);

    assert!(
        journalled(&state).is_empty(),
        "a single failed round must not reach the journal"
    );
    assert!(
        state
            .repository
            .latest_rpc_health(&node.id)
            .unwrap()
            .is_some(),
        "the compatibility row is still written every round"
    );

    // The outage persists.
    observation
        .scheduler
        .record(&node.id, &[SampleClass::Head], now, false);
    observation
        .scheduler
        .record(&node.id, &[SampleClass::Head], now, false);
    record(&state, &node, &down(), &mut observation);

    let events = journalled(&state);
    assert_eq!(
        events.len(),
        1,
        "a sustained outage is announced: {events:?}"
    );
    assert_eq!(events[0].severity, crate::events::EventSeverity::Critical);

    // ...and not on every later round.
    observation
        .scheduler
        .record(&node.id, &[SampleClass::Head], now, false);
    record(&state, &node, &down(), &mut observation);
    assert_eq!(journalled(&state).len(), 1);
}

#[test]
fn an_idle_inventory_keeps_order_but_drops_removed_and_stopped_sources() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let template = running_node(&state, "fixture", NodeType::NeoGo, 0, 20333);
    let mut nodes = ["b", "a", "c"].map(|id| {
        let mut node = template.clone();
        node.id = id.to_owned();
        node
    });
    let mut observation = ObservationState::default();
    let pass = |obs: &mut ObservationState, nodes: &[NodeConfig]| {
        obs.sync_membership(nodes);
        let running = nodes.iter().filter(|n| n.status.is_running());
        let policy = ObservationPolicy::default();
        let due = obs.scheduler.plan_pass(running.clone(), &policy);
        run_pass_for(&mut obs.scheduler, running, due, policy.probe_timeout, 100)
            .samples
            .into_iter()
            .map(|sample| sample.node_id)
            .collect::<Vec<_>>()
    };

    // No ports: the first pass marks every instance unobservable, and
    // stable instances have no work until their source changes.
    assert_eq!(pass(&mut observation, &nodes), ["b", "a", "c"]);
    for node in &nodes {
        observation
            .announced_rpc_health
            .insert(node.id.clone(), Some(RpcHealthStatus::Healthy));
    }
    nodes.swap(0, 2);
    assert!(pass(&mut observation, &nodes).is_empty());
    assert!(pass(&mut observation, &nodes).is_empty());
    assert_eq!(observation.announced_rpc_health.len(), 3);

    nodes[1].id = "d".into();
    assert_eq!(pass(&mut observation, &nodes), ["d"]);
    assert_eq!(observation.scheduler.consecutive_failures("a"), 0);
    assert!(!observation.announced_rpc_health.contains_key("a"));
    assert_eq!(observation.announced_rpc_health.len(), 2);
    nodes[0].pid = Some(9999);
    nodes[2].network = Network::Mainnet;
    assert_eq!(pass(&mut observation, &nodes), ["c", "b"]);
    nodes[2].network = Network::Testnet;
    nodes[1].node_type = NodeType::NeoRs;
    assert_eq!(pass(&mut observation, &nodes), ["d", "b"]);
    nodes[0].status = NodeStatus::Starting;
    nodes[1].status = NodeStatus::Stopped;
    nodes[2].status = NodeStatus::Error;
    assert!(pass(&mut observation, &nodes).is_empty());
    for node in &mut nodes {
        assert_eq!(observation.scheduler.consecutive_failures(&node.id), 0);
        node.status = NodeStatus::Running;
    }
    assert_eq!(pass(&mut observation, &nodes), ["c", "d", "b"]);
    assert!(pass(&mut observation, &[]).is_empty());
    assert!(observation.known.is_empty());
    assert!(observation.announced_rpc_health.is_empty());
}

#[test]
fn an_unreadable_inventory_does_not_reset_idle_sampling_or_announcements() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "fixture", NodeType::NeoGo, 0, 20333);
    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);
    observation
        .announced_rpc_health
        .insert(node.id.clone(), Some(RpcHealthStatus::Healthy));
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    for status in ["invalid-fixture", "running"] {
        db.execute("UPDATE nodes SET status=?1", [status]).unwrap();
        let snapshot = state.repository.observation_snapshot().unwrap();
        assert_eq!(snapshot.nodes.is_ok(), status == "running");
        assert_eq!(state.repository.list_nodes().ok(), snapshot.nodes.ok());
        observe_once(&state, &mut observation);
        assert!(!observation.policy_read_failing);
        assert_eq!(observation.known, std::slice::from_ref(&node.id));
        assert_eq!(observation.scheduler.consecutive_failures(&node.id), 1);
        assert_eq!(
            observation.announced_rpc_health[&node.id],
            Some(RpcHealthStatus::Healthy)
        );
        assert_eq!(
            state
                .repository
                .recent_node_samples(&node.id, 5)
                .unwrap()
                .len(),
            1
        );
    }
}

#[test]
fn a_recovered_policy_with_bad_node_rows_preserves_the_previous_fleet() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let state = workspace(dir.path());
    let node = running_node(&state, "fixture", NodeType::NeoGo, 0, 20333);
    let mut observation = ObservationState::default();
    observation.sync_membership(std::slice::from_ref(&node));
    observation
        .scheduler
        .record(&node.id, &[SampleClass::Head], Instant::now(), false);
    observation
        .announced_rpc_health
        .insert(node.id.clone(), Some(RpcHealthStatus::Healthy));
    let db = rusqlite::Connection::open(dir.path().join("workspace.db"))?;
    db.execute_batch(
        "INSERT OR REPLACE INTO workspace_settings(key,value)
         VALUES ('rpc_health_monitor.enabled',x'00');
         UPDATE nodes SET id = '../not-a-node';",
    )?;
    observe_once(&state, &mut observation);
    assert!(observation.policy_read_failing);
    db.execute(
        "UPDATE workspace_settings SET value='true' WHERE key='rpc_health_monitor.enabled'",
        [],
    )?;
    for damage in ["id = '../not-a-node'", "id = 'fixture', args = x'ff'"] {
        db.execute(&format!("UPDATE nodes SET {damage}"), [])?;
        let snapshot = state.repository.observation_snapshot()?;
        assert!(snapshot.nodes.is_err());
        observe_once(&state, &mut observation);
        assert!(!observation.policy_read_failing);
        assert_eq!(observation.known, std::slice::from_ref(&node.id));
        assert_eq!(observation.scheduler.consecutive_failures(&node.id), 1);
        assert_eq!(
            observation.announced_rpc_health[&node.id],
            Some(RpcHealthStatus::Healthy)
        );
        assert!(observation.last_evaluation.is_none());
    }
    let events: Vec<_> = state
        .repository
        .list_all_events()?
        .into_iter()
        .filter(|event| event.kind == EventKind::RpcHealthMonitorPolicyUnreadable)
        .collect();
    assert_eq!(events.len(), 2);
    assert!(events
        .iter()
        .any(|event| event.severity == EventSeverity::Info));
    db.execute("DELETE FROM nodes", [])?;
    assert!(state.repository.observation_snapshot()?.nodes?.is_empty());
    observe_once(&state, &mut observation);
    assert!(observation.known.is_empty());
    assert!(observation.announced_rpc_health.is_empty());
    assert_eq!(observation.scheduler.consecutive_failures(&node.id), 0);
    assert!(observation.last_evaluation.is_some());
    Ok(())
}

#[test]
fn disabling_observation_forgets_old_sources_without_reading_the_fleet() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "n3-1", NodeType::NeoGo, 0, 10333);
    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);
    assert_eq!(observation.known, vec![node.id.clone()]);
    assert!(observation.last_evaluation.is_some());
    observation
        .announced_rpc_health
        .insert(node.id.clone(), None);

    let toggle = |enabled| {
        state
            .repository
            .save_rpc_health_monitor_policy(RpcHealthMonitorPolicy {
                enabled,
                interval_seconds: 30,
            })
            .unwrap();
    };
    toggle(false);
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute("ALTER TABLE nodes RENAME TO unavailable_nodes", [])
        .unwrap();
    let snapshot = state.repository.observation_snapshot().unwrap();
    assert!(!snapshot.monitor.enabled);
    assert!(snapshot.nodes.unwrap().is_empty());
    observe_once(&state, &mut observation);
    observe_once(&state, &mut observation);
    assert!(observation.known.is_empty());
    assert!(observation.announced_rpc_health.is_empty());
    assert!(observation.last_evaluation.is_none());

    toggle(true);
    let snapshot = state.repository.observation_snapshot().unwrap();
    assert!(snapshot.monitor.enabled);
    assert!(snapshot.nodes.is_err());
    observe_once(&state, &mut observation);
    assert!(!observation.policy_read_failing);
    assert!(observation.last_evaluation.is_none());
    db.execute("ALTER TABLE unavailable_nodes RENAME TO nodes", [])
        .unwrap();
    observe_once(&state, &mut observation);
    assert_eq!(observation.known, vec![node.id]);
    assert!(observation.last_evaluation.is_some());
}

/// Turning monitoring off in Settings has to actually stop the traffic. A
/// policy the workspace offers but does not honour is worse than no policy.
#[test]
fn a_disabled_monitor_policy_stops_the_pass() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "n3-1", NodeType::NeoGo, 1, 10333);
    state
        .repository
        .save_rpc_health_monitor_policy(RpcHealthMonitorPolicy {
            enabled: false,
            interval_seconds: 30,
        })
        .unwrap();

    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);

    assert!(state
        .repository
        .latest_node_sample(&node.id)
        .unwrap()
        .is_none());
    assert!(state
        .repository
        .latest_rpc_health(&node.id)
        .unwrap()
        .is_none());
}

/// A stopped node is not asked. Its state is already known from the process
/// table, and polling it would spend a timeout per round to learn nothing.
#[test]
fn a_stopped_node_is_not_polled() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "n3-1", NodeType::NeoGo, 1, 10333);
    state
        .repository
        .update_node_status(&node.id, NodeStatus::Stopped, None)
        .unwrap();

    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);

    assert!(state
        .repository
        .latest_node_sample(&node.id)
        .unwrap()
        .is_none());
}

/// Deleting a node must not leave its id in the scheduler's maps for the life
/// of the process — and the cleanup has to happen even while monitoring is off,
/// which is precisely when nothing else would notice the node is gone.
#[test]
fn a_deleted_node_is_forgotten_even_with_monitoring_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "n3-1", NodeType::NeoGo, 1, 10333);

    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);
    assert_eq!(observation.known, vec![node.id.clone()]);

    state
        .repository
        .save_rpc_health_monitor_policy(RpcHealthMonitorPolicy {
            enabled: false,
            interval_seconds: 30,
        })
        .unwrap();
    state
        .repository
        .update_node_status(&node.id, NodeStatus::Stopped, None)
        .unwrap();
    state.repository.delete_node(&node.id).unwrap();
    observe_once(&state, &mut observation);

    assert!(observation.known.is_empty());
    assert_eq!(observation.scheduler.consecutive_failures(&node.id), 0);
}

/// The whole pass hangs off one read. When that read fails the loop does
/// nothing at all — no sampling, no fleet verdict, no block cache, NeoFS,
/// backfill or consistency check — and it used to say nothing, so the console
/// kept showing the last values as if they were current.
#[test]
fn an_unreadable_monitor_policy_stops_the_pass_and_says_so_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "n3-1", NodeType::NeoGo, 1, 10333);

    // A stored setting this build cannot decode: the write lands, the read
    // fails, and every other writer in the workspace keeps working.
    let unreadable_setting =
        "INSERT INTO workspace_settings (key, value) VALUES ('rpc_health_monitor.enabled', x'00')
         ON CONFLICT(key) DO UPDATE SET value = excluded.value";
    let readable_setting =
        "UPDATE workspace_settings SET value = 'true' WHERE key = 'rpc_health_monitor.enabled'";
    // `Repository::connection` is private to the repository module, so the
    // setting is written through the workspace file itself.
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute(unreadable_setting, []).unwrap();

    // The kind carries both ends of an outage: the warning that says the
    // read failed and the information entry that says it works again.
    let journalled = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::RpcHealthMonitorPolicyUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Warning)
            .collect::<Vec<_>>()
    };
    let recovered = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::RpcHealthMonitorPolicyUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Info)
            .collect::<Vec<_>>()
    };

    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);
    observe_once(&state, &mut observation);

    let events = journalled(&state);
    assert_eq!(
        events.len(),
        1,
        "a pass that keeps failing must say so once, not once a second: {events:?}"
    );
    assert_eq!(events[0].severity, crate::events::EventSeverity::Warning);
    assert!(
        events[0].message.contains("sampled nothing"),
        "the entry must say what did not run: {}",
        events[0].message
    );
    assert!(
        state
            .repository
            .latest_node_sample(&node.id)
            .unwrap()
            .is_none(),
        "a pass that could not read its policy must not sample"
    );

    // The read recovers, and the journal says the outage ended: an entry
    // that only says a read failed leaves a reader unable to tell a monitor
    // that is still broken from one that recovered.
    db.execute(readable_setting, []).unwrap();
    observe_once(&state, &mut observation);
    let recoveries = recovered(&state);
    assert_eq!(
        recoveries.len(),
        1,
        "a recovered read must be journalled once: {recoveries:?}"
    );
    assert!(
        recoveries[0].message.contains("observation resumes"),
        "the entry must say what resumes: {}",
        recoveries[0].message
    );

    db.execute(unreadable_setting, []).unwrap();
    observe_once(&state, &mut observation);

    assert_eq!(
        journalled(&state).len(),
        2,
        "a failure after a recovery is a new failure"
    );
}

/// The evaluation reads the stored verdicts once, and every surface — the
/// attention queue, the fleet list, the node page — reads them back as
/// current. When that read fails the round judges nothing, and it used to
/// say nothing, so a workspace whose health table this build cannot decode
/// kept showing whatever it last believed.
#[test]
fn an_unreadable_health_table_stops_the_verdict_and_says_so_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "n3-1", NodeType::NeoGo, 1, 10333);

    // A verdict written by a build that knows a state this one does not. The
    // read refuses it rather than defaulting it, and every other writer in
    // the workspace keeps working.
    let unknown_state =
        "INSERT INTO node_health_state (node_id, state, since_unix, evaluated_at_unix,
                reason, scope, cause, next_label, next_href)
         VALUES (?1, 'a-state-this-build-does-not-know', 1, 1, 'stored by a newer build',
                NULL, NULL, 'none', NULL)
         ON CONFLICT(node_id) DO UPDATE SET state = excluded.state";
    let known_state = "UPDATE node_health_state SET state = 'healthy' WHERE node_id = ?1";
    // `Repository::connection` is private to the repository module, so the row
    // is written through the workspace file itself.
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute(unknown_state, rusqlite::params![node.id])
        .unwrap();

    let journalled = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::NodeHealthUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Warning)
            .collect::<Vec<_>>()
    };
    let recovered = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::NodeHealthUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Info)
            .collect::<Vec<_>>()
    };

    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);
    // Evaluation runs on the monitoring interval, so the next round is not
    // due yet; make it due rather than waiting for it.
    observation.last_evaluation = None;
    observe_once(&state, &mut observation);

    let events = journalled(&state);
    assert_eq!(
        events.len(),
        1,
        "a round that keeps failing must say so once, not once an interval: {events:?}"
    );
    assert_eq!(events[0].severity, crate::events::EventSeverity::Warning);
    assert!(
        events[0].message.contains("judged nothing"),
        "the entry must say what did not run: {}",
        events[0].message
    );
    assert!(
        state
            .repository
            .list_all_events()
            .unwrap()
            .iter()
            .all(|event| event.kind != EventKind::NodeHealthChanged),
        "a round that could not read the verdicts must not write one"
    );

    // The read recovers, and the journal says the outage ended.
    db.execute(known_state, rusqlite::params![node.id]).unwrap();
    observation.last_evaluation = None;
    observe_once(&state, &mut observation);
    assert_eq!(
        journalled(&state).len(),
        1,
        "a recovered read is not a new failure"
    );
    let recoveries = recovered(&state);
    assert_eq!(
        recoveries.len(),
        1,
        "a recovered read must be journalled once: {recoveries:?}"
    );
    assert!(
        recoveries[0].message.contains("fleet evaluation resumes"),
        "the entry must say what resumes: {}",
        recoveries[0].message
    );

    db.execute(unknown_state, rusqlite::params![node.id])
        .unwrap();
    observation.last_evaluation = None;
    observe_once(&state, &mut observation);
    assert_eq!(
        journalled(&state).len(),
        2,
        "a failure after a recovery is a new failure"
    );
}

/// The scheduling read and the per-wake read that starts a comparison both hang
/// off the private lab membership. When that table cannot be read the round
/// starts no comparison at all, and it used to say nothing — so the audit
/// progress and chain dispute answers kept coming from records nothing was
/// refreshing, and the compare page still promised automatic retries.
#[test]
fn an_unreadable_lab_table_stops_the_comparisons_and_says_so_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let left = running_node(&state, "n3-left", NodeType::NeoGo, 1, 10333);
    let _right = running_node(&state, "n3-right", NodeType::NeoGo, 2, 10334);
    let nodes = state.nodes().unwrap();
    let now = 1_770_000_000;

    // A membership row this build cannot decode: the write lands, the read
    // fails, and every other writer in the workspace keeps working. The
    // profile stays valid so only the lab group read is broken.
    let unreadable_magic =
        "INSERT INTO lab_members (node_id, magic, position, profile, wallet_digest)
         VALUES (?1, 5000000000, 0,
                '{\"network_magic\":123,\"seed_nodes\":[],\"validators_count\":0,
                \"committee_public_keys\":[],\"consensus_enabled\":false}', NULL)";
    let readable_magic = "UPDATE lab_members SET magic = 123 WHERE node_id = ?1";
    let broken_again = "UPDATE lab_members SET magic = 5000000000 WHERE node_id = ?1";
    // `Repository::connection` is private to the repository module, so the row
    // is written through the workspace file itself.
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();

    let journalled = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::LabGroupsUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Warning)
            .collect::<Vec<_>>()
    };
    let recovered = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::LabGroupsUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Info)
            .collect::<Vec<_>>()
    };

    let mut observation = ObservationState::default();
    // A healthy scheduling pass leaves a pair to compare, which is what makes
    // the per-wake read that starts a comparison run at all.
    observation.consistency.tick(&state, &nodes, now, None);
    assert_eq!(
        journalled(&state).len(),
        0,
        "a readable lab table says nothing"
    );

    db.execute(unreadable_magic, rusqlite::params![left.id])
        .unwrap();
    for _ in 0..2 {
        observation
            .consistency
            .poll(&state, &nodes, &observation.scheduler);
    }

    let events = journalled(&state);
    assert_eq!(
        events.len(),
        1,
        "an outage must say so once, not once a second: {events:?}"
    );
    assert_eq!(events[0].severity, crate::events::EventSeverity::Warning);
    assert!(
        events[0].message.contains("started no chain comparison"),
        "the entry must say what did not run: {}",
        events[0].message
    );
    assert!(
        state
            .repository
            .list_all_events()
            .unwrap()
            .iter()
            .all(|event| event.kind != EventKind::ChainComparisonChanged),
        "a round that could not read the lab table must not start a comparison"
    );

    // The scheduling read fails too, and must not repeat the entry.
    observation.consistency.tick(&state, &nodes, now, None);
    assert_eq!(journalled(&state).len(), 1);

    // The read recovers, and the journal says the outage ended.
    db.execute(readable_magic, rusqlite::params![left.id])
        .unwrap();
    observation.consistency.tick(&state, &nodes, now, None);
    assert_eq!(
        journalled(&state).len(),
        1,
        "a recovered read is not a new failure"
    );
    let recoveries = recovered(&state);
    assert_eq!(
        recoveries.len(),
        1,
        "a recovered read must be journalled once: {recoveries:?}"
    );
    assert!(
        recoveries[0].message.contains("chain comparison resumes"),
        "the entry must say what resumes: {}",
        recoveries[0].message
    );

    db.execute(broken_again, rusqlite::params![left.id])
        .unwrap();
    observation.consistency.tick(&state, &nodes, now, None);
    assert_eq!(
        journalled(&state).len(),
        2,
        "a failure after a recovery is a new failure"
    );
}

/// The validator view and the consensus witness schedule both hang off the
/// recorded duties. When that table cannot be read the round judges no
/// validator at all, and it used to say nothing — so a workspace whose duties
/// this build cannot decode kept showing the last validator verdicts and
/// scheduled no witness check, with nothing in the journal to say so.
#[test]
fn an_unreadable_duty_table_stops_the_validator_verdicts_and_says_so_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "n3-1", NodeType::NeoGo, 1, 10333);

    // A duty row this build cannot decode: the write lands, the read fails,
    // and every other writer in the workspace keeps working.
    let unreadable_role = "INSERT INTO node_roles (node_id, role) VALUES (?1, x'00')";
    let readable_role = "UPDATE node_roles SET role = 'validator' WHERE node_id = ?1";
    let broken_again = "UPDATE node_roles SET role = x'00' WHERE node_id = ?1";
    // `Repository::connection` is private to the repository module, so the row
    // is written through the workspace file itself.
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute(unreadable_role, rusqlite::params![node.id])
        .unwrap();

    let journalled = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::NodeRolesUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Warning)
            .collect::<Vec<_>>()
    };
    let recovered = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::NodeRolesUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Info)
            .collect::<Vec<_>>()
    };

    let mut observation = ObservationState::default();
    observe_once(&state, &mut observation);
    // Evaluation runs on the monitoring interval, so the next round is not
    // due yet; make it due rather than waiting for it.
    observation.last_evaluation = None;
    observe_once(&state, &mut observation);

    let events = journalled(&state);
    assert_eq!(
        events.len(),
        1,
        "an outage must say so once, not once an interval: {events:?}"
    );
    assert_eq!(events[0].severity, crate::events::EventSeverity::Warning);
    assert!(
        events[0].message.contains("judged no validator"),
        "the entry must say what did not run: {}",
        events[0].message
    );
    assert!(
        state
            .repository
            .list_all_events()
            .unwrap()
            .iter()
            .all(|event| event.kind != EventKind::ConsensusHealthChanged),
        "a round that could not read the duties must not write a validator verdict"
    );

    // The read recovers, and the journal says the outage ended.
    db.execute(readable_role, rusqlite::params![node.id])
        .unwrap();
    observation.last_evaluation = None;
    observe_once(&state, &mut observation);
    assert_eq!(
        journalled(&state).len(),
        1,
        "a recovered read is not a new failure"
    );
    let recoveries = recovered(&state);
    assert_eq!(
        recoveries.len(),
        1,
        "a recovered read must be journalled once: {recoveries:?}"
    );
    assert!(
        recoveries[0].message.contains("validator verdicts"),
        "the entry must say what resumes: {}",
        recoveries[0].message
    );

    db.execute(broken_again, rusqlite::params![node.id])
        .unwrap();
    observation.last_evaluation = None;
    observe_once(&state, &mut observation);
    assert_eq!(
        journalled(&state).len(),
        2,
        "a failure after a recovery is a new failure"
    );
}

/// The scheduling pass hangs off one read of the watched nodes. When that
/// read fails no identity check is scheduled and none is pruned, and it used
/// to say so only in the log — so the retained membership results kept
/// answering the identity questions an agent asks as if they were current.
#[test]
fn an_unreadable_identity_target_list_stops_the_checks_and_says_so_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let _node = running_node(&state, "n3-1", NodeType::NeoGo, 1, 10333);
    let nodes = state.nodes().unwrap();
    let now = 1_770_000_000;

    // A workspace whose watch table this build cannot read: the table is
    // gone, which is what a schema written by another build looks like from
    // here. Dropping it disturbs nothing else — the journal and its alert
    // trigger read the settings table, not this one.
    let unreadable_watch = "DROP TABLE identity_watches";
    let readable = "CREATE TABLE identity_watches (
            node_id TEXT NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
            duty TEXT NOT NULL, fingerprint TEXT NOT NULL,
            PRIMARY KEY(node_id,duty,fingerprint))";
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();

    let journalled = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::IdentityTargetsUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Warning)
            .collect::<Vec<_>>()
    };
    let recovered = |state: &EngineState| {
        state
            .repository
            .list_all_events()
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == EventKind::IdentityTargetsUnreadable)
            .filter(|event| event.severity == crate::events::EventSeverity::Info)
            .collect::<Vec<_>>()
    };

    let mut observation = ObservationState::default();
    observation.consistency.tick(&state, &nodes, now, None);
    assert_eq!(
        journalled(&state).len(),
        0,
        "a readable target list says nothing"
    );

    db.execute(unreadable_watch, []).unwrap();
    observation.consistency.tick(&state, &nodes, now, None);
    observation.consistency.tick(&state, &nodes, now, None);

    let events = journalled(&state);
    assert_eq!(
        events.len(),
        1,
        "an outage must say so once, not once an interval: {events:?}"
    );
    assert_eq!(events[0].severity, crate::events::EventSeverity::Warning);
    assert!(
        events[0].message.contains("scheduled no identity check"),
        "the entry must say what did not run: {}",
        events[0].message
    );

    // The read recovers, and the journal says the outage ended.
    db.execute(readable, []).unwrap();
    observation.consistency.tick(&state, &nodes, now, None);
    assert_eq!(
        journalled(&state).len(),
        1,
        "a recovered read is not a new failure"
    );
    let recoveries = recovered(&state);
    assert_eq!(
        recoveries.len(),
        1,
        "a recovered read must be journalled once: {recoveries:?}"
    );
    assert!(
        recoveries[0].message.contains("identity checks resume"),
        "the entry must say what resumes: {}",
        recoveries[0].message
    );

    db.execute(unreadable_watch, []).unwrap();
    observation.consistency.tick(&state, &nodes, now, None);
    assert_eq!(
        journalled(&state).len(),
        2,
        "a failure after a recovery is a new failure"
    );
}

#[test]
fn automatic_policy_snapshot_matches_manual_reads_and_recovers_from_a_bad_budget() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    let mut observation = ObservationState::default();
    db.execute_batch(
        "INSERT OR REPLACE INTO workspace_settings(key, value) VALUES
         ('rpc_health_monitor.enabled','false'), ('rpc_health_monitor.interval_seconds','99'),
         ('observation.max_nodes_per_tick','3'), ('observation.probe_timeout_seconds',x'00')",
    )
    .unwrap();
    observe_once(&state, &mut observation);
    observe_once(&state, &mut observation);
    assert!(observation.policy_read_failing);
    db.execute(
        "UPDATE workspace_settings SET value='2' WHERE key='observation.probe_timeout_seconds'",
        [],
    )
    .unwrap();
    let repo = &state.repository;
    let snapshot = repo.observation_snapshot().unwrap();
    assert_eq!(
        (snapshot.monitor, snapshot.budget),
        (
            repo.load_rpc_health_monitor_policy().unwrap(),
            repo.load_observation_budget().unwrap()
        )
    );
    observe_once(&state, &mut observation);
    assert!(!observation.policy_read_failing);
    let events: Vec<_> = repo
        .list_all_events()
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EventKind::RpcHealthMonitorPolicyUnreadable)
        .collect();
    assert_eq!(events.len(), 2);
    assert!(events
        .iter()
        .any(|event| event.severity == EventSeverity::Warning
            && event
                .message
                .contains("failed to read the observation batch and timeout")));
    assert!(events
        .iter()
        .any(|event| event.severity == EventSeverity::Info));
}

fn automatic_rows(state: &EngineState) -> (Vec<NodeConfig>, Vec<NodeSample>) {
    let nodes: Vec<_> = (0..3)
        .map(|i| {
            running_node(
                state,
                &format!("auto-{i}"),
                NodeType::NeoGo,
                31000 + i * 2,
                31001 + i * 2,
            )
        })
        .collect();
    let samples = nodes.iter().map(|node| answered_head(node, 10)).collect();
    (nodes, samples)
}

fn automatic_publications(
    state: &EngineState,
    observation: &ObservationState,
    node: &NodeConfig,
) -> [bool; 4] {
    let repo = &state.repository;
    [
        repo.latest_node_sample(&node.id).unwrap().is_some(),
        repo.latest_rpc_health(&node.id).unwrap().is_some(),
        observation.announced_rpc_health.contains_key(&node.id),
        repo.list_all_events()
            .unwrap()
            .iter()
            .any(|e| e.kind == EventKind::RpcHealthChecked && e.node_id.as_ref() == Some(&node.id)),
    ]
}

#[test]
fn idle_observation_skips_the_event_mark_and_a_failed_mark_leaves_work_due() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "no-port", NodeType::NeoGo, 0, 10333);
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    let mut observation = ObservationState::default();
    let sample_count = || {
        db.query_row("SELECT count(*) FROM node_samples", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    observe_once(&state, &mut observation);
    assert_eq!(sample_count(), 1);
    db.execute(
        "ALTER TABLE runtime_events RENAME TO unavailable_events",
        [],
    )
    .unwrap();
    // A no-port instance has no further work until its source changes.
    let idle = state
        .repository
        .observation_snapshot_for(|nodes, _, _| {
            assert_eq!(nodes.len(), 1);
            !observation
                .scheduler
                .plan_pass(nodes.iter(), &ObservationPolicy::default())
                .is_empty()
        })
        .unwrap();
    assert!(idle.nodes.is_ok());
    observation.scheduler.forget(&node.id);
    observation.last_evaluation = None;
    observe_once(&state, &mut observation);
    assert_eq!(sample_count(), 1);
    assert!(!observation.policy_read_failing);
    assert_eq!(observation.known, std::slice::from_ref(&node.id));
    assert!(observation.last_evaluation.is_none());
    db.execute(
        "ALTER TABLE unavailable_events RENAME TO runtime_events",
        [],
    )
    .unwrap();
    observe_once(&state, &mut observation);
    assert_eq!(sample_count(), 2);
    assert!(observation.last_evaluation.is_some());
}

#[test]
fn automatic_round_rejects_a_reused_source_only_after_an_in_flight_process_change() {
    let mut failures = Vec::new();
    for (kind, pid, elapsed) in [
        (EventKind::NodeStarted, None, 0),
        (EventKind::NodeStopped, Some(4321), 0),
        (EventKind::NodeRestarted, Some(4321), 1),
        (EventKind::NodeExited, None, 1),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let state = workspace(dir.path());
        let repo = &state.repository;
        let (mut nodes, mut samples) = automatic_rows(&state);
        nodes[1].pid = pid;
        repo.update_node_status(&nodes[1].id, NodeStatus::Running, pid)
            .unwrap();
        let now = samples[1].sampled_at_unix;
        let event = |i: usize, kind, at| {
            repo.record_event_at(
                NewRuntimeEvent {
                    node_id: Some(nodes[i].id.clone()),
                    node_name: Some(nodes[i].name.clone()),
                    kind,
                    severity: EventSeverity::Info,
                    message: "fixture".into(),
                },
                at,
            )
            .unwrap();
        };
        // A same-second start already in the snapshot is not an interruption.
        event(0, EventKind::NodeStarted, now);
        let writer = repo.observation_snapshot().unwrap().writer;
        // Only the middle node changed process. By the time we save, every
        // source field including its PID is identical to the snapshot.
        event(1, kind, now + elapsed);
        event(2, EventKind::NodeHealthChanged, now + 1);
        let mut observation = ObservationState::default();
        let writes = super::record_round(&state, writer, &nodes, &samples, &mut observation);
        for (i, node) in nodes.iter().enumerate() {
            let published = automatic_publications(&state, &observation, node);
            if published != [i != 1; 4] || !writes.wrote_sample || !writes.source_changed {
                failures.push((kind, i, published, writes.source_changed));
            }
        }
        samples[1].sampled_at_unix = now + 2;
        record(&state, &nodes[1], &samples[1], &mut observation);
        assert_eq!(
            automatic_publications(&state, &observation, &nodes[1]),
            [true; 4]
        );
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn automatic_round_drops_changed_sources_before_either_history_or_an_announcement() {
    let mut failures = Vec::new();
    for change in [
        "UPDATE nodes SET network='mainnet' WHERE id=?1",
        "UPDATE nodes SET network='testnet' WHERE id=?1",
        "UPDATE nodes SET node_type='neo-cli' WHERE id=?1",
        "UPDATE nodes SET rpc_port=0 WHERE id=?1",
        "UPDATE nodes SET pid=987 WHERE id=?1",
        "UPDATE nodes SET pid=NULL WHERE id=?1",
        "UPDATE nodes SET status='stopped' WHERE id=?1",
        "UPDATE nodes SET status='starting' WHERE id=?1",
        "UPDATE nodes SET status='Running' WHERE id=?1",
        "UPDATE nodes SET network='Testnet' WHERE id=?1",
        "UPDATE nodes SET node_type='Neo-Go' WHERE id=?1",
        "DELETE FROM nodes WHERE id=?1",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let state = workspace(dir.path());
        let (mut nodes, samples) = automatic_rows(&state);
        let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
        let source = &mut nodes[1];
        source.network = if change.contains("testnet") {
            Network::Mainnet
        } else {
            Network::Testnet
        };
        db.execute(
            "UPDATE nodes SET network=?2 WHERE id=?1",
            rusqlite::params![source.id, source.network.to_string()],
        )
        .unwrap();
        // The result is in flight when another connection changes the source.
        let writer = state.repository.observation_snapshot().unwrap().writer;
        db.busy_timeout(Duration::ZERO).unwrap();
        db.execute(change, [&source.id]).unwrap();
        let mut observation = ObservationState::default();
        let mut samples = samples;
        let stable = &nodes[2];
        samples[2] = NodeSample::unreachable(
            &stable.id,
            1_770_000_000,
            &samples[2].endpoint,
            NotSampled::NeverSampled,
        );
        for _ in 0..crate::observe::UNREACHABLE_AFTER_FAILURES {
            observation
                .scheduler
                .record(&stable.id, &[SampleClass::Head], Instant::now(), false);
        }
        let writes = super::record_round(&state, writer, &nodes, &samples, &mut observation);
        assert!(writes.wrote_sample && writes.source_changed);
        assert_eq!(
            observation.announced_rpc_health[&stable.id],
            Some(RpcHealthStatus::Unreachable)
        );
        for (i, node) in nodes.iter().enumerate() {
            let published = automatic_publications(&state, &observation, node);
            if published != [i != 1; 4] {
                failures.push((change, i, published));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn automatic_round_rechecks_source_between_isolated_sample_and_rpc_transactions() {
    for change in [
        "UPDATE nodes SET network='mainnet' WHERE id=NEW.node_id;",
        "INSERT INTO runtime_events(occurred_at_unix,node_id,kind,severity,message)
         VALUES(NEW.sampled_at_unix,NEW.node_id,'node-restarted','info','fixture');",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let state = workspace(dir.path());
        let (nodes, samples) = automatic_rows(&state);
        let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
        // The third row forces the entire first transaction to roll back. During
        // fallback, change the process or configuration at the second sample's commit.
        db.execute_batch(&format!(
            "CREATE TRIGGER reject BEFORE INSERT ON node_samples
               WHEN NEW.node_id='{}' BEGIN SELECT RAISE(ABORT, 'fixture'); END;
             CREATE TRIGGER switch AFTER INSERT ON node_samples
               WHEN NEW.node_id='{}' BEGIN
                 {change}
               END;",
            nodes[2].id, nodes[1].id
        ))
        .unwrap();
        let mut observation = ObservationState::default();
        let writes = record_round(&state, &nodes, &samples, &mut observation);
        assert!(writes.wrote_sample && writes.source_changed);
        for (i, node) in nodes.iter().enumerate() {
            let sample = state.repository.latest_node_sample(&node.id).unwrap();
            let rpc = state.repository.latest_rpc_health(&node.id).unwrap();
            assert_eq!(sample.is_some(), i < 2);
            assert_eq!(rpc.is_some(), i == 0);
            assert_eq!(
                observation.announced_rpc_health.contains_key(&node.id),
                i == 0
            );
        }
    }
}

#[test]
fn in_flight_network_changes_defer_evaluation_without_resetting_other_sources() {
    use axum::{http::StatusCode, routing::post, Router};
    use std::sync::atomic::AtomicUsize;

    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let replica = |name: &str, p2p, switches: bool| {
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let node = running_node(
            &state,
            name,
            NodeType::NeoGo,
            listener.local_addr().unwrap().port(),
            p2p,
        );
        let id = node.id.clone();
        let path = dir.path().join("workspace.db");
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let service = Router::new().route(
            "/",
            post(move || {
                let call = counter.fetch_add(1, Ordering::Relaxed);
                if switches && call < 2 {
                    let network = ["mainnet", "testnet"][call];
                    rusqlite::Connection::open(&path)
                        .unwrap()
                        .execute(
                            "UPDATE nodes SET network=?1 WHERE id=?2",
                            [network, id.as_str()],
                        )
                        .unwrap();
                }
                async { StatusCode::SERVICE_UNAVAILABLE }
            }),
        );
        runtime.spawn(async move { axum::serve(listener, service).await.unwrap() });
        (node.id, calls)
    };
    let (changing, changed_calls) = replica("switch", 31111, true);
    let (stable, other_calls) = replica("stable", 31113, false);
    let mut observation = ObservationState::default();
    for n in 1..=3 {
        observe_once(&state, &mut observation);
        assert_eq!(changed_calls.load(Ordering::Relaxed), n);
        assert_eq!(other_calls.load(Ordering::Relaxed), 1);
        assert_eq!(observation.scheduler.consecutive_failures(&stable), 1);
        assert_eq!(observation.last_evaluation.is_some(), n == 3);
        assert_eq!(
            state
                .repository
                .latest_node_sample(&changing)
                .unwrap()
                .is_some(),
            n == 3
        );
        assert_eq!(
            state
                .repository
                .latest_rpc_health(&changing)
                .unwrap()
                .is_some(),
            n == 3
        );
        assert_eq!(
            state
                .repository
                .latest_rpc_health(&stable)
                .unwrap()
                .unwrap()
                .status,
            RpcHealthStatus::Unreachable
        );
    }
    // A monitor pause clears both schedules. On resume the external
    // process no longer has a known PID, which is a valid stable source.
    for enabled in [false, true] {
        state
            .repository
            .save_rpc_health_monitor_policy(RpcHealthMonitorPolicy {
                enabled,
                interval_seconds: 30,
            })
            .unwrap();
        if !enabled {
            state
                .repository
                .update_node_status(&changing, NodeStatus::Running, None)
                .unwrap();
        }
        observe_once(&state, &mut observation);
        assert_eq!(
            changed_calls.load(Ordering::Relaxed),
            3 + usize::from(enabled)
        );
        assert_eq!(
            other_calls.load(Ordering::Relaxed),
            1 + usize::from(enabled)
        );
        assert_eq!(observation.last_evaluation.is_some(), enabled);
        assert_eq!(
            observation.announced_rpc_health.contains_key(&changing),
            enabled
        );
    }
}

#[test]
fn automatic_round_persists_both_histories_in_one_commit() {
    use std::io::{Read, Seek, SeekFrom};

    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let (nodes, mut samples) = automatic_rows(&state);
    let path = dir.path().join("workspace.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("PRAGMA journal_mode=DELETE").unwrap();
    let change_counter = || {
        let mut file = std::fs::File::open(&path).unwrap();
        file.seek(SeekFrom::Start(24)).unwrap();
        let mut bytes = [0u8; 4];
        file.read_exact(&mut bytes).unwrap();
        u32::from_be_bytes(bytes)
    };
    let mut observation = ObservationState::default();
    for node in &nodes {
        let report = legacy_report(node, &answered_head(node, 9));
        let row = state
            .repository
            .record_rpc_health_at(node, &report, 11)
            .unwrap();
        assert_eq!(row.block_count, Some(9));
    }
    // Cold and warm announcement caches. Every sample has the same timestamp.
    for height in [10, 11] {
        samples[1] = answered_head(&nodes[1], height);
        let before = change_counter();
        record_round(&state, &nodes, &samples, &mut observation);
        assert_eq!(change_counter().wrapping_sub(before), 1);
        assert_eq!(observation.announced_rpc_health.len(), nodes.len());
        let latest = state
            .repository
            .latest_node_sample(&nodes[1].id)
            .unwrap()
            .unwrap();
        assert_eq!(latest.block_height.value(), Some(&height));
        assert_eq!(
            state
                .repository
                .latest_rpc_health(&nodes[1].id)
                .unwrap()
                .unwrap()
                .block_count,
            Some(height)
        );
    }
    assert!(!state
        .repository
        .list_all_events()
        .unwrap()
        .iter()
        .any(|event| event.kind == EventKind::RpcHealthChecked));
}

#[test]
fn automatic_round_isolates_rejected_rows_and_recovers_once() {
    let mut mismatches = Vec::new();
    for table in ["node_samples", "rpc_health_checks"] {
        for (when, action) in [
            ("BEFORE", "IGNORE"),
            ("BEFORE", "ROLLBACK, 'fixture'"),
            ("BEFORE", "ABORT, 'fixture'"),
            ("AFTER", "FAIL, 'fixture'"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let state = workspace(dir.path());
            let (nodes, samples) = automatic_rows(&state);
            let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
            db.execute_batch(&format!(
                "CREATE TRIGGER reject {when} INSERT ON {table}
                 WHEN NEW.node_id = '{}' BEGIN SELECT RAISE({action}); END",
                nodes[1].id
            ))
            .unwrap();
            let mut observation = ObservationState::default();
            let good_samples = if table == "node_samples" { 2 } else { 3 };
            for (sample_count, rpc_count, events) in
                [(good_samples, 2, 2), (good_samples + 3, 5, 3)]
            {
                record_round(&state, &nodes, &samples, &mut observation);
                let count = |table: &str| {
                    db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| {
                        r.get::<_, usize>(0)
                    })
                    .unwrap()
                };
                let actual_events = state
                    .repository
                    .list_all_events()
                    .unwrap()
                    .iter()
                    .filter(|e| e.kind == EventKind::RpcHealthChecked)
                    .count();
                let got = (
                    count("node_samples"),
                    count("rpc_health_checks"),
                    actual_events,
                    observation.announced_rpc_health.len(),
                );
                let expected = (sample_count, rpc_count, events, events);
                if got != expected {
                    mismatches.push((table, when, action, got, expected));
                }
                db.execute_batch("DROP TRIGGER IF EXISTS reject").unwrap();
            }
        }
    }
    assert!(mismatches.is_empty(), "{mismatches:?}");
}

#[test]
fn an_unavailable_compatibility_table_does_not_stop_sampling_or_poison_recovery() {
    for (disable, restore) in [
        (
            "ALTER TABLE rpc_health_checks RENAME TO offline",
            "ALTER TABLE offline RENAME TO rpc_health_checks",
        ),
        (
            "ALTER TABLE rpc_health_checks RENAME COLUMN version TO missing",
            "ALTER TABLE rpc_health_checks RENAME COLUMN missing TO version",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let state = workspace(dir.path());
        let (mut nodes, mut samples) = automatic_rows(&state);
        nodes[1].rpc_port = 0;
        samples[1] = NodeSample::not_observable(&nodes[1].id, 1_770_000_000);
        let mut observation = ObservationState::default();
        let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
        db.execute("UPDATE nodes SET rpc_port=0 WHERE id=?1", [&nodes[1].id])
            .unwrap();
        db.execute_batch(disable).unwrap();
        assert!(record_round(&state, &nodes, &samples, &mut observation).wrote_sample);
        assert!(observation.announced_rpc_health.is_empty());
        let events = || {
            state
                .repository
                .list_all_events()
                .unwrap()
                .iter()
                .filter(|e| e.kind == EventKind::RpcHealthChecked)
                .count()
        };
        assert_eq!(events(), 0);
        db.execute_batch(restore).unwrap();
        for node in &nodes {
            assert!(state
                .repository
                .latest_node_sample(&node.id)
                .unwrap()
                .is_some());
            assert!(state
                .repository
                .latest_rpc_health(&node.id)
                .unwrap()
                .is_none());
        }
        for _ in 0..2 {
            assert!(record_round(&state, &nodes, &samples, &mut observation).wrote_sample);
            assert_eq!(observation.announced_rpc_health.len(), 2);
            assert_eq!(events(), 2);
        }
        db.execute_batch("ALTER TABLE node_samples RENAME TO offline")
            .unwrap();
        assert!(!record_round(&state, &nodes, &samples, &mut observation).wrote_sample);
        assert_eq!(
            state
                .repository
                .list_rpc_health(&nodes[0].id, 20)
                .unwrap()
                .len(),
            2
        );
    }
}

#[test]
fn automatic_round_stops_on_busy_or_commit_failure_without_publishing() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let (nodes, samples) = automatic_rows(&state);
    let mut observation = ObservationState::default();
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let start = Instant::now();
    assert!(!record_round(&state, &nodes, &samples, &mut observation).wrote_sample);
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "waited for each node"
    );
    db.execute_batch("ROLLBACK").unwrap();
    assert!(observation.announced_rpc_health.is_empty());

    // A constraint on COMMIT is not a rejected row. Retrying individual
    // inserts would publish part of the round despite a failed commit.
    db.execute_batch(
        "CREATE TABLE parents(id INTEGER PRIMARY KEY);
         CREATE TABLE pending(id INTEGER REFERENCES parents(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TRIGGER defer_failure AFTER INSERT ON rpc_health_checks WHEN NEW.node_name='auto-1'
         BEGIN INSERT INTO pending VALUES(1); END;",
    )
    .unwrap();
    assert!(!record_round(&state, &nodes, &samples, &mut observation).wrote_sample);
    assert!(observation.announced_rpc_health.is_empty());
    for node in &nodes {
        assert!(state
            .repository
            .latest_node_sample(&node.id)
            .unwrap()
            .is_none());
        assert!(state
            .repository
            .latest_rpc_health(&node.id)
            .unwrap()
            .is_none());
    }
    assert!(!state
        .repository
        .list_all_events()
        .unwrap()
        .iter()
        .any(|event| event.kind == EventKind::RpcHealthChecked));
    db.execute_batch("DROP TRIGGER defer_failure").unwrap();
    assert!(record_round(&state, &nodes, &samples, &mut observation).wrote_sample);
    assert_eq!(observation.announced_rpc_health.len(), 3);
}

#[test]
fn automatic_round_skips_unstorable_samples_and_preserves_valid_neighbours() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let (mut nodes, mut samples) = automatic_rows(&state);
    nodes[0].rpc_port = 0;
    samples[0] = NodeSample::not_observable(&nodes[0].id, 1_770_000_000);
    rusqlite::Connection::open(dir.path().join("workspace.db"))
        .unwrap()
        .execute("UPDATE nodes SET rpc_port=0 WHERE id=?1", [&nodes[0].id])
        .unwrap();
    samples[1].sampled_at_unix = u64::MAX;
    samples.push(NodeSample::not_observable("unknown-fixture", 1));
    let mut observation = ObservationState::default();
    record_round(&state, &nodes, &samples, &mut observation);
    for (i, node) in nodes.iter().enumerate() {
        assert_eq!(
            state
                .repository
                .latest_node_sample(&node.id)
                .unwrap()
                .is_some(),
            i != 1
        );
        assert_eq!(
            state
                .repository
                .latest_rpc_health(&node.id)
                .unwrap()
                .is_some(),
            i == 2
        );
        assert_eq!(
            observation.announced_rpc_health.contains_key(&node.id),
            i == 2
        );
    }
}

#[test]
fn rpc_history_is_pruned_once_after_a_batch_and_only_after_success() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let first = running_node(&state, "first", NodeType::NeoGo, 10332, 10333);
    let second = running_node(&state, "second", NodeType::NeoGo, 20332, 20333);
    let disabled = running_node(&state, "disabled", NodeType::NeoGo, 0, 30333);
    let nodes = [first.clone(), second.clone(), disabled.clone()];
    let mut observation = ObservationState::default();
    let db = rusqlite::Connection::open(dir.path().join("workspace.db")).unwrap();
    // Each row has the same timestamp. The final 24 must retain insertion order.
    db.execute("WITH RECURSIVE c(v) AS (SELECT 1 UNION ALL SELECT v+1 FROM c WHERE v<25)
        INSERT INTO rpc_health_checks(checked_at_unix,node_id,node_name,endpoint,status,block_count,message)
        SELECT 1,?1,?2,'http://127.0.0.1:10332','healthy',v,'fixture' FROM c",
        rusqlite::params![first.id,first.name]).unwrap();
    let history = || state.repository.list_rpc_health(&first.id, 99).unwrap();
    db.execute_batch("CREATE TABLE before_insert(n INTEGER);
        CREATE TRIGGER sizes BEFORE INSERT ON rpc_health_checks WHEN NEW.node_name='second'
        BEGIN INSERT INTO before_insert SELECT COUNT(*) FROM rpc_health_checks WHERE node_name='first'; END;
        CREATE TRIGGER reject BEFORE INSERT ON rpc_health_checks WHEN NEW.node_name='second'
        BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
    let second_row = answered_head(&second, 120);
    record_round(&state, &nodes, &[], &mut observation);
    record_round(
        &state,
        &nodes,
        &[
            NodeSample::not_observable(&disabled.id, 100),
            second_row.clone(),
        ],
        &mut observation,
    );
    assert_eq!(history().len(), 25);
    assert!(state
        .repository
        .latest_rpc_health(&disabled.id)
        .unwrap()
        .is_none());
    assert!(!observation.announced_rpc_health.contains_key(&second.id));
    db.execute_batch("DROP TRIGGER reject").unwrap();
    record_round(
        &state,
        &nodes,
        &[answered_head(&first, 100), second_row],
        &mut observation,
    );
    let observed: i64 = db
        .query_row("SELECT n FROM before_insert", [], |r| r.get(0))
        .unwrap();
    assert_eq!(observed, 26, "pruned before the batch had finished");
    let rows = history();
    assert_eq!(rows.len(), 24);
    assert_eq!(rows.first().unwrap().block_count, Some(100));
    assert_eq!(rows.last().unwrap().block_count, Some(3));
    assert_eq!(
        state
            .repository
            .latest_rpc_health(&second.id)
            .unwrap()
            .unwrap()
            .block_count,
        Some(120)
    );
}

#[test]
fn automatic_rpc_history_and_transition_messages_do_not_forward_node_text() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "fixture", NodeType::NeoGo, 10332, 10333);
    let mut observation = ObservationState::default();
    let payload = "rpc_host=unsafe-fixture:10332 token=fixture-secret 10.1.2.3";
    let mut good = answered_head(&node, 1);
    good.client_version = Observation::Known(
        payload.into(),
        crate::observe::Evidence::recorded("getversion", "useragent", payload, &good.endpoint, 100),
    );
    let failed = NodeSample::unreachable(
        &node.id,
        101,
        &good.endpoint,
        NotSampled::CallFailed {
            method: "getblockcount",
            detail: payload.to_string(),
        },
    );
    for sample in [&good, &failed, &good] {
        for _ in 0..crate::observe::UNREACHABLE_AFTER_FAILURES {
            observation.scheduler.record(
                &node.id,
                &[SampleClass::Head],
                Instant::now(),
                sample.head_ok,
            );
        }
        record_round(
            &state,
            std::slice::from_ref(&node),
            std::slice::from_ref(sample),
            &mut observation,
        );
    }
    let events = state
        .repository
        .list_all_events()
        .unwrap()
        .into_iter()
        .filter(|e| e.kind == EventKind::RpcHealthChecked)
        .map(|e| e.message)
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 3);
    let rows = state.repository.list_rpc_health(&node.id, 10).unwrap();
    assert_eq!(rows.len(), 3);
    for value in events.iter().chain(
        rows.iter()
            .flat_map(|r| std::iter::once(&r.message).chain(r.version.iter())),
    ) {
        for forbidden in [
            "unsafe-fixture",
            "fixture-secret",
            "10.1.2.3",
            "127.0.0.1",
            "block height",
        ] {
            assert!(
                !value.contains(forbidden),
                "untrusted text in a stored notice"
            );
        }
    }
    let report = legacy_report(&node, &good);
    assert_eq!(report.methods[0].detail, "block count 1");
    assert!(events.iter().any(|e| e.contains("getblockcount")));
    assert!(events.iter().any(|e| e.contains("block-count 1")));
}

#[test]
fn an_unreadable_previous_rpc_health_does_not_announce_a_false_transition() {
    let dir = tempfile::tempdir().unwrap();
    let state = workspace(dir.path());
    let node = running_node(&state, "rpc-history", NodeType::NeoGo, 10332, 10333);
    rusqlite::Connection::open(dir.path().join("workspace.db"))
        .unwrap()
        .execute(
            "INSERT INTO rpc_health_checks
                (checked_at_unix, node_id, node_name, endpoint, status, version, block_count, message)
             VALUES (1, ?1, ?2, 'http://127.0.0.1:10332', 'not-a-status', NULL, NULL, 'corrupt fixture')",
            rusqlite::params![node.id, node.name],
        )
        .unwrap();
    let mut observation = ObservationState::default();
    record(&state, &node, &answered_head(&node, 10), &mut observation);
    assert!(!observation.announced_rpc_health.contains_key(&node.id));
    record(&state, &node, &answered_head(&node, 11), &mut observation);
    assert_eq!(
        observation.announced_rpc_health[&node.id],
        Some(RpcHealthStatus::Healthy)
    );
    let events = state
        .repository
        .list_all_events()
        .unwrap()
        .into_iter()
        .filter(|event| event.kind == EventKind::RpcHealthChecked)
        .collect::<Vec<_>>();
    assert!(
        events.is_empty(),
        "an unreadable baseline must not announce a false status change: {events:?}"
    );
    assert!(
        state
            .repository
            .latest_rpc_health(&node.id)
            .unwrap()
            .is_some_and(|record| record.status == RpcHealthStatus::Healthy),
        "the new health row is still written"
    );
}
