use super::*;
use crate::{
    observe::SampleClass,
    types::{Network, NodeStatus, NodeType},
};

fn member(i: u16) -> NodeConfig {
    let node_type = NodeType::NeoGo;
    NodeConfig {
        id: format!("node-{i}"),
        name: format!("Node {i}"),
        network: Network::Testnet,
        node_type,
        binary_path: Default::default(),
        runtime_version: "1.0".into(),
        storage_engine: node_type.default_storage_engine(),
        args: Vec::new(),
        rpc_port: 20332 + i * 2,
        p2p_port: 20333 + i * 2,
        ws_port: None,
        status: NodeStatus::Running,
        pid: None,
    }
}

#[test]
fn checkpoint_dispatch_skips_failed_sources_without_losing_other_replicas() {
    let dir = tempfile::tempdir().unwrap();
    let state = super::super::tests::workspace(dir.path());
    std::fs::write(dir.path().join("n3-blocks.sqlite3"), []).unwrap();
    let mut checks = cache::Checks::default();
    let mut scheduler = Scheduler::default();
    let nodes = (0..3).map(member).collect::<Vec<_>>();
    scheduler.plan_pass(nodes.iter(), &Default::default());
    let record = |scheduler: &mut Scheduler, index: usize, ok| {
        scheduler.record(&nodes[index].id, &[SampleClass::Head], Instant::now(), ok);
    };
    checks.schedule(&state, &nodes);
    record(&mut scheduler, 0, false);
    assert_eq!(checks.next_target(&nodes, &scheduler), Some(&nodes[1]));
    record(&mut scheduler, 2, false);
    assert!(checks.next_target(&nodes, &scheduler).is_none());
    record(&mut scheduler, 0, true);
    checks.schedule(&state, &nodes);
    assert_eq!(checks.next_target(&nodes, &scheduler), Some(&nodes[0]));
    assert_eq!(checks.next_target(&nodes, &scheduler), Some(&nodes[1]));
    assert!(checks.next_target(&nodes, &scheduler).is_none());
}

#[test]
fn an_unavailable_anchor_does_not_change_other_pairs_or_act_as_a_witness() {
    let nodes = (0..5).map(member).collect::<Vec<_>>();
    let labs = HashMap::new();
    let mut scheduler = Scheduler::default();
    scheduler.plan_pass(nodes.iter(), &Default::default());
    let id = &nodes[0].id;
    scheduler.record(id, &[SampleClass::Head], Instant::now(), false);

    let mut tracker = Tracker::default();
    let pending = (id.clone(), nodes[4].id.clone());
    tracker.unfinished.push(pending.clone());
    tracker.outcomes.insert(pending.clone(), None);
    tracker.remaining = cohorts(&nodes, &labs, &tracker.unfinished).len();
    assert_eq!(tracker.remaining, 7);
    for i in 1..4 {
        let (a, b, peers) = tracker.next_comparison(&nodes, &labs, &scheduler).unwrap();
        assert_eq!((a, b), (nodes[i].clone(), nodes[i + 1].clone()));
        assert_eq!(peers.len(), 2);
        assert!(peers.iter().all(|n| n.id != *id));
    }
    assert!(tracker.next_comparison(&nodes, &labs, &scheduler).is_none());
    assert_eq!(tracker.remaining, 0);
    assert_eq!(tracker.unfinished, [pending.clone()]);
    assert!(tracker.outcomes.contains_key(&pending));

    scheduler.record(id, &[SampleClass::Head], Instant::now(), true);
    tracker.remaining = 7;
    let (a, b, _) = tracker.next_comparison(&nodes, &labs, &scheduler).unwrap();
    assert_eq!((a.id, b.id), (id.clone(), nodes[1].id.clone()));
    tracker.remaining = 1;
    assert!(tracker
        .next_comparison(&nodes[..1], &labs, &scheduler)
        .is_none());
    assert_eq!(tracker.remaining, 0);
}

#[test]
fn audit_witnesses_keep_stable_rank_distinct_ports_and_the_selected_lab() {
    let mut nodes = (0..10).map(member).collect::<Vec<_>>();
    for n in &mut nodes {
        n.network = Network::Private;
    }
    for n in &mut nodes[3..] {
        n.node_type = NodeType::NeoRs;
    }
    // Prefer a different client and version, then the first eligible listener.
    for n in &mut nodes[4..] {
        n.runtime_version = "2.0".into();
    }
    nodes[4].rpc_port = nodes[1].rpc_port;
    nodes[5].status = NodeStatus::Stopped;
    nodes[7].rpc_port = nodes[6].rpc_port;
    let labs = nodes[..9].iter().map(|n| (n.id.clone(), 111)).collect();
    let select = |candidates: &[NodeConfig]| {
        audit_witnesses(&labs, Some(111), candidates, &nodes[0], &nodes[1], |_| true)
            .map(|n| n.id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(select(&nodes), ["node-6", "node-8"]);
    assert_eq!(select(&nodes[..8]), ["node-6", "node-3"]);
    assert_eq!(select(&nodes[9..]), Vec::<String>::new());
}
