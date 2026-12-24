//! The neox-rs config file.
//!
//! neox-rs is a Reth fork, and Reth splits its settings in two: the TOML file
//! holds pipeline and peering *tuning* (`[stages] [prune] [peers] [sessions]
//! [static_files]` — see `Config` in `crates/config/src/config.rs`), while the
//! chain, the data directory and every listening port are **command-line
//! flags**. There is no key in this file for an RPC port.
//!
//! So this generator writes what the file can actually hold, and the launch
//! plan carries the rest. Emitting a `port` here would look configured and do
//! nothing — the failure neo-rs already taught us, since serde ignores unknown
//! keys rather than rejecting them.

use anyhow::{Context, Result};
use serde::Serialize;

use crate::types::{Network, NodeConfig, NodePeerKind};

use super::super::super::format::{neox_reth_chain, GenerationContext, RuntimeConfigProfile};
use super::header;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct RethConfig {
    peers: RethPeers,
}

/// `PeersConfig` carries `#[serde(default)]`, so a partial table is valid and
/// every unwritten field keeps the client's own default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct RethPeers {
    trusted_nodes: Vec<String>,
    trusted_nodes_only: bool,
    connection_info: RethConnections,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct RethConnections {
    max_outbound: usize,
    max_inbound: usize,
}

pub(super) fn reth_toml(
    node: &NodeConfig,
    _profile: Option<&RuntimeConfigProfile>,
    context: &GenerationContext,
) -> Result<String> {
    let trusted_nodes = GenerationContext::merge_unique(
        context.peers_of(NodePeerKind::Trusted),
        context.peers_of(NodePeerKind::Static),
    );
    let config = RethConfig {
        peers: RethPeers {
            trusted_nodes,
            // A private network with no trusted peers and this set would
            // refuse every connection, so it stays off until an operator
            // explicitly opts in.
            trusted_nodes_only: false,
            connection_info: RethConnections {
                max_outbound: 100,
                max_inbound: 30,
            },
        },
    };

    let body = toml::to_string_pretty(&config).context("failed to render neox-rs config")?;
    Ok(format!("{}{body}", header(&preamble(node, context))))
}

/// The flags that carry everything this file cannot.
fn preamble(node: &NodeConfig, context: &GenerationContext) -> String {
    let chain = neox_reth_chain(node.network).map_or_else(
        || "<your chainspec>.json    # a private network needs its own genesis".to_string(),
        ToString::to_string,
    );
    let bootnodes = context.peers_of(NodePeerKind::Bootnode);
    let trusted = GenerationContext::merge_unique(
        context.peers_of(NodePeerKind::Trusted),
        context.peers_of(NodePeerKind::Static),
    );
    let discovery = if node.network == Network::Private && bootnodes.is_empty() {
        "\n#   --disable-discovery"
    } else {
        ""
    };
    let bootnodes_flag = if bootnodes.is_empty() {
        String::new()
    } else {
        format!("\n#   --bootnodes {}", bootnodes.join(","))
    };
    let trusted_flag = if trusted.is_empty() {
        String::new()
    } else {
        format!("\n#   --trusted-peers {}", trusted.join(","))
    };
    let http = if node.rpc_port == 0 {
        "HTTP RPC disabled in the managed launch plan".to_owned()
    } else {
        format!(
            "--http --http.addr 127.0.0.1 --http.port {} --http.api eth,net,web3,txpool",
            node.rpc_port
        )
    };
    let ws = match node.ws_port.filter(|port| *port > 0) {
        Some(port) => {
            format!("\n#   --ws --ws.addr 127.0.0.1 --ws.port {port} --ws.api eth,net,web3,txpool")
        }
        None => String::new(),
    };
    format!(
        "neox-rs takes its chain, data directory and ports as flags, not as\n\
         # config keys. The launch plan passes:\n\
         #   node --chain {chain}\n\
         #   {http}{ws}\n\
         #   --port {p2p}{discovery}{bootnodes_flag}{trusted_flag}\n\
         # The chain spec is compiled into the client, so unlike Neo X Geth\n\
         # this node needs no genesis file.",
        p2p = node.p2p_port,
    )
}

#[cfg(test)]
#[path = "../../../../tests/unit/config/generator/neox/reth/tests.rs"]
mod tests;
