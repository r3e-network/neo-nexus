//! Per-node peer and oracle endpoint configuration.
//!
//! Neo N3 and Neo X clients each consume distinct peer lists:
//! - Neo X Geth reads `BootstrapNodes`, `StaticNodes` and `TrustedNodes`
//!   (`enode://` URLs) from its managed TOML file.
//! - neox-rs reads `trusted_nodes` from its TOML config and accepts
//!   `--bootnodes` and `--trusted-peers` on the command line.
//! - Neo N3 clients (`neo-cli`, `neo-go`, `neo-rs`) read `SeedList` /
//!   `seed_nodes` (`host:port`), and `neo-cli` OracleService reads RPC URLs in
//!   its `Nodes` array.
//!
//! Storing peers as structured rows lets NeoNexus validate every address before
//! it reaches a child process, feed the same values into config generation,
//! launch planning and drift detection, and preserve them across backups.

use std::{fmt, str::FromStr};

use anyhow::{bail, ensure, Result};
use serde::{Deserialize, Serialize};

use super::NodeType;

/// Maximum configured peers one node may hold across all peer kinds.
pub const MAX_NODE_PEERS: usize = 64;
/// Longest accepted peer address string, in characters.
pub const MAX_NODE_PEER_ADDRESS_CHARS: usize = 256;
/// Longest accepted peer note, in characters.
pub const MAX_NODE_PEER_NOTE_CHARS: usize = 128;

/// Role a configured peer plays for a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodePeerKind {
    /// Discovery bootstrap peer (`enode://` for Neo X).
    Bootnode,
    /// Persistent static peer (`enode://` for Neo X).
    Static,
    /// Trusted peer (`enode://` for Neo X).
    Trusted,
    /// Neo N3 P2P seed peer (`host:port`).
    Seed,
    /// Neo N3 OracleService RPC endpoint (`http://` or `https://`).
    Oracle,
}

impl NodePeerKind {
    pub const ALL: [Self; 5] = [
        Self::Bootnode,
        Self::Static,
        Self::Trusted,
        Self::Seed,
        Self::Oracle,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bootnode => "bootnode",
            Self::Static => "static",
            Self::Trusted => "trusted",
            Self::Seed => "seed",
            Self::Oracle => "oracle",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Bootnode => "Bootnode",
            Self::Static => "Static peer",
            Self::Trusted => "Trusted peer",
            Self::Seed => "Seed node",
            Self::Oracle => "Oracle RPC node",
        }
    }

    pub fn placeholder(self) -> &'static str {
        match self {
            Self::Bootnode | Self::Static | Self::Trusted => {
                "enode://<128-hex-pubkey>@192.0.2.10:30303"
            }
            Self::Seed => "192.0.2.10:20333",
            Self::Oracle => "http://127.0.0.1:20332",
        }
    }

    /// Which peer kinds a client actually reads in its configuration or launch flags.
    pub fn allowed_for(self, node_type: NodeType) -> bool {
        match node_type {
            NodeType::NeoCli => matches!(self, Self::Seed | Self::Oracle),
            NodeType::NeoGo | NodeType::NeoRs => matches!(self, Self::Seed),
            NodeType::NeoXGeth | NodeType::NeoXReth => {
                matches!(self, Self::Bootnode | Self::Static | Self::Trusted)
            }
        }
    }

    pub fn options_for(node_type: NodeType) -> Vec<Self> {
        Self::ALL
            .into_iter()
            .filter(|kind| kind.allowed_for(node_type))
            .collect()
    }
}

impl fmt::Display for NodePeerKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for NodePeerKind {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "bootnode" => Ok(Self::Bootnode),
            "static" => Ok(Self::Static),
            "trusted" => Ok(Self::Trusted),
            "seed" => Ok(Self::Seed),
            "oracle" => Ok(Self::Oracle),
            other => bail!(
                "unknown peer kind {other:?}; accepted kinds are bootnode, static, trusted, seed, oracle"
            ),
        }
    }
}

/// One persisted peer or oracle endpoint attached to a node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodePeer {
    pub kind: NodePeerKind,
    pub address: String,
    #[serde(default)]
    pub note: String,
}

impl NodePeer {
    pub fn new(
        kind: NodePeerKind,
        address: impl Into<String>,
        note: impl Into<String>,
    ) -> Result<Self> {
        let peer = Self {
            kind,
            address: address.into().trim().to_string(),
            note: note.into().trim().to_string(),
        };
        peer.validate_for(None)?;
        Ok(peer)
    }

