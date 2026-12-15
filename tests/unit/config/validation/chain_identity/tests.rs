use super::*;

use std::path::PathBuf;

use crate::{
    config::{format::ConfigFormat, ConfigGenerator, ConfigValidationSeverity, ConfigValidator},
    types::{NodeStatus, NodeType, StorageEngine},
};

/// A bare report to push findings into. `ConfigValidationReport` has no
/// constructor because production only ever builds one through the validator.
fn empty_report(node_type: NodeType) -> crate::config::ConfigValidationReport {
    crate::config::ConfigValidationReport {
        node_type,
        format: ConfigFormat::Json,
        checks: Vec::new(),
    }
}

fn rank(severity: ConfigValidationSeverity) -> u8 {
    match severity {
        ConfigValidationSeverity::Pass => 0,
        ConfigValidationSeverity::Warning => 1,
        ConfigValidationSeverity::Critical => 2,
    }
}

fn node(node_type: NodeType, network: Network) -> NodeConfig {
    NodeConfig {
        id: "node-1".to_string(),
        name: "node-1".to_string(),
        node_type,
        network,
        binary_path: PathBuf::from("/opt/neo/node"),
        args: Vec::new(),
        runtime_version: "1.0".to_string(),
        storage_engine: match node_type {
            NodeType::NeoRs => StorageEngine::RocksDb,
            _ => StorageEngine::LevelDb,
        },
        rpc_port: 30332,
        p2p_port: 30333,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    }
}

fn findings(
    node_type: NodeType,
    network: Network,
) -> Vec<(&'static str, ConfigValidationSeverity, String)> {
    let node = node(node_type, network);
    let rendered = ConfigGenerator::render_for_node(&node, &[]).expect("the config renders");
    ConfigValidator::validate_rendered(&node, &rendered)
        .checks
        .into_iter()
        .map(|check| (check.title, check.severity, check.detail))
        .collect()
}

/// One check by its exact title. `starts_with` is not enough: the drift check
/// beside this one is titled "Seed list matches", and matching the prefix would
/// silently assert against the wrong finding.
fn finding(
    node_type: NodeType,
    network: Network,
    title: &str,
) -> Option<(ConfigValidationSeverity, String)> {
    findings(node_type, network)
        .into_iter()
        .find(|(found, _, _)| *found == title)
        .map(|(_, severity, detail)| (severity, detail))
}

fn worst(node_type: NodeType, network: Network) -> ConfigValidationSeverity {
    findings(node_type, network)
        .into_iter()
        .map(|(_, severity, _)| severity)
        .max_by_key(|severity| rank(*severity))
        .unwrap_or(ConfigValidationSeverity::Pass)
}

/// **The reproduction the register recorded.**
///
/// Every one of these reported "ready" with zero findings, over a config that
/// described a node which could not join anything: neo-go private rendered
/// `SeedList: []` and `StandbyCommittee: []` and was called ready with 10
/// passes. The existing checks compare the file against what this workspace
/// would generate, which cannot catch a workspace generating an unusable file —
/// `effective_seed_nodes(Private, None)` is empty, and `len >= 0` passes.
#[test]
fn a_private_node_with_no_seeds_is_no_longer_called_ready() {
    for node_type in [NodeType::NeoGo, NodeType::NeoRs, NodeType::NeoCli] {
        let Some(seed_finding) = finding(node_type, Network::Private, "Seed list") else {
            unreachable!("{node_type} reported nothing at all about its seed list")
        };
        assert_eq!(
            seed_finding.0,
            ConfigValidationSeverity::Warning,
            "{node_type}: {}",
            seed_finding.1
        );
        assert_ne!(
            worst(node_type, Network::Private),
            ConfigValidationSeverity::Pass,
            "{node_type} private still reports clean"
        );
    }
}

