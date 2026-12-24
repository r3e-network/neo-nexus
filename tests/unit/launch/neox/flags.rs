//! The flags that carry what a Neo X config file cannot: ports, the data
//! directory, and whose value wins when the operator supplied one.

use std::path::PathBuf;

use super::super::*;
use super::{node, value_of, work_dir};
use crate::types::{Network, NodeType};

/// Reth's config file has no port keys, so the ports NeoNexus records for the
/// node only become real if they are passed here.
#[test]
fn the_recorded_ports_reach_the_neox_rs_command_line() {
    let mut args = Vec::new();
    reth_args(
        &node(NodeType::NeoXReth, Network::Mainnet),
        &mut args,
        &work_dir(),
        PathBuf::from("/cfg/neox.toml"),
        &[],
    );
    assert!(args.iter().any(|arg| arg == "--http"));
    assert_eq!(value_of(&args, "--http.addr"), Some("127.0.0.1"));
    assert_eq!(value_of(&args, "--http.port"), Some("18332"));
    assert_eq!(value_of(&args, "--port"), Some("18333"));
}

/// An operator who typed a flag meant it. Overriding it would leave the node
/// listening somewhere other than where they are watching.
#[test]
fn operator_supplied_flags_are_never_overridden() {
    let mut args = vec![
        "--http.port".to_string(),
        "9999".to_string(),
        "--datadir=/mnt/fast/neox".to_string(),
    ];
    reth_args(
        &node(NodeType::NeoXReth, Network::Mainnet),
        &mut args,
        &work_dir(),
        PathBuf::from("/cfg/neox.toml"),
        &[],
    );
    assert_eq!(value_of(&args, "--http.port"), Some("9999"));
    assert_eq!(
        args.iter()
            .filter(|arg| arg.starts_with("--datadir"))
            .count(),
        1,
        "the operator's --datadir=… is not joined by a second one"
    );
}

/// A node already carrying its own `--config` keeps it, and NeoNexus reports no
/// managed config rather than writing one the node will not read.
#[test]
fn an_existing_config_flag_suppresses_the_managed_one() {
    for node_type in [NodeType::NeoXGeth, NodeType::NeoXReth] {
        let mut args = vec!["--config".to_string(), "/etc/neox/own.toml".to_string()];
        let managed = match node_type {
            NodeType::NeoXGeth => {
                geth_args(&mut args, &work_dir(), PathBuf::from("/cfg/neox.toml"))
            }
            _ => reth_args(
                &node(node_type, Network::Mainnet),
                &mut args,
                &work_dir(),
                PathBuf::from("/cfg/neox.toml"),
                &[],
            ),
        };
        assert!(managed.is_none(), "{node_type}");
        assert_eq!(value_of(&args, "--config"), Some("/etc/neox/own.toml"));
    }
}

/// `-c` is not a Neo X flag: Reth declares `config` as `#[arg(long)]` with no
/// short alias, and geth's is `--config`. Treating `-c` as a config flag made
/// the diagnostic promise to leave the operator's file alone while the planner
/// injected `--config` anyway, putting two conflicting flags on one line.
#[test]
fn a_short_c_flag_is_not_mistaken_for_a_neox_config_flag() {
    for node_type in [NodeType::NeoXGeth, NodeType::NeoXReth] {
        let operator_args = vec!["-c".to_string(), "/etc/neox/other.toml".to_string()];
        // The diagnostic reads the operator's own arguments, so it is asked
        // before the planner adds anything to them.
        assert!(
            !crate::launch::runtime_args_include_config(node_type, &operator_args),
            "{node_type}: `-c` must not read as an operator-supplied config",
        );

        let mut args = operator_args;
        let managed = match node_type {
            NodeType::NeoXGeth => {
                geth_args(&mut args, &work_dir(), PathBuf::from("/cfg/neox.toml"))
            }
            _ => reth_args(
                &node(node_type, Network::Mainnet),
                &mut args,
                &work_dir(),
                PathBuf::from("/cfg/neox.toml"),
                &[],
            ),
        };
        assert!(
            managed.is_some(),
            "{node_type}: the managed config is written"
        );
        // So the planner supplies the managed one, agreeing with what the
        // diagnostic just told the operator would happen.
        assert_eq!(value_of(&args, "--config"), Some("/cfg/neox.toml"));
    }
}

/// Geth's chain id, ports and peers all live in the config file, so its command
/// line stays short — but the file still has to be handed to it.
#[test]
fn geth_is_handed_its_managed_config() {
    let mut args = Vec::new();
    let managed = geth_args(&mut args, &work_dir(), PathBuf::from("/cfg/neox.toml"));
    assert_eq!(managed, Some(PathBuf::from("/cfg/neox.toml")));
    assert_eq!(value_of(&args, "--config"), Some("/cfg/neox.toml"));
    assert!(
        !args.iter().any(|arg| arg == "node"),
        "geth has no node verb"
    );
}

#[test]
fn neox_rs_passes_http_api_and_ws_flags_when_ports_are_configured() {
    let mut cfg = node(NodeType::NeoXReth, Network::Mainnet);
    cfg.ws_port = Some(18546);
    let mut args = Vec::new();
    reth_args(
        &cfg,
        &mut args,
        &work_dir(),
        PathBuf::from("/cfg/neox.toml"),
        &[],
    );
    assert_eq!(value_of(&args, "--http.api"), Some("eth,net,web3,txpool"));
    assert!(args.iter().any(|arg| arg == "--ws"));
    assert_eq!(value_of(&args, "--ws.addr"), Some("127.0.0.1"));
    assert_eq!(value_of(&args, "--ws.port"), Some("18546"));

    let mut disabled = node(NodeType::NeoXReth, Network::Mainnet);
    disabled.rpc_port = 0;
    disabled.ws_port = None;
    let mut disabled_args = Vec::new();
    reth_args(
        &disabled,
        &mut disabled_args,
        &work_dir(),
        PathBuf::from("/cfg/neox.toml"),
        &[],
    );
    assert!(!disabled_args.iter().any(|arg| arg == "--http"));
    assert!(!disabled_args.iter().any(|arg| arg == "--http.port"));
    assert!(!disabled_args.iter().any(|arg| arg == "--ws"));
}

#[test]
fn neox_rs_passes_configured_bootnodes_and_trusted_peers_and_enables_private_discovery() {
    let bootnode = "enode://0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef@192.0.2.10:30303";
    let trusted = "enode://fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210@192.0.2.11:30303";
    let peers = vec![
        NodePeer::new(NodePeerKind::Bootnode, bootnode, "private boot").unwrap(),
        NodePeer::new(NodePeerKind::Trusted, trusted, "validator").unwrap(),
    ];
    let mut args = Vec::new();
    reth_args(
        &node(NodeType::NeoXReth, Network::Private),
        &mut args,
        &work_dir(),
        PathBuf::from("/cfg/neox.toml"),
        &peers,
    );
    assert_eq!(value_of(&args, "--bootnodes"), Some(bootnode));
    assert_eq!(value_of(&args, "--trusted-peers"), Some(trusted));
    assert!(!args.iter().any(|arg| arg == "--disable-discovery"));
    assert_eq!(value_of(&args, "--discovery.port"), Some("18333"));
}
