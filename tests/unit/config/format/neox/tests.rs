use super::*;

/// The published EIP-155 ids. A wrong chain id makes every signed transaction
/// replayable on another chain, so these are transcribed, never derived.
#[test]
fn the_public_chain_ids_are_the_published_ones() {
    assert_eq!(neox_chain_id(Network::Mainnet, None), 47_763);
    assert_eq!(neox_chain_id(Network::Testnet, None), 12_227_332);
}

/// Neo X chain ids must never collide with the Neo N3 network magics, or an
/// operator reading "47763" somewhere would have no way to tell which chain a
/// node is on.
#[test]
fn neox_chain_ids_are_distinct_from_the_n3_magics() {
    let n3 = [860_833_102_u64, 894_710_606];
    for network in [Network::Mainnet, Network::Testnet] {
        assert!(!n3.contains(&neox_chain_id(network, None)));
    }
}

#[test]
fn every_public_bootnode_is_a_complete_enode_url() {
    for network in [Network::Mainnet, Network::Testnet] {
        let bootnodes = neox_bootnodes(network);
        assert_eq!(bootnodes.len(), 2, "{network} should have two bootnodes");
        for bootnode in bootnodes {
            assert!(bootnode.starts_with("enode://"), "{bootnode}");
            let (id, endpoint) = bootnode
                .trim_start_matches("enode://")
                .split_once('@')
                .expect("an enode URL carries node-id@host:port");
            // A secp256k1 public key without its prefix byte: 64 bytes of hex.
            assert_eq!(id.len(), 128, "node id in {bootnode}");
            assert!(id.chars().all(|c| c.is_ascii_hexdigit()), "{bootnode}");
            assert!(endpoint.contains(':'), "{bootnode}");
        }
    }
}

/// A line continuation that dropped a character would still look like a valid
/// enode URL, so the mainnet ids are pinned exactly.
#[test]
fn the_mainnet_bootnode_endpoints_are_pinned() {
    let bootnodes = neox_bootnodes(Network::Mainnet);
    assert!(bootnodes[0].ends_with("@34.42.6.58:30303"));
    assert!(bootnodes[1].ends_with("@34.87.188.162:30303"));
    assert!(bootnodes[0].starts_with("enode://92eec46dd8b67ea8"));
    assert!(bootnodes[1].starts_with("enode://f289fb5c83ed39cf"));
}

/// Testnet peers listen on 30304, not 30303: dialling the mainnet port would
/// silently sync a testnet node against mainnet peers that reject it.
#[test]
fn the_testnet_bootnodes_use_their_own_port() {
    for bootnode in neox_bootnodes(Network::Testnet) {
        assert!(bootnode.ends_with(":30304"), "{bootnode}");
    }
}

/// Inventing peers for a private network sends the node hunting for hosts the
/// operator does not own.
#[test]
fn a_private_network_has_no_bootnodes_and_no_genesis_hash() {
    assert!(neox_bootnodes(Network::Private).is_empty());
    assert!(neox_genesis_hash(Network::Private).is_none());
    assert!(neox_reth_chain(Network::Private).is_none());
}

#[test]
fn the_genesis_hashes_are_32_byte_hex() {
    for network in [Network::Mainnet, Network::Testnet] {
        let hash = neox_genesis_hash(network).expect("a public network has a genesis hash");
        assert_eq!(hash.len(), 66, "0x + 64 hex digits");
        assert!(hash[2..].chars().all(|c| c.is_ascii_hexdigit()));
    }
    assert_ne!(
        neox_genesis_hash(Network::Mainnet),
        neox_genesis_hash(Network::Testnet)
    );
}

/// The names neox-rs accepts for `--chain`. Anything else aborts at startup.
#[test]
fn the_reth_chain_names_match_the_client() {
    assert_eq!(neox_reth_chain(Network::Mainnet), Some("neox-mainnet"));
    assert_eq!(neox_reth_chain(Network::Testnet), Some("neox-testnet"));
}

