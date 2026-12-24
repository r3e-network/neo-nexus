//! What the generator needs to know about a node beyond its definition.
//!
//! A node's *duty* decides which service sections its configuration carries,
//! and its wallet decides whether those services can be switched on. Neither
//! lives on `NodeConfig`: the duty and the wallet assignment are recorded
//! against the node in the repository, and the wallet password is an operator
//! secret supplied per export. They travel together here so a generator
//! signature does not grow a parameter every time a duty needs one more fact.

use std::path::PathBuf;

use crate::{
    roles::NodeRole,
    types::{NodePeer, NodePeerKind},
};

/// How a neo-cli consensus process obtains signatures. This is runtime
/// configuration, not a fallback chain: exactly one variant is selected for a
/// signing node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsensusSigner {
    /// The node unlocks its bound NEP-6 wallet and DBFT follows that wallet.
    LocalWallet,
    /// DBFT resolves this exact `ISigner` name, backed by the official
    /// SignClient gRPC plugin.
    SignClient {
        name: String,
        endpoint: String,
        public_key: String,
        network_magic: u32,
    },
}

/// The wallet a signing service unlocks at startup.
#[derive(Clone, PartialEq, Eq)]
pub struct ServiceWallet {
    /// Path to the NEP-6 wallet file, from the profile assigned to the node.
    pub path: String,
    /// The password, supplied for this export only.
    ///
    /// **Never persisted.** Both clients read it in plaintext from the config
    /// file, and NeoNexus's own wallet validation fails any wallet carrying a
    /// plaintext secret — keeping a password in the workspace database would
    /// contradict the boundary the app enforces on everyone else. Without it
    /// the service is written with its path and left disabled, so the operator
    /// fills in one field rather than learning the schema.
    pub password: Option<String>,
}

impl std::fmt::Debug for ServiceWallet {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServiceWallet")
            .field("path", &self.path)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl ServiceWallet {
    /// A wallet known by path alone: enough to configure a service, not enough
    /// to start it.
    pub fn at(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            password: None,
        }
    }

    pub fn unlocked_with(mut self, password: impl Into<String>) -> Self {
        self.password = Some(password.into());
        self
    }

    /// Whether the service can actually start. A path without a password
    /// configures the service but cannot unlock it.
    pub fn can_unlock(&self) -> bool {
        self.password
            .as_ref()
            .is_some_and(|value| !value.is_empty())
    }
}

/// Extra inputs for a config render. The default — no duty, no wallet — renders
/// exactly what NeoNexus rendered before duties existed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GenerationContext {
    pub lab_profile: Option<super::RuntimeConfigProfile>,
    pub role: Option<NodeRole>,
    pub wallet: Option<ServiceWallet>,
    pub consensus_signer: Option<ConsensusSigner>,
    /// Public P-256 key and account script hash for the native neo-rs signer.
    pub neo_rs_identity: Option<(String, String)>,
    /// Absolute path to the node's workspace directory, when the caller has it.
    ///
    /// Adapters that write files beside the node — a metrics exporter's config,
    /// a plugin manifest — need a directory to write into, and `NodeConfig`
    /// deliberately carries no path of its own: the workspace root is chosen by
    /// whoever opened it. A caller that only renders text can leave this unset.
    pub node_dir: Option<PathBuf>,
    /// Operator-configured peers and oracle endpoints stored for this node.
    pub peers: Vec<NodePeer>,
}

impl GenerationContext {
    pub fn for_role(role: NodeRole) -> Self {
        Self {
            lab_profile: None,
            role: Some(role),
            wallet: None,
            consensus_signer: None,
            neo_rs_identity: None,
            node_dir: None,
            peers: Vec::new(),
        }
    }

    /// Attach the node's workspace directory so file-writing adapters can use it.
    pub fn with_node_dir(mut self, node_dir: impl Into<PathBuf>) -> Self {
        self.node_dir = Some(node_dir.into());
        self
    }

    /// Attach operator-configured peers and oracle endpoints for this node.
    pub fn with_peers(mut self, peers: Vec<NodePeer>) -> Self {
        self.peers = peers;
        self
    }

    /// Addresses of configured peers matching one kind, in stored order.
    pub fn peers_of(&self, kind: NodePeerKind) -> Vec<String> {
        self.peers
            .iter()
            .filter(|peer| peer.kind == kind)
            .map(|peer| peer.address.clone())
            .collect()
    }

    /// Neo CLI OracleService RPC endpoints configured for this node.
    pub fn oracle_nodes(&self) -> Vec<String> {
        self.peers_of(NodePeerKind::Oracle)
    }

    /// Neo N3 seed peers configured for this node.
    pub fn seed_nodes(&self) -> Vec<String> {
        self.peers_of(NodePeerKind::Seed)
    }

    /// Merge base peers with extra operator-configured peers without duplicates.
    pub(in crate::config) fn merge_unique(
        mut base: Vec<String>,
        extra: Vec<String>,
    ) -> Vec<String> {
        for peer in extra {
            if !base
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&peer))
            {
                base.push(peer);
            }
        }
        base
    }

    pub fn with_wallet(mut self, wallet: ServiceWallet) -> Self {
        self.wallet = Some(wallet);
        self.consensus_signer = Some(ConsensusSigner::LocalWallet);
        self
    }

    pub fn with_sign_client(
        mut self,
        name: impl Into<String>,
        endpoint: impl Into<String>,
        public_key: impl Into<String>,
        network_magic: u32,
    ) -> Self {
        self.consensus_signer = Some(ConsensusSigner::SignClient {
            name: name.into(),
            endpoint: endpoint.into(),
            public_key: public_key.into(),
            network_magic,
        });
        self
    }
}

impl GenerationContext {
    /// One local provider, one key and only the state-root purpose. dBFT
    /// uses its own durable consensus controller in neo-node 0.24.
    pub(in crate::config) fn state_signer(&self) -> Option<serde_json::Value> {
        if self.role != Some(NodeRole::StateValidator) {
            return None;
        }
        let (public_key, account) = self.neo_rs_identity.as_ref()?;
        let purposes = ["state_root"];
        let encodings = ["neo-n3-sign-data-v1"];
        let algorithms = ["ecdsa-p256-sha256"];
        Some(serde_json::json!({
            "enabled":true,"state_path":"./signing-state","policy_version":"node-signing-v1",
            "request_timeout_ms":5000,"max_fee_units":1000,
            "quota_limit_units":1000,"quota_window_ms":60000,
            "required_purposes":purposes,"required_canonical_encodings":encodings,
            "required_algorithms":algorithms,"required_security_level":"software",
            "providers":[{
                "id":"local-nep6","type":"nep6","enabled":true,"default":true,
                "security_level":"software","purposes":purposes,
                "canonical_encodings":encodings,"algorithms":algorithms,
                "keys":[{"key_id":"wallet-default","version":1,"public_key_hex":public_key,
                    "account":account,"purposes":purposes}]
            }]
        }))
    }
}
