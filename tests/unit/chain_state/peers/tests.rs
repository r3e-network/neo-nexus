use super::*;
use crate::types::ChainFamily;

#[test]
fn peer_connectivity_labels() {
    assert_eq!(PeerConnectivity::Healthy.label(), "healthy");
    assert_eq!(PeerConnectivity::Sparse.label(), "sparse");
    assert_eq!(PeerConnectivity::Isolated.label(), "isolated");
}

#[test]
fn classify_connectivity_thresholds() {
    assert_eq!(classify_connectivity(0), PeerConnectivity::Isolated);
    assert_eq!(classify_connectivity(1), PeerConnectivity::Sparse);
    assert_eq!(classify_connectivity(2), PeerConnectivity::Sparse);
    assert_eq!(classify_connectivity(3), PeerConnectivity::Healthy);
    assert_eq!(classify_connectivity(50), PeerConnectivity::Healthy);
}

/// A reply that carries no connected list states nothing about connectivity,
/// and an empty list is a real zero. Collapsing the two is how a node nobody
/// could read ends up classified as isolated.
#[test]
fn a_getpeers_reply_without_a_connected_list_states_nothing() {
    assert!(peer_list(&serde_json::json!({"unconnected": [], "bad": []})).is_none());
    assert!(peer_list(&serde_json::json!([])).is_none());
    assert_eq!(
        peer_list(&serde_json::json!({"connected": []}))
            .unwrap()
            .connected,
        0
    );
    let list = peer_list(&serde_json::json!({
        "connected": [{"address": "10.0.0.1", "port": 10333}, {"port": 10334}],
        "unconnected": [],
        "bad": []
    }))
    .unwrap();
    assert_eq!(list.connected, 2);
    assert_eq!(list.unconnected, Some(0));
    assert_eq!(list.bad, Some(0));
    assert_eq!(list.sample.len(), 1);
    assert_eq!(list.sample[0].address, "10.0.0.1");
    assert_eq!(list.sample[0].port, Some(10333));
}

#[test]
fn peer_telemetry_cli_text_formatting() {
    let telemetry = PeerTelemetry {
        endpoint: "http://127.0.0.1:10332".to_string(),
        family: ChainFamily::NeoN3,
        connected_count: 5,
        unconnected_count: Some(10),
        bad_count: Some(1),
        connectivity: PeerConnectivity::Healthy,
        sample_peers: vec![
            PeerEndpoint {
                address: "10.0.0.1".to_string(),
                port: Some(10333),
            },
            PeerEndpoint {
                address: "10.0.0.2".to_string(),
                port: None,
            },
        ],
    };

    let text = telemetry.to_cli_text();
    assert!(text.contains("peer-telemetry: healthy"));
    assert!(text.contains("endpoint: http://127.0.0.1:10332"));
    assert!(text.contains("connected-peers: 5"));
    assert!(text.contains("unconnected-peers: 10"));
    assert!(text.contains("bad-peers: 1"));
    assert!(text.contains("peer: 10.0.0.1:10333"));
    assert!(text.contains("peer: 10.0.0.2"));
}

#[test]
fn isolated_peer_telemetry_cli_text() {
    let telemetry = PeerTelemetry {
        endpoint: "http://127.0.0.1:8545".to_string(),
        family: ChainFamily::NeoX,
        connected_count: 0,
        unconnected_count: None,
        bad_count: None,
        connectivity: PeerConnectivity::Isolated,
        sample_peers: Vec::new(),
    };

    let text = telemetry.to_cli_text();
    assert!(text.contains("peer-telemetry: isolated"));
    assert!(text.contains("connected-peers: 0"));
}
