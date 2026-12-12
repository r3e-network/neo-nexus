use crate::types::Network;

use super::RuntimeConfigProfile;

/// These upstream releases reject the Huyao key before startup. Never
/// remove an activation to make an older binary accept a public network.
/// Custom builds with other version labels still need runtime validation.
pub(crate) fn check_public_runtime(
    kind: crate::types::NodeType,
    network: Network,
    version: &str,
) -> anyhow::Result<()> {
    if kind == crate::types::NodeType::NeoGo && network != Network::Private {
        let version = version.trim().trim_start_matches('v');
        let release = version.split('+').next().unwrap_or_default();
        anyhow::ensure!(
            !matches!(release, "0.116" | "0.116.0" | "0.117" | "0.117.0"),
            "neo-go {release} 不识别公网上的 Huyao 升级配置。请选用支持 Huyao 的版本，例如 0.122.0。请勿删除公网上的升级高度。"
        );
    }
    Ok(())
}

/// N3 public activation heights from neo-go config/protocol.{mainnet,testnet}.yml
/// and neo-node src/Neo.CLI/config{,.testnet}.json, through Huyao.
/// Omitting this section makes neo-go enable stable forks at genesis.
/// A private lab must keep its native private-chain activation rules.
pub(in crate::config) fn public_hardforks(
    network: Network,
    prefix: &str,
) -> std::collections::BTreeMap<String, u32> {
    let heights = match network {
        Network::Mainnet => [
            1_730_000, 4_120_000, 5_450_000, 5_570_000, 7_300_000, 8_800_000, 12_020_000,
            15_990_000,
        ],
        Network::Testnet => [
            210_000, 2_680_000, 3_967_000, 4_144_000, 5_870_000, 12_960_000, 17_960_000, 21_560_000,
        ],
        Network::Private => return Default::default(),
    };
    [
        "Aspidochelone",
        "Basilisk",
        "Cockatrice",
        "Domovoi",
        "Echidna",
        "Faun",
        "Gorgon",
        "Huyao",
    ]
    .into_iter()
    .zip(heights)
    .map(|(name, height)| (format!("{prefix}{name}"), height))
    .collect()
}

/// Chain identity. Crate-visible because signing is not the only code that
/// needs it: a witness preimage embeds the magic, so a second copy of this
/// table in the custody path is how one app ends up with keys that sign for two
/// different chains.
pub(crate) fn network_magic(network: Network) -> u32 {
    match network {
        Network::Mainnet => 860_833_102,
        Network::Testnet => 894_710_606,
        Network::Private => 1_230_000,
    }
}

pub(in crate::config) fn effective_network_magic(
    network: Network,
    profile: Option<&RuntimeConfigProfile>,
) -> u32 {
    profile.map_or_else(|| network_magic(network), |profile| profile.network_magic)
}

pub(in crate::config) fn effective_seed_nodes(
    network: Network,
    profile: Option<&RuntimeConfigProfile>,
) -> Vec<String> {
    profile.map_or_else(|| seed_nodes(network), |profile| profile.seed_nodes.clone())
}

pub(in crate::config) fn effective_validators_count(
    network: Network,
    profile: Option<&RuntimeConfigProfile>,
) -> u8 {
    profile.map_or_else(
        || validators_count(network),
        |profile| profile.validators_count,
    )
}

/// The committee a generated config should carry: the private network's own
/// keys when a profile supplies them, otherwise the public network's standby
/// committee. It must never be empty for mainnet or testnet — neo-go treats an
/// absent or short committee as a fatal configuration error.
pub(in crate::config) fn effective_committee_public_keys(
    network: Network,
    profile: Option<&RuntimeConfigProfile>,
) -> Vec<String> {
    match profile {
        Some(profile) if !profile.committee_public_keys.is_empty() => {
            profile.committee_public_keys.clone()
        }
        _ => super::committee::standby_committee(network),
    }
}

pub(super) fn seed_nodes(network: Network) -> Vec<String> {
    match network {
        Network::Mainnet => [
            "seed1.neo.org:10333",
            "seed2.neo.org:10333",
            "seed3.neo.org:10333",
            "seed4.neo.org:10333",
            "seed5.neo.org:10333",
        ]
        .into_iter()
        .map(ToString::to_string)
        .collect(),
        Network::Testnet => [
            "seed1t5.neo.org:20333",
            "seed2t5.neo.org:20333",
            "seed3t5.neo.org:20333",
            "seed4t5.neo.org:20333",
            "seed5t5.neo.org:20333",
        ]
        .into_iter()
        .map(ToString::to_string)
        .collect(),
        Network::Private => Vec::new(),
    }
}

pub(in crate::config) fn broadcast_history_limit(network: Network) -> usize {
    match network {
        Network::Mainnet => 100_000,
        Network::Testnet | Network::Private => 50_000,
    }
}

pub(in crate::config) fn max_transactions_per_block(network: Network) -> u32 {
    match network {
        Network::Mainnet => 200,
        Network::Testnet | Network::Private => 5_000,
    }
}

pub(super) fn validators_count(network: Network) -> u8 {
    match network {
        Network::Mainnet | Network::Testnet => 7,
        Network::Private => 1,
    }
}
