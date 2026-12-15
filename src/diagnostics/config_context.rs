//! Where diagnostics get the configuration a launch would actually write.
//!
//! Every configuration finding in this module compares a rendered file against
//! what the workspace would generate. Rendering from the node definition alone
//! produces a *different file* from the one a launch writes, so the comparison
//! is against a node that does not exist: a private lab validator was reported
//! with the default network magic, an empty seed list and an empty committee
//! while the file on disk carried its own magic and its own committee, and a
//! signer-bound node was validated as a plain relaying one.
//!
//! The resolver is the same read-only one drift detection and the export use,
//! so a finding on the readiness page describes the file a launch writes.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::{
    config::{ConfigExporter, GenerationContext},
    repository::Repository,
    signing::SignerRegistry,
    types::{node_workspace_path, NodeConfig},
};

/// Resolves the generation context a launch would write a node's managed
/// configuration with.
///
/// There is no variant that renders without a workspace: a caller that cannot
/// reach the repository has nothing to say about a node's duty, lab identity or
/// signer, and a finding built on that silence would be a guess presented as a
/// measurement.
#[derive(Clone, Copy)]
pub struct ConfigContextSource<'a> {
    repository: &'a Repository,
    registry: Option<&'a SignerRegistry>,
    roles: Option<&'a BTreeMap<String, crate::roles::NodeRole>>,
    labs: Option<&'a HashMap<String, u32>>,
}

impl<'a> ConfigContextSource<'a> {
    pub fn new(repository: &'a Repository, registry: Option<&'a SignerRegistry>) -> Self {
        Self {
            repository,
            registry,
            roles: None,
            labs: None,
        }
    }

    /// Build the source with the fleet duty and lab-membership maps already
    /// loaded, so diagnostics do not re-query both for every node.
    pub fn with_fleet_context(
        repository: &'a Repository,
        registry: Option<&'a SignerRegistry>,
        roles: &'a BTreeMap<String, crate::roles::NodeRole>,
        labs: &'a HashMap<String, u32>,
    ) -> Self {
        Self {
            repository,
            registry,
            roles: Some(roles),
            labs: Some(labs),
        }
    }

    /// The managed configuration path this workspace writes for the node.
    ///
    /// Callers that already hold the path pass it to [`Self::resolve`] instead;
    /// this is the fleet view, which only knows the workspace. The lab guard
    /// refuses any other target, so a wrong path is an error rather than a
    /// quietly different file.
    fn managed_config_path(&self, node: &NodeConfig) -> Result<PathBuf> {
        let root = self
            .repository
            .db_path()
            .parent()
            .context("the workspace database has no parent directory")?
            .join("nodes");
        let dir = node_workspace_path(&root, &node.id)?;
        Ok(ConfigExporter::managed_target_path(&dir, node))
    }

    /// The context for `config_path`, or the managed path when none is given.
    pub(super) fn resolve(
        &self,
        node: &NodeConfig,
        config_path: Option<&Path>,
    ) -> Result<GenerationContext> {
        let path = match config_path {
            Some(path) => path.to_path_buf(),
            None => self.managed_config_path(node)?,
        };
        let role = match self.roles {
            Some(roles) => roles.get(&node.id).copied(),
            None => self.repository.load_node_role(&node.id)?,
        };
        let in_lab = match self.labs {
            Some(labs) => labs.contains_key(&node.id),
            None => self.repository.lab_profile(&node.id)?.is_some(),
        };
        crate::core::node_signer::expected_config_context_with_parts(
            self.repository,
            self.registry,
            node,
            &path,
            role,
            in_lab,
        )
    }
}
