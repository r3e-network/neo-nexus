use super::*;
use crate::observe::{Evidence, NotSampled, Observation};
use crate::types::{Network, NodeStatus, NodeType, StorageEngine};

#[test]
fn distinguishes_threshold_from_height_and_sampling_problems() {
    use Condition::*;
    assert_eq!((threshold(1), threshold(4), threshold(7)), (1, 3, 5));
    assert_eq!(classify(4, 0, true, false, &mut []), (Inactive, 0));
    assert_eq!(
        classify(4, 2, false, false, &mut [7, 7]),
        (BelowThreshold, 2)
    );
    assert_eq!(
        classify(4, 3, false, false, &mut [8, 7, 8]),
        (AtThreshold, 3)
    );
    assert_eq!(
        classify(4, 4, false, true, &mut [7, 7, 7, 7]),
        (IncompleteRoster, 4)
    );
    assert_eq!(
        classify(4, 4, false, false, &mut [10, 10]),
        (InsufficientEvidence, 2)
    );
    assert_eq!(
        classify(4, 4, false, false, &mut [7, 10, 10, 7]),
        (HeightsApart, 2)
    );
    assert_eq!(
        classify(4, 4, false, false, &mut [900, 7, 7, 8]),
        (Partial, 3)
    );
    assert_eq!(
        classify(4, 4, false, false, &mut [8, 7, 7, 8]),
        (Aligned, 4)
    );
    assert_eq!(classify(1, 1, false, false, &mut [0]), (Aligned, 1));
}