    /// Normalize and validate this peer, optionally checking client compatibility.
    pub fn validate_for(&self, node_type: Option<NodeType>) -> Result<()> {
        if let Some(client) = node_type {
            ensure!(
                self.kind.allowed_for(client),
                "{} peers are not used by {}",
                self.kind.label(),
                client
            );
        }
        let address = self.address.trim();
        ensure!(!address.is_empty(), "peer address is required");
        ensure!(
            address.chars().count() <= MAX_NODE_PEER_ADDRESS_CHARS,
            "peer address must be at most {MAX_NODE_PEER_ADDRESS_CHARS} characters"
        );
        ensure!(
            !address
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace()),
            "peer address must not contain whitespace or control characters"
        );
        let note = self.note.trim();
        ensure!(
            note.chars().count() <= MAX_NODE_PEER_NOTE_CHARS,
            "peer note must be at most {MAX_NODE_PEER_NOTE_CHARS} characters"
        );
        ensure!(
            !note.chars().any(char::is_control),
            "peer note must not contain control characters"
        );

        match self.kind {
            NodePeerKind::Bootnode | NodePeerKind::Static | NodePeerKind::Trusted => {
                validate_enode_url(address)?;
            }
            NodePeerKind::Seed => {
                validate_host_port(address)?;
            }
            NodePeerKind::Oracle => {
                validate_oracle_rpc_url(address)?;
            }
        }
        Ok(())
    }
}

/// Normalize, validate and deduplicate a list of peers for one node.
pub fn validate_node_peers(
    peers: &[NodePeer],
    node_type: Option<NodeType>,
) -> Result<Vec<NodePeer>> {
    let mut normalized = Vec::with_capacity(peers.len());
    for raw in peers {
        let peer = NodePeer {
            kind: raw.kind,
            address: raw.address.trim().to_string(),
            note: raw.note.trim().to_string(),
        };
        peer.validate_for(node_type)?;
        if normalized.iter().any(|existing: &NodePeer| {
            existing.kind == peer.kind && existing.address.eq_ignore_ascii_case(&peer.address)
        }) {
            continue;
        }
        ensure!(
            normalized.len() < MAX_NODE_PEERS,
            "a node can carry at most {MAX_NODE_PEERS} configured peers"
        );
        normalized.push(peer);
    }
    Ok(normalized)
}

/// Validate an `enode://<128 hex>@<host>:<port>` URL (optional `?discport=<port>`).
pub fn is_valid_enode_url(peer: &str) -> bool {
    validate_enode_url(peer).is_ok()
}

fn validate_enode_url(peer: &str) -> Result<()> {
    let Some(rest) = peer.strip_prefix("enode://") else {
        bail!("Neo X peer must start with `enode://`");
    };
    let Some((id, endpoint_and_query)) = rest.split_once('@') else {
        bail!("Neo X enode URL must be `enode://<128-hex-pubkey>@<host>:<port>`");
    };
    ensure!(
        id.len() == 128 && id.chars().all(|ch| ch.is_ascii_hexdigit()),
        "Neo X enode public key must be 128 hexadecimal characters"
    );
    let (endpoint, query) = endpoint_and_query
        .split_once('?')
        .map_or((endpoint_and_query, None), |(ep, q)| (ep, Some(q)));
    validate_host_port(endpoint)?;
    if let Some(query) = query {
        ensure!(
            !query.is_empty() && !query.contains(','),
            "Neo X enode query string must be non-empty and contain no commas"
        );
    }
    Ok(())
}

/// Validate a `host:port` (or `[ipv6]:port`) peer endpoint.
fn validate_host_port(value: &str) -> Result<()> {
    ensure!(
        !value.contains("://") && !value.contains('/') && !value.contains(','),
        "seed peer {value:?} must be formatted as `host:port` without a scheme or path"
    );
    let (host, port_str) = if let Some(rest) = value.strip_prefix('[') {
        let Some((ipv6, tail)) = rest.split_once("]:") else {
            bail!("IPv6 peer {value:?} must be formatted as `[address]:port`");
        };
        (ipv6, tail)
    } else {
        let Some((host, port_str)) = value.rsplit_once(':') else {
            bail!("peer {value:?} must include a `:port` suffix");
        };
        ensure!(
            !host.contains(':'),
            "IPv6 peer {value:?} must wrap the address in brackets: `[address]:port`"
        );
        (host, port_str)
    };
    ensure!(!host.is_empty(), "peer host must not be empty");
    let port: u16 = port_str.parse().map_err(|_| {
        anyhow::anyhow!("peer port {port_str:?} must be a number between 1 and 65535")
    })?;
    ensure!(port > 0, "peer port must be greater than zero");
    Ok(())
}

/// Validate an HTTP(S) RPC URL used by neo-cli `OracleService.Nodes`.
fn validate_oracle_rpc_url(value: &str) -> Result<()> {
    let parsed = url::Url::parse(value)
        .map_err(|error| anyhow::anyhow!("oracle RPC node must be a valid URL: {error}"))?;
    ensure!(
        matches!(parsed.scheme(), "http" | "https"),
        "oracle RPC node must use http:// or https://"
    );
    ensure!(
        parsed.host_str().is_some(),
        "oracle RPC node URL must include a host"
    );
    ensure!(
        parsed.username().is_empty() && parsed.password().is_none(),
        "oracle RPC node URL must not embed credentials"
    );
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/types/node_peers.rs"]
mod tests;
