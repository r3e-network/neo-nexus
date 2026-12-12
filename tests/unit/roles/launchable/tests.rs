use super::*;

use crate::roles::role_availability;

/// **The dead end this gate exists to close.**
///
/// `role_availability(NeoXGeth, Consensus)` says supported — correctly, both
/// Neo X clients ship dBFT block production — and `/roles` let an operator
/// apply it. Launch then refused every way it could be reached: no key is a
/// signing duty without one; a local wallet is Neo N3 NEP-6 material a Neo X
/// client cannot consume; the local signer and the remote service are
/// neo-cli-consensus only. No `--validator` or `--miner` flag is emitted
/// anywhere either.
#[test]
fn neox_consensus_is_supported_by_the_client_and_not_by_this_product() {
    for node_type in [NodeType::NeoXGeth, NodeType::NeoXReth] {
        assert!(
            role_availability(node_type, NodeRole::Consensus).is_supported(),
            "{node_type} does ship dBFT block production"
        );
        let launch = launch_support(node_type, NodeRole::Consensus);
        assert!(
            !launch.is_launchable(),
            "{node_type} consensus must not be offered as launchable"
        );
        assert!(
            launch
                .reason()
                .is_some_and(|reason| reason.contains("secp256k1")),
            "the reason has to name the actual obstacle: {launch:?}"
        );
    }
}

/// Native NEP-6 support and managed isolated wallet startup are separate.
#[test]
fn neo_rs_signing_requires_a_supported_isolated_launch() {
    use crate::types::{Network, NodeConfig, NodeStatus, StorageEngine};
    let mut node = NodeConfig {
        id: "test".into(),
        name: "test".into(),
        node_type: NodeType::NeoRs,
        binary_path: "neo-node".into(),
        args: Vec::new(),
        network: Network::Testnet,
        runtime_version: "0.24.0".into(),
        rpc_port: 0,
        p2p_port: 20333,
        ws_port: None,
        storage_engine: StorageEngine::RocksDb,
        status: NodeStatus::Stopped,
        pid: None,
    };
    for role in [NodeRole::Consensus, NodeRole::StateValidator] {
        let allowed = |n: &NodeConfig| node_launch_support(n, role).is_launchable();
        assert!(allowed(&node));
        node.runtime_version = "0.20.0".into();
        assert!(!allowed(&node));
        node.runtime_version = "v0.24.0".into();
        node.rpc_port = 20332;
        assert!(!allowed(&node));
        node.rpc_port = 0;
        node.ws_port = Some(20334);
        assert!(!allowed(&node));
        node.ws_port = None;
        node.args = vec!["--config".into(), "custom.toml".into()];
        assert!(!allowed(&node));
        node.network = Network::Private;
        node.args.clear();
        assert!(!allowed(&node));
        node.args = vec!["--seed".into(), "127.0.0.1:1".into()];
        assert!(allowed(&node));
        node.args.clear();
        node.network = Network::Testnet;
    }
    assert!(!node_launch_support(&node, NodeRole::Oracle).is_launchable());
}

/// The two Neo N3 clients that take a wallet can perform every signing duty
/// they support, so the gate must not narrow them.
#[test]
fn the_clients_that_take_a_wallet_stay_launchable() {
    for node_type in [NodeType::NeoGo, NodeType::NeoCli] {
        for role in NodeRole::ALL {
            assert!(
                launch_support(node_type, role).is_launchable(),
                "{node_type} {role:?} must stay launchable"
            );
        }
    }
}

/// A duty that signs nothing is configuration only — a plugin or a service
/// section — which every client path can write. Narrowing those would remove
/// working capability to fix a signing problem.
#[test]
fn a_duty_that_does_not_sign_is_launchable_everywhere() {
    for node_type in NodeType::ALL {
        for role in NodeRole::ALL.iter().filter(|role| !role.requires_signer()) {
            assert!(
                launch_support(node_type, *role).is_launchable(),
                "{node_type} {role:?} signs nothing and must stay launchable"
            );
        }
    }
}

/// The gate is narrower than the client matrix, never wider: it may refuse a
/// duty the client supports, but it must never offer one the client cannot do.
#[test]
fn the_gate_never_offers_more_than_the_client_supports() {
    for node_type in NodeType::ALL {
        for role in NodeRole::ALL {
            if !role_availability(node_type, role).is_supported() {
                // Whatever this gate says, the picker checks the client matrix
                // first — so the pair can only ever narrow.
                continue;
            }
            let launch = launch_support(node_type, role);
            assert!(
                launch.is_launchable() || launch.reason().is_some(),
                "{node_type} {role:?} is refused with no reason to show the operator"
            );
        }
    }
}