/// A public network is genuinely ready, and must stay silent.
///
/// A check that fires on every correctly-configured node teaches operators to
/// ignore it, which costs more than the problem it reports.
#[test]
fn a_public_node_reports_nothing_because_nothing_is_wrong_with_it() {
    for node_type in [NodeType::NeoGo, NodeType::NeoRs, NodeType::NeoCli] {
        for network in [Network::Mainnet, Network::Testnet] {
            assert_eq!(
                worst(node_type, network),
                ConfigValidationSeverity::Pass,
                "{node_type} on {network} reported: {:?}",
                findings(node_type, network)
            );
        }
    }
}

/// **The worst case, fixed at the generator.**
///
/// neo-cli's `ProtocolConfiguration` was `{"Network": 1230000}` and nothing
/// else, because the generator wrote the identity keys only under a profile. A
/// client that finds no seed list and no committee uses the ones it was
/// compiled with — the **public** ones — so the node dialled MainNet seeds and
/// trusted the MainNet committee while carrying a private magic. It joined the
/// wrong chain rather than no chain, silently.
#[test]
fn neo_cli_always_writes_the_identity_keys_rather_than_inheriting_public_ones() {
    for network in [Network::Mainnet, Network::Testnet, Network::Private] {
        let node = node(NodeType::NeoCli, network);
        let rendered = ConfigGenerator::render_for_node(&node, &[]).expect("the config renders");
        let value: serde_json::Value =
            serde_json::from_str(&rendered.text).expect("neo-cli config is JSON");
        let protocol = &value["ProtocolConfiguration"];
        for key in ["SeedList", "ValidatorsCount", "StandbyCommittee"] {
            assert!(
                !protocol[key].is_null(),
                "{network}: {key} is absent, so neo-cli would use its compiled-in value"
            );
        }
    }
}

/// neo-rs takes no committee in its config — the client holds its own — so an
/// absent one there is the schema, not an omission. Reporting it would be a
/// finding an operator could never clear.
#[test]
fn a_client_that_cannot_express_a_committee_is_not_faulted_for_lacking_one() {
    let committee = finding(NodeType::NeoRs, Network::Private, "Standby committee");
    assert!(
        committee
            .as_ref()
            .is_none_or(|(severity, _)| *severity == ConfigValidationSeverity::Pass),
        "neo-rs was faulted for a key its config format does not have: {committee:?}"
    );
}

/// A committee smaller than the validators it must elect is a node that refuses
/// to start. The check reads both numbers out of the same file rather than
/// against an expectation, so it catches a hand-edited config too.
#[test]
fn a_committee_too_small_for_its_validator_count_is_critical() {
    let mut report = empty_report(NodeType::NeoCli);
    check_chain_identity(
        &mut report,
        &node(NodeType::NeoCli, Network::Private),
        &ChainIdentity {
            seed_count: Some(3),
            committee_count: Some(1),
            validators_count: Some(4),
            committee_is_expressible: true,
        },
        false,
    );
    let committee = report
        .checks
        .iter()
        .find(|check| check.title == "Standby committee")
        .expect("the committee is checked");
    assert_eq!(committee.severity, ConfigValidationSeverity::Critical);
    assert!(committee.detail.contains("cannot elect more validators"));
}

/// An **absent** key and an **empty** key are different failures and get
/// different severities, because a critical finding stops the config being
/// written at all.
///
/// Absent means the client falls back to its public defaults and joins the
/// wrong network — wrong, and worth refusing. Empty means the node will not
/// sync, which is serious but is also exactly right for a single-node private
/// chain that produces its own blocks; refusing that would strand a legitimate
/// setup.
#[test]
fn an_absent_key_is_critical_where_an_empty_one_is_only_a_warning() {
    let private = node(NodeType::NeoCli, Network::Private);

    let mut absent = empty_report(NodeType::NeoCli);
    check_chain_identity(
        &mut absent,
        &private,
        &ChainIdentity {
            seed_count: None,
            committee_count: None,
            validators_count: None,
            committee_is_expressible: true,
        },
        false,
    );
    assert!(absent
        .checks
        .iter()
        .all(|check| check.severity == ConfigValidationSeverity::Critical));

    let mut empty = empty_report(NodeType::NeoCli);
    check_chain_identity(
        &mut empty,
        &private,
        &ChainIdentity {
            seed_count: Some(0),
            committee_count: Some(0),
            validators_count: Some(0),
            committee_is_expressible: true,
        },
        false,
    );
    assert!(empty
        .checks
        .iter()
        .all(|check| check.severity == ConfigValidationSeverity::Warning));
}