fn sparse_history() -> (NodeConfig, [NodeSample; 2]) {
    let node = NodeConfig {
        id: "n".into(),
        name: "n".into(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: "go".into(),
        args: vec![],
        runtime_version: "v1".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 4545,
        p2p_port: 4546,
        ws_port: None,
        status: NodeStatus::Running,
        pid: None,
    };
    let endpoint = node_rpc_endpoint(&node);
    let mut prior = NodeSample::unreachable("n", 300, &endpoint, NotSampled::NotRecorded);
    prior.head_ok = true;
    prior.observed_magic = Observation::Known(
        44,
        Evidence::recorded("getversion", "network", "44", &endpoint, 300),
    );
    let mut head = NodeSample::unreachable("n", 1000, &endpoint, NotSampled::NotRecorded);
    head.head_ok = true;
    head.block_height = Observation::Known(
        10,
        Evidence::recorded("getblockcount", "result", "10", &endpoint, 1000),
    );
    head.peers_connected = Observation::Known(
        1,
        Evidence::recorded("getconnectioncount", "result", "1", &endpoint, 1000),
    );
    (node, [head, prior])
}

#[test]
fn inverted_n3_headers_cannot_confirm_lab_height_alignment() {
    let (mut node, mut history) = sparse_history();
    node.node_type = NodeType::NeoRs;
    let block = history[0].block_height.evidence().unwrap().clone();
    history[0].block_height = Observation::Known(2, block.clone());
    assert_eq!(evidence(&node, &history, 44, true, 1000, 15), Ok(1));
    for (headers, expected) in [(1, None), (2, Some(1)), (3, Some(1))] {
        history[0].header_height = Observation::Known(headers, block.clone());
        assert_eq!(evidence(&node, &history, 44, true, 1000, 15).ok(), expected);
    }
}

#[test]
fn quorum_evidence_requires_a_unique_n3_index_for_this_client() {
    let (mut node, mut history) = sparse_history();
    let max = u64::from(u32::MAX);
    let evidence_for_count = history[0].block_height.evidence().unwrap().clone();
    for (client, count, expected) in [
        (NodeType::NeoRs, 1, Some(0)),
        (NodeType::NeoRs, max - 1, Some(max - 2)),
        (NodeType::NeoRs, max, None),
        (NodeType::NeoRs, max + 1, Some(max)),
        (NodeType::NeoGo, max, Some(max - 1)),
        (NodeType::NeoGo, max + 2, None),
        (NodeType::NeoGo, u64::MAX, None),
        (NodeType::NeoRs, 0, None),
    ] {
        node.node_type = client;
        history[0].block_height = Observation::Known(count, evidence_for_count.clone());
        assert_eq!(
            evidence(&node, &history, 44, true, 1000, 15).ok(),
            expected,
            "{client:?}, {count}"
        );
    }
}

#[test]
fn quorum_evidence_does_not_cross_a_failed_or_different_source() {
    let (node, history) = sparse_history();
    let check = |rows: &[NodeSample]| evidence(&node, rows, 44, true, 1010, 15);
    let mut cases = Vec::new();
    for i in [0, 1] {
        let mut renamed = history.clone();
        renamed[i].node_id = "other-id".to_owned();
        cases.push(renamed);
        let mut failed = history.clone();
        failed[i].head_ok = false;
        cases.push(failed);
    }
    let mut reversed = history.clone();
    reversed[1].sampled_at_unix = 1001;
    cases.push(reversed);
    let mut other = history.clone();
    other[0].node_id = "other-id".to_owned();
    other[1].node_id = "other-id".to_owned();
    cases.push(other);
    let accepted = cases
        .iter()
        .enumerate()
        .filter_map(|(i, rows)| check(rows).is_ok().then_some(i))
        .collect::<Vec<_>>();
    assert!(
        accepted.is_empty(),
        "out-of-scope samples accepted: {accepted:?}"
    );
    let mut outage = history[0].clone();
    outage.head_ok = false;
    outage.sampled_at_unix = 990;
    assert!(check(&[history[0].clone(), outage, history[1].clone()]).is_err());
}

#[test]
fn quorum_evidence_expires_identity_without_relaxing_the_head_deadline() {
    let (node, mut history) = sparse_history();
    for (period, heartbeat_age, identity_age, ok) in [
        (1, 45, 899, true),
        (15, 45, 900, true),
        (15, 46, 900, false),
        (15, 0, 901, false),
        (15, 0, 1022, false),
        (3600, 0, 7200, true),
        (3600, 0, 7201, false),
    ] {
        history[0].sampled_at_unix = 20_000 - heartbeat_age;
        history[1].sampled_at_unix = 20_000 - identity_age;
        assert_eq!(
            evidence(&node, &history, 44, true, 20_000, period).is_ok(),
            ok,
            "period {period}, ages {heartbeat_age}/{identity_age}"
        );
    }
}

#[test]
fn quorum_overview_reads_the_current_process_once_and_reuses_prepared_histories() {
    use crate::{observe::HealthTransition, types::NewNode};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    let repo = Repository::open(&path).unwrap();
    let (mut node, mut history) = sparse_history();
    node.id = repo
        .create_node(NewNode {
            name: "fixture-node".to_string(),
            node_type: node.node_type,
            network: node.network,
            binary_path: node.binary_path.clone(),
            args: vec![],
            runtime_version: "test".into(),
            storage_engine: node.storage_engine,
            rpc_port: node.rpc_port,
            p2p_port: node.p2p_port,
            ws_port: None,
        })
        .unwrap()
        .id;
    repo.update_node_status(&node.id, NodeStatus::Running, None)
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    // Opaque roster placeholders. This read-only overview never opens a wallet.
    let profile = serde_json::json!({
        "network_magic":44, "seed_nodes":[], "validators_count":1,
        "committee_public_keys":["fixture-member"], "consensus_enabled":true,
    });
    db.execute("INSERT INTO lab_members(node_id,magic,position,profile,wallet_digest) VALUES(?1,44,0,?2,'fixture')", rusqlite::params![node.id,profile.to_string()]).unwrap();
    for row in history.iter_mut().rev() {
        row.node_id = node.id.clone();
        repo.record_node_sample(row).unwrap();
    }
    let nodes = [node.clone()];
    let initial = overview(&repo, &nodes, 1010).unwrap();
    assert_eq!(initial[&44].sampled, 1);
    repo.record_health_transition(&HealthTransition {
        node_id: node.id.clone(),
        at_unix: 300,
        from: None,
        to: HealthState::Starting,
        reason: "fixture restart".into(),
    })
    .unwrap();
    let current = overview(&repo, &nodes, 1010).unwrap();
    assert_eq!(current[&44].sampled, 0);
    assert_eq!(current[&44].condition, Condition::InsufficientEvidence);
    history[0].observed_magic = history[1].observed_magic.clone();
    history[0].sampled_at_unix = 1011;
    repo.record_node_sample(&history[0]).unwrap();
    repo.save_rpc_health_monitor_policy(crate::rpc_health::RpcHealthMonitorPolicy {
        enabled: false,
        interval_seconds: 15,
    })
    .unwrap();
    let current = for_node(&repo, &node.id, 1012).unwrap().unwrap();
    assert!(!current.monitor_enabled);
    assert_eq!(current.sampled, 1);
    db.execute_batch("ALTER TABLE node_health_transitions RENAME TO hidden_transitions")
        .unwrap();
    assert!(overview(&repo, &nodes, 1012).is_err());
    let scoped = BTreeMap::from([(node.id.clone(), vec![history[0].clone()])]);
    let supplied = with_samples(&repo, &nodes, 1012, Some(&scoped)).unwrap();
    assert_eq!(supplied[&44].sampled, 1);
}

#[test]
fn identity_is_sparse_but_height_and_endpoint_must_be_current() {
    let (node, mut history) = sparse_history();
    let endpoint = node_rpc_endpoint(&node);
    let check = |h: &[NodeSample], now, magic, multi| evidence(&node, h, magic, multi, now, 15);
    assert_eq!(check(&history, 1010, 44, true), Ok(9));
    assert!(check(&history, 1010, 45, true).is_err());
    assert!(check(&history, 1046, 44, true).is_err());
    assert!(check(&history, 999, 44, true).is_err());
    history[0].peers_connected = Observation::Known(
        0,
        Evidence::recorded("getconnectioncount", "result", "0", &endpoint, 1000),
    );
    assert!(check(&history, 1010, 44, true).is_err());
    assert_eq!(check(&history, 1010, 44, false), Ok(9));
    history[1].endpoint.push('1');
    assert!(check(&history, 1010, 44, false).is_err());
    history[0].endpoint.push('1');
    assert!(check(&history, 1010, 44, false).is_err());
}
