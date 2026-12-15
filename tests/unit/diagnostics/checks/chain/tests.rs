use std::path::PathBuf;

use super::*;
use crate::types::{Network, NodeStatus, NodeType};

fn node(node_type: NodeType, network: Network) -> NodeConfig {
    NodeConfig {
        id: "node".to_string(),
        name: "node".to_string(),
        node_type,
        network,
        binary_path: PathBuf::from("/opt/node"),
        args: Vec::new(),
        runtime_version: "test".to_string(),
        storage_engine: node_type.default_storage_engine(),
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    }
}

/// Neo N3 proves its chain in every peer handshake, so this check would only be
/// noise there. It exists because Neo X has no equivalent guard.
#[test]
fn neo_n3_nodes_get_no_chain_identity_check() {
    for node_type in [NodeType::NeoCli, NodeType::NeoGo, NodeType::NeoRs] {
        assert!(chain_identity_checks(&node(node_type, Network::Mainnet)).is_empty());
    }
}

#[test]
fn a_neox_node_is_told_its_chain_id_and_its_genesis_anchor() {
    let checks = chain_identity_checks(&node(NodeType::NeoXGeth, Network::Mainnet));
    assert_eq!(checks.len(), 2);

    let identity = &checks[0];
    assert_eq!(identity.title, "Chain identity");
    assert!(identity.detail.contains("47763"));
    assert!(identity.detail.contains("5s blocks"));
    assert!(identity.detail.contains("7 dBFT"));

    let genesis = &checks[1];
    assert_eq!(genesis.title, "Genesis anchor");
    assert_eq!(genesis.severity, CheckSeverity::Warning);
    assert!(genesis
        .detail
        .contains("0x2ee57478315c7d3182997a812d7885dafee48612cd88cb30b615847b0dd8dbd7"));
}

/// The testnet anchor must not be the mainnet one: a node verified against the
/// wrong hash is verified against nothing.
#[test]
fn each_public_network_carries_its_own_anchor() {
    let mainnet = chain_identity_checks(&node(NodeType::NeoXReth, Network::Mainnet));
    let testnet = chain_identity_checks(&node(NodeType::NeoXReth, Network::Testnet));
    assert_ne!(mainnet[0].detail, testnet[0].detail);
    assert_ne!(mainnet[1].detail, testnet[1].detail);
    assert!(testnet[0].detail.contains("12227332"));
}

/// NeoNexus does not generate a Neo X genesis, and the check has to say so
/// rather than imply one is coming.
#[test]
fn a_private_network_is_told_it_must_supply_its_own_genesis() {
    let checks = chain_identity_checks(&node(NodeType::NeoXGeth, Network::Private));
    let genesis = &checks[1];
    assert!(genesis.detail.contains("its own genesis file"));
    assert!(!genesis.detail.contains("0x"), "no anchor can be promised");
}

/// A private network's chain identity is the operator's chain spec. The readout
/// used to pass on "chain id 1230000, 5s blocks, 1 dBFT consensus nodes" for a
/// chain whose genesis this build explicitly refuses to generate.
#[test]
fn a_private_network_is_not_told_a_chain_id_nothing_computed() {
    for node_type in [NodeType::NeoXGeth, NodeType::NeoXReth] {
        let checks = chain_identity_checks(&node(node_type, Network::Private));
        let identity = &checks[0];
        assert_eq!(identity.title, "Chain identity");
        assert_eq!(identity.severity, CheckSeverity::Info);
        assert!(!identity.detail.contains("1230000"), "{}", identity.detail);
        assert!(!identity.detail.contains("dBFT"), "{}", identity.detail);
        assert!(
            !identity.detail.contains("5s blocks"),
            "{}",
            identity.detail
        );
        assert!(
            identity.detail.contains("generates no genesis"),
            "{}",
            identity.detail
        );
        assert!(
            identity
                .detail
                .contains("name neither a chain id nor a chain spec"),
            "{}",
            identity.detail
        );
    }
}