/// A single-validator private chain has no peers by construction.
///
/// The node holds the consensus duty and its own key is the whole standby
/// committee, so an empty seed list is the shape of the network. Warning about
/// it leaves an operator with an open finding they cannot clear and no way to
/// tell it from the node that really is stranded at height zero.
#[test]
fn a_node_that_is_its_own_chain_is_not_faulted_for_having_no_seeds() {
    let mut report = empty_report(NodeType::NeoGo);
    check_chain_identity(
        &mut report,
        &node(NodeType::NeoGo, Network::Private),
        &ChainIdentity {
            seed_count: Some(0),
            committee_count: Some(1),
            validators_count: Some(1),
            committee_is_expressible: true,
        },
        true,
    );
    let seeds = report
        .checks
        .iter()
        .find(|check| check.title == "Seed list")
        .expect("the seed list is checked");
    assert_eq!(seeds.severity, ConfigValidationSeverity::Pass);
    assert!(seeds.detail.contains("only member of its private chain"));
}

/// The exemption is narrow: a duty that does not sign, or a committee with
/// anyone else in it, still has to reach somebody.
#[test]
fn only_a_single_validator_consensus_node_produces_its_own_blocks() {
    let profile = crate::config::RuntimeConfigProfile {
        network_magic: 1,
        seed_nodes: Vec::new(),
        committee_public_keys: vec!["02ab".to_string()],
        validators_count: 1,
        consensus_enabled: true,
    };
    let consensus = crate::config::GenerationContext::for_role(crate::roles::NodeRole::Consensus);
    assert!(produces_own_blocks(Some(&profile), &consensus));
    assert!(!produces_own_blocks(None, &consensus));
    assert!(!produces_own_blocks(
        Some(&profile),
        &crate::config::GenerationContext::default()
    ));
    let mut two = profile.clone();
    two.committee_public_keys.push("02cd".to_string());
    two.validators_count = 2;
    assert!(!produces_own_blocks(Some(&two), &consensus));
}

/// A standalone private Neo X Geth node must name its chain id with the
/// persisted `--networkid` argument. The generated config, the validator and
/// the launch arguments have to agree on that number, not on a default.
#[test]
fn a_private_geth_chain_id_from_the_node_arguments_validates_against_its_config() {
    let mut private = node(NodeType::NeoXGeth, Network::Private);
    private.args = vec!["--networkid".to_string(), "99999".to_string()];
    let rendered = ConfigGenerator::render_for_node(&private, &[]).expect("the config renders");
    assert!(
        rendered.text.contains("NetworkId = 99999"),
        "the managed config must carry the persisted chain id: {}",
        rendered.text
    );
    let report = ConfigValidator::validate_rendered(&private, &rendered);
    let chain = report
        .checks
        .into_iter()
        .find(|check| check.title == "Chain id")
        .expect("the chain id check runs for Neo X Geth");
    assert_eq!(
        chain.severity,
        ConfigValidationSeverity::Pass,
        "{}",
        chain.detail
    );
    let mut mainnet = node(NodeType::NeoXGeth, Network::Mainnet);
    mainnet.args = vec!["--networkid".to_string(), "99999".to_string()];
    let rendered = ConfigGenerator::render_for_node(&mainnet, &[]).expect("the config renders");
    assert!(
        rendered.text.contains("NetworkId = 47763"),
        "a public node keeps its published chain id: {}",
        rendered.text
    );
}
