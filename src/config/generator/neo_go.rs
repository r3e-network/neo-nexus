mod build;
mod model;
mod services;

use anyhow::{Context, Result};

use crate::types::NodeConfig;

use super::{
    super::format::{GenerationContext, RuntimeConfigProfile},
    ConfigGenerator,
};

/// Whether this node's P2P listener is written as loopback.
///
/// Only a private lab whose seeds are all on this host qualifies: a peer
/// outside the host could never dial a loopback address, so every other node
/// keeps the all-interfaces bind. The page that states the bind asks this
/// rather than keeping a second copy of the rule.
pub(crate) fn p2p_loopback(node: &NodeConfig, profile: Option<&RuntimeConfigProfile>) -> bool {
    node.network == crate::types::Network::Private
        && profile.is_some_and(|p| {
            (!p.seed_nodes.is_empty() || (p.validators_count == 1 && p.consensus_enabled))
                && p.seed_nodes.iter().all(|s| s.starts_with("127.0.0.1:"))
        })
}

impl ConfigGenerator {
    pub fn neo_go_yaml(node: &NodeConfig) -> Result<String> {
        Self::neo_go_yaml_with_profile(node, None)
    }

    pub fn neo_go_yaml_with_profile(
        node: &NodeConfig,
        profile: Option<&RuntimeConfigProfile>,
    ) -> Result<String> {
        Self::neo_go_yaml_with_context(node, profile, &GenerationContext::default())
    }

    pub fn neo_go_yaml_with_context(
        node: &NodeConfig,
        profile: Option<&RuntimeConfigProfile>,
        context: &GenerationContext,
    ) -> Result<String> {
        let config = build::neo_go_config(node, profile, context)?;
        serde_yaml::to_string(&config).context("failed to render neo-go YAML")
    }
}
