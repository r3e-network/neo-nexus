use super::*;
use crate::types::NodeType;

const VALID_ENODE: &str = "enode://0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef@192.0.2.10:30303";

#[test]
fn accepts_valid_peers_per_kind_and_client() {
    let geth_peers = vec![
        NodePeer::new(NodePeerKind::Bootnode, VALID_ENODE, "seed-1").unwrap(),
        NodePeer::new(NodePeerKind::Static, VALID_ENODE, "").unwrap(),
        NodePeer::new(NodePeerKind::Trusted, VALID_ENODE, "validator").unwrap(),
    ];
    let normalized = validate_node_peers(&geth_peers, Some(NodeType::NeoXGeth)).unwrap();
    assert_eq!(normalized.len(), 3);

    let cli_peers = vec![
        NodePeer::new(NodePeerKind::Seed, "192.0.2.10:20333", "lab-peer").unwrap(),
        NodePeer::new(NodePeerKind::Oracle, "http://127.0.0.1:20332", "local-rpc").unwrap(),
    ];
    let normalized_cli = validate_node_peers(&cli_peers, Some(NodeType::NeoCli)).unwrap();
    assert_eq!(normalized_cli.len(), 2);
}

#[test]
fn rejects_mismatched_client_and_malformed_addresses() {
    let seed = NodePeer::new(NodePeerKind::Seed, "192.0.2.10:20333", "").unwrap();
    assert!(seed.validate_for(Some(NodeType::NeoXGeth)).is_err());

    let bootnode = NodePeer::new(NodePeerKind::Bootnode, VALID_ENODE, "").unwrap();
    assert!(bootnode.validate_for(Some(NodeType::NeoGo)).is_err());

    assert!(NodePeer::new(NodePeerKind::Bootnode, "enode://short@127.0.0.1:30303", "").is_err());
    assert!(NodePeer::new(NodePeerKind::Seed, "http://127.0.0.1:20333", "").is_err());
    assert!(NodePeer::new(NodePeerKind::Seed, "127.0.0.1:0", "").is_err());
    assert!(NodePeer::new(NodePeerKind::Oracle, "ftp://127.0.0.1:20332", "").is_err());
    assert!(NodePeer::new(NodePeerKind::Oracle, "http://user:pass@127.0.0.1:20332", "").is_err());
}

#[test]
fn deduplicates_identical_kind_and_address_case_insensitively() {
    let peers = vec![
        NodePeer::new(NodePeerKind::Seed, "Seed.Example.Com:20333", "first").unwrap(),
        NodePeer::new(NodePeerKind::Seed, "seed.example.com:20333", "dup").unwrap(),
    ];
    let normalized = validate_node_peers(&peers, Some(NodeType::NeoGo)).unwrap();
    assert_eq!(normalized.len(), 1);
    assert_eq!(normalized[0].note, "first");
}
