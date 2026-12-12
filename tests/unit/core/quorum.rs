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

#[test]
fn identity_is_sparse_but_height_and_endpoint_must_be_current() {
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
    let mut history = [head, prior];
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
