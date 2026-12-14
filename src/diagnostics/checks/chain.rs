//! What chain a node believes it is on.
//!
//! Neo N3 proves this with a network magic that every peer handshake checks: a
//! node with the wrong one is refused by every peer and the mistake is loud.
//!
//! Neo X does guard it, but later and more quietly. Its identity is an EIP-155
//! chain id plus a genesis block, and a peer whose genesis differs is dropped
//! during the handshake — so a node initialised from the wrong genesis does not
//! sync a different chain, it syncs *nothing*: it sits at block 0 with no peers,
//! which reads as a network problem rather than a wrong-genesis problem. So the
//! expected block-0 hash is published here, where an operator can compare it
//! against `eth_getBlockByNumber(0)` instead of hunting for a firewall.
//!
//! The sharper hazard is the other direction. Neither client refuses to start
//! without being told which chain it is on: neox-rs defaults `--chain` to Neo X
//! MainNet, and Neo X Geth's `NetworkId` alone does not pin a genesis. A node an
//! operator labelled **Private** therefore joins a real public chain unless they
//! supply their own spec, so that is a launch blocker rather than a note.

use crate::{
    config::{neox_block_period_secs, neox_chain_id, neox_genesis_hash, neox_validator_count},
    diagnostics::{CheckSeverity, DiagnosticCheck, DiagnosticResolution},
    types::{ChainFamily, Network, NodeConfig, NodeType},
};

pub(in crate::diagnostics) fn chain_identity_checks(node: &NodeConfig) -> Vec<DiagnosticCheck> {
    if node.node_type.family() != ChainFamily::NeoX {
        return Vec::new();
    }

    let mut checks = vec![chain_identity_check(node), genesis_check(node)];
    checks.extend(private_chain_spec_check(node));
    checks
}

/// What is actually known about the chain this node is on.
///
/// On the public networks the chain id, block period and validator count are
/// facts NeoNexus holds. On a private network it holds none of them: the chain
/// spec is the operator's, NeoNexus generates no genesis and reads none, so a
/// validator count here would be a number nothing computed. The check used to
/// answer "chain id 1230000, 5s blocks, 1 dBFT consensus nodes" with a pass —
/// over a chain whose genesis this build explicitly refuses to generate.
fn chain_identity_check(node: &NodeConfig) -> DiagnosticCheck {
    if node.network != Network::Private {
        return DiagnosticCheck::new(
            CheckSeverity::Pass,
            "Chain identity",
            format!(
                "Neo X {}: chain id {}, {}s blocks, {} dBFT consensus nodes.",
                node.network,
                neox_chain_id(node.network, None),
                neox_block_period_secs(node.network),
                neox_validator_count(node.network),
            ),
            DiagnosticResolution::ConfigWorkspace,
        );
    }
    let stated = match node.node_type {
        NodeType::NeoXGeth => extract_flag_value(&node.args, "--networkid")
            .and_then(|value| value.parse::<u64>().ok())
            .map(|id| {
                format!(
                    "This node's --networkid argument states chain id {id}, which overrides \
                     the id NeoNexus writes into the managed config."
                )
            }),
        _ => extract_flag_value(&node.args, "--chain")
            .map(|spec| format!("This node's --chain argument names chain spec {spec}.")),
    };
    DiagnosticCheck::new(
        CheckSeverity::Info,
        "Chain identity",
        format!(
            "A private Neo X network's block period and validator count belong to the chain \
             spec it runs; NeoNexus generates no genesis and reads none, so it cannot state \
             them. {}",
            stated.unwrap_or_else(|| {
                "This node's arguments name neither a chain id nor a chain spec.".to_string()
            })
        ),
        DiagnosticResolution::ConfigWorkspace,
    )
}

/// A private Neo X network must be given its own chain spec, explicitly.
///
/// NeoNexus generates no Neo X genesis — an allocation it invented would be a
/// chain of one — and the clients do not fail closed: omitting the chain gets
/// Neo X MainNet, not an error. So a node marked Private with no operator-
/// supplied chain in its launch arguments is stopped here, because the failure
/// it would otherwise reach is silent and involves real MainNet keys.
fn private_chain_spec_check(node: &NodeConfig) -> Option<DiagnosticCheck> {
    if node.network != Network::Private {
        return None;
    }
    if has_valid_private_chain_argument(node.node_type, &node.args) {
        return Some(DiagnosticCheck::new(
            CheckSeverity::Pass,
            "Private chain spec",
            "The launch arguments name the chain spec this private network runs.".to_string(),
            DiagnosticResolution::NodeStudio,
        ));
    }
    Some(DiagnosticCheck::new(
        CheckSeverity::Critical,
        "Private chain spec",
        format!(
            "A private Neo X node must be launched with its own chain spec. Add `{}` to this \
             node's arguments; without it {} joins Neo X MainNet, and keys used on it sign \
             MainNet-valid transactions.",
            chain_flag_hint(node.node_type),
            node.node_type,
        ),
        DiagnosticResolution::NodeStudio,
    ))
}

/// Whether the operator supplied a valid private-network chain specifier for
/// this specific client. Rejects MainNet chain IDs/specs, empty values, and
/// `--datadir.chain` (which selects a datadir path, not a chain spec).
fn has_valid_private_chain_argument(node_type: NodeType, args: &[String]) -> bool {
    const MAINNET_CHAIN_ID: u64 = 47_763;
    match node_type {
        NodeType::NeoXGeth => extract_flag_value(args, "--networkid")
            .and_then(|val| val.parse::<u64>().ok())
            .is_some_and(|id| id != 0 && id != MAINNET_CHAIN_ID),
        NodeType::NeoXReth => extract_flag_value(args, "--chain").is_some_and(|val| {
            let norm = val.trim().to_ascii_lowercase();
            !norm.is_empty()
                && norm != "mainnet"
                && norm != "neox-mainnet"
                && norm != "testnet"
                && norm != "neox-testnet"
                && norm != "47763"
        }),
        _ => false,
    }
}

fn extract_flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let prefix = format!("{flag}=");
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            let next = iter.next().map(|s| s.trim()).filter(|s| !s.is_empty());
            if next.is_some() {
                return next;
            }
        } else if let Some(val) = arg.strip_prefix(&prefix) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn chain_flag_hint(node_type: NodeType) -> &'static str {
    match node_type {
        // Geth takes the chain from a datadir initialised by `geth init`, and
        // pins the id separately; naming the id is the part it can express.
        NodeType::NeoXGeth => "--networkid <your chain id>",
        _ => "--chain <your-chainspec>.json",
    }
}

/// Neither client checks its genesis against the chain id it was given, so this
/// is the only place the mismatch can be caught before the node has synced a
/// chain nobody else is on.
fn genesis_check(node: &NodeConfig) -> DiagnosticCheck {
    let detail = match neox_genesis_hash(node.network) {
        Some(hash) => format!(
            "Verify block 0 hashes to {hash}. A data directory initialised from another genesis \
             syncs a different chain while still reporting the configured chain id."
        ),
        None => "A private Neo X network needs its own genesis file, shared byte for byte by \
                 every member; NeoNexus does not generate one, because an invented allocation \
                 produces a chain of one."
            .to_string(),
    };
    DiagnosticCheck::new(
        CheckSeverity::Warning,
        "Genesis anchor",
        detail,
        DiagnosticResolution::ConfigWorkspace,
    )
}

#[cfg(test)]
#[path = "../../../tests/unit/diagnostics/checks/chain/tests.rs"]
mod tests;