/// A private chain id follows the operator's own network number so one private
/// network stays internally consistent across both chain families.
#[test]
fn a_private_chain_id_follows_the_operator_profile() {
    let profile = RuntimeConfigProfile {
        network_magic: 776_655,
        ..profile_defaults()
    };
    assert_eq!(
        neox_chain_id(Network::Private, Some(&profile)),
        776_655,
        "the profile's own network number is the private chain id"
    );
    assert_eq!(neox_chain_id(Network::Private, None), 1_230_000);
}

#[test]
fn neox_blocks_are_three_times_faster_than_n3() {
    assert_eq!(neox_block_period_secs(Network::Mainnet), 5);
    assert_eq!(neox_validator_count(Network::Mainnet), 7);
    assert_eq!(neox_validator_count(Network::Private), 1);
}

fn profile_defaults() -> RuntimeConfigProfile {
    RuntimeConfigProfile {
        network_magic: 0,
        seed_nodes: Vec::new(),
        validators_count: 1,
        committee_public_keys: Vec::new(),
        consensus_enabled: false,
    }
}

fn neox_node(
    node_type: crate::types::NodeType,
    network: Network,
    args: &[&str],
) -> crate::types::NodeConfig {
    crate::types::NodeConfig {
        id: "neox-node".to_string(),
        name: "neox-node".to_string(),
        node_type,
        network,
        binary_path: std::path::PathBuf::from("/opt/neox/bin"),
        args: args.iter().map(|arg| (*arg).to_string()).collect(),
        runtime_version: "1.0.0".to_string(),
        storage_engine: crate::types::StorageEngine::LevelDb,
        rpc_port: 8545,
        p2p_port: 30303,
        ws_port: None,
        status: crate::types::NodeStatus::Stopped,
        pid: None,
    }
}

#[test]
fn a_private_geth_chain_id_follows_the_persisted_network_argument() {
    let profile = RuntimeConfigProfile {
        network_magic: 776_655,
        ..profile_defaults()
    };
    let geth = neox_node(
        crate::types::NodeType::NeoXGeth,
        Network::Private,
        &["--networkid", "99999"],
    );
    assert_eq!(neox_node_chain_id(&geth, None), 99_999);
    assert_eq!(
        neox_node_chain_id(&geth, Some(&profile)),
        99_999,
        "the operator argument is the id the client honors over the config file"
    );
    let equals = neox_node(
        crate::types::NodeType::NeoXGeth,
        Network::Private,
        &["--networkid=54321"],
    );
    assert_eq!(neox_node_chain_id(&equals, None), 54_321);
    let fallback = neox_node(crate::types::NodeType::NeoXGeth, Network::Private, &[]);
    assert_eq!(neox_node_chain_id(&fallback, None), 1_230_000);
    assert_eq!(neox_node_chain_id(&fallback, Some(&profile)), 776_655);
    let reth = neox_node(
        crate::types::NodeType::NeoXReth,
        Network::Private,
        &["--networkid", "99999", "--chain", "/etc/neox/genesis.json"],
    );
    assert_eq!(neox_node_chain_id(&reth, None), 1_230_000);
    let mainnet = neox_node(
        crate::types::NodeType::NeoXGeth,
        Network::Mainnet,
        &["--networkid", "99999"],
    );
    assert_eq!(neox_node_chain_id(&mainnet, None), 47_763);
}

#[test]
fn a_network_argument_parser_ignores_bad_values_and_reads_both_forms() {
    let parse = |args: &[&str]| {
        let owned: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        neox_network_id_argument(&owned)
    };
    assert_eq!(parse(&["--networkid", " 77 "]), Some(77));
    assert_eq!(parse(&["--networkid=88"]), Some(88));
    assert_eq!(parse(&["--networkid= 89 "]), Some(89));
    assert_eq!(parse(&["--networkid="]), None);
    assert_eq!(parse(&["--networkid", "mainnet"]), None);
    assert_eq!(parse(&["--networkid", "0"]), None);
    assert_eq!(parse(&["--networkid"]), None);
    assert_eq!(parse(&["--chain", "private.json"]), None);
}
