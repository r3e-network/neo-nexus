//! Whether a duty can actually be launched, not merely whether a client has it.
//!
//! `role_availability` describes what a **client** can do. It said Neo X
//! supports Consensus — which is true of geth and neox-reth, both of which ship
//! dBFT block production — and `/roles` let an operator apply it. Launch then
//! refused every possible way: with no key, because a signing duty requires one;
//! with a local wallet, because "NeoX key material cannot consume a Neo N3 NEP-6
//! signer profile"; with a local signer or the remote service, because "only
//! neo-cli consensus is supported". No `--validator` or `--miner` flag is
//! emitted anywhere either.
//!
//! So the matrix offered a duty that could not be reached from any path in this
//! product. Worse, `role_availability` is consulted by **nothing on the launch
//! path** — the module claims it is — so an unsupported duty like Oracle on
//! neo-rs was silently accepted and simply never took effect.
//!
//! This is the second gate: which duties this build can carry all the way to a
//! running process. It lives beside the availability matrix so the two are read
//! together, and the launch path's own signer checks defer to it rather than
//! restating it.

use crate::types::NodeType;

use super::model::NodeRole;

/// Why a duty a client supports still cannot be launched here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchSupport {
    /// NeoNexus can configure this duty and start the node performing it.
    Launchable,
    /// The client can do it; this product cannot set it up.
    NotImplemented(&'static str),
}

impl LaunchSupport {
    pub fn is_launchable(self) -> bool {
        matches!(self, Self::Launchable)
    }

    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::Launchable => None,
            Self::NotImplemented(reason) => Some(reason),
        }
    }
}

/// Whether this build can launch `node_type` performing `role`.
///
/// Non-signing duties are configuration only: a plugin or a service section in
/// the generated config, which every client path can write. The gap is entirely
/// in the signing duties, where a key has to reach a client in a form that
/// client accepts.
pub fn launch_support(node_type: NodeType, role: NodeRole) -> LaunchSupport {
    if !role.requires_signer() {
        return LaunchSupport::Launchable;
    }
    match node_type {
        // neo-go takes a wallet path and a password in each service section, so
        // every signing duty it supports is reachable.
        NodeType::NeoGo => LaunchSupport::Launchable,
        // neo-cli opens one wallet for all of its signing services.
        NodeType::NeoCli => LaunchSupport::Launchable,
        NodeType::NeoRs if matches!(role, NodeRole::Consensus | NodeRole::StateValidator) => {
            LaunchSupport::Launchable
        }
        NodeType::NeoRs => LaunchSupport::NotImplemented(
            "neo-rs Oracle needs an authenticated RPC server and Oracle peers. Use neo-go or neo-cli for managed Oracle duties.",
        ),
        NodeType::NeoXGeth | NodeType::NeoXReth => LaunchSupport::NotImplemented(
            "Neo X validator mode needs a secp256k1 key and DKG configuration. NeoNexus can verify public dBFT seals but cannot provision this validator. Use the client’s validator tooling.",
        ),
    }
}

/// Validate the installed client and the RPC policy before offering a signing role.
pub fn node_launch_support(node: &crate::types::NodeConfig, role: NodeRole) -> LaunchSupport {
    let support = launch_support(node.node_type, role);
    if node.node_type != NodeType::NeoRs || !role.requires_signer() || !support.is_launchable() {
        return support;
    }
    if !matches!(node.runtime_version.as_str(), "0.24.0" | "v0.24.0") {
        return LaunchSupport::NotImplemented(
            "请先绑定带 RocksDB 的 neo-rs 0.24.0 安装包。旧版本的原生钱包隔离行为不同。",
        );
    }
    if node.rpc_port != 0 || node.ws_port.is_some() {
        return LaunchSupport::NotImplemented(
            "请先停止节点并执行「关闭节点 RPC」关闭 RPC 与 WebSocket，再为 neo-rs 配置签名职责。",
        );
    }
    // A loopback seed permits local testing and a local, separately managed relay.
    let local_seed = matches!(node.args.as_slice(),[flag,value] if flag=="--seed" && value.parse::<std::net::SocketAddr>().is_ok_and(|a|a.ip().is_loopback() && a.port()>0));
    if !node.args.is_empty() && !local_seed {
        return LaunchSupport::NotImplemented(
            "neo-rs 签名节点使用托管配置。请移除自定义参数，仅允许单个本机 --seed 地址。",
        );
    }
    if node.network == crate::types::Network::Private && !local_seed {
        return LaunchSupport::NotImplemented(
            "请为 neo-rs 私网签名节点指定本机 --seed 地址，避免使用客户端默认的种子节点。",
        );
    }
    support
}

#[cfg(test)]
#[path = "../../../tests/unit/roles/launchable/tests.rs"]
mod tests;
