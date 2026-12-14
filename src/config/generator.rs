mod neo_cli;
mod neo_go;
mod neo_rs;
mod neox;
mod render;

use crate::types::{NodeConfig, NodeType};

use super::format::RuntimeConfigProfile;

pub use neo_cli::PluginSidecar;
pub struct ConfigGenerator;

/// What NeoNexus actually asks a client to bind for its P2P listener.
///
/// Only two generators write a bind address at all: neo-go writes
/// `P2P.Addresses`, and Neo X Geth writes a `listen_addr` of `:port`.
/// neo-cli, neo-rs and neox-rs carry a port and leave the bind to the client's
/// own default, so a page that says "NeoNexus asks it to bind 0.0.0.0" would be
/// claiming something the workspace never wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum P2pBind {
    /// NeoNexus writes a loopback address.
    Loopback,
    /// NeoNexus writes an address that listens on every interface.
    AllInterfaces,
    /// NeoNexus writes only the port; the bind is the client's own default.
    ClientDefault,
}

/// The P2P bind this node's managed config asks for.
pub fn requested_p2p_bind(node: &NodeConfig, profile: Option<&RuntimeConfigProfile>) -> P2pBind {
    match node.node_type {
        NodeType::NeoGo if neo_go::p2p_loopback(node, profile) => P2pBind::Loopback,
        NodeType::NeoGo | NodeType::NeoXGeth => P2pBind::AllInterfaces,
        NodeType::NeoCli | NodeType::NeoRs | NodeType::NeoXReth => P2pBind::ClientDefault,
    }
}
