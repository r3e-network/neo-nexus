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
    types::{ChainFamily, Network, NewNode, NodeStatus, NodeType, StorageEngine},
};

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
            // Each family keeps its own supported engine; the workspace
            // refuses the wrong pairing at creation.
            storage_engine: match node_type.family() {
                ChainFamily::NeoN3 => StorageEngine::LevelDb,
                ChainFamily::NeoX => StorageEngine::RocksDb,
            },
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
    observation.consistency.poll(&state, &nodes);
    observation.consistency.poll(&state, &nodes);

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