/// What the node itself states is the one thing this check can repeat.
#[test]
fn a_private_network_reports_the_chain_its_own_arguments_name() {
    let mut geth = node(NodeType::NeoXGeth, Network::Private);
    geth.args = vec!["--networkid".to_string(), "99999".to_string()];
    let geth_checks = chain_identity_checks(&geth);
    let geth_identity = &geth_checks[0];
    assert_eq!(geth_identity.severity, CheckSeverity::Info);
    assert!(
        geth_identity.detail.contains("99999"),
        "{}",
        geth_identity.detail
    );
    assert!(
        geth_identity
            .detail
            .contains("managed config and its validation use that id"),
        "{}",
        geth_identity.detail
    );
    assert!(
        !geth_identity.detail.contains("dBFT"),
        "{}",
        geth_identity.detail
    );

    let mut reth = node(NodeType::NeoXReth, Network::Private);
    reth.args = vec!["--chain".to_string(), "/etc/neox/genesis.json".to_string()];
    let reth_checks = chain_identity_checks(&reth);
    let reth_identity = &reth_checks[0];
    assert_eq!(reth_identity.severity, CheckSeverity::Info);
    assert!(
        reth_identity.detail.contains("/etc/neox/genesis.json"),
        "{}",
        reth_identity.detail
    );
    assert!(
        !reth_identity.detail.contains("1230000"),
        "{}",
        reth_identity.detail
    );
}
/// Both clients join the same chain, so both get the same identity.
#[test]
fn both_neox_clients_report_the_same_chain() {
    let geth = chain_identity_checks(&node(NodeType::NeoXGeth, Network::Mainnet));
    let reth = chain_identity_checks(&node(NodeType::NeoXReth, Network::Mainnet));
    assert_eq!(geth[0].detail, reth[0].detail);
    assert_eq!(geth[1].detail, reth[1].detail);
}

#[test]
fn private_neox_chain_gate_rejects_prefix_empty_and_public_flags() {
    use crate::diagnostics::CheckSeverity;
    use crate::types::{Network, NodeConfig, NodeStatus, NodeType, StorageEngine};

    let make_node = |node_type: NodeType, args: Vec<&str>| NodeConfig {
        id: "priv-neox".to_string(),
        name: "priv-neox".to_string(),
        node_type,
        network: Network::Private,
        binary_path: std::path::PathBuf::from("/opt/neox/bin"),
        args: args.into_iter().map(String::from).collect(),
        runtime_version: "1.0.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 8545,
        p2p_port: 30303,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    };

    for bad_geth in [
        vec!["--datadir.chain", "/tmp/chain"],
        vec!["--networkid="],
        vec!["--networkid", "47763"],
        vec!["--networkid", "mainnet"],
    ] {
        let checks = chain_identity_checks(&make_node(NodeType::NeoXGeth, bad_geth));
        assert!(
            checks
                .iter()
                .any(|c| c.title == "Private chain spec" && c.severity == CheckSeverity::Critical),
            "expected private-chain-spec blocker"
        );
    }

    let ok_geth =
        chain_identity_checks(&make_node(NodeType::NeoXGeth, vec!["--networkid", "99999"]));
    let private_check = ok_geth.iter().find(|c| c.title == "Private chain spec");
    assert!(matches!(private_check, Some(c) if c.severity == CheckSeverity::Pass));
    let identity_check = ok_geth.iter().find(|c| c.title == "Chain identity");
    assert!(matches!(identity_check, Some(c) if c.detail.contains("99999")));

    for bad_reth in [
        vec!["--chain", "mainnet"],
        vec!["--chain", "neox-testnet"],
        vec!["--chain="],
    ] {
        let checks = chain_identity_checks(&make_node(NodeType::NeoXReth, bad_reth));
        assert!(
            checks
                .iter()
                .any(|c| c.title == "Private chain spec" && c.severity == CheckSeverity::Critical),
            "expected private-chain-spec blocker for neox-rs"
        );
    }

    let ok_reth = chain_identity_checks(&make_node(
        NodeType::NeoXReth,
        vec!["--chain", "/etc/neox/genesis.json"],
    ));
    assert!(ok_reth
        .iter()
        .any(|c| c.title == "Private chain spec" && c.severity == CheckSeverity::Pass));
}
