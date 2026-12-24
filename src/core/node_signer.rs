//! Node-bound signer dispatch.
//!
//! A node stores one complete [`SignerKeyRef`]. Dispatch always uses that
//! backend-qualified key and never consults the registry's default route. This
//! Native-node integration is resolved here as well, before config is written
//! or an old process is stopped. The three signer kinds remain distinct and a
//! failed choice never falls through to another profile.

mod neo_rs;
pub use neo_rs::NeoRsUnlock;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::{
    catalog::{PluginId, PluginState},
    config::{network_magic, GenerationContext, ServiceWallet},
    events::NewRuntimeEvent,
    preflight::resolve_command_path,
    repository::Repository,
    roles::NodeRole,
    signer_client::{
        Eip191FulfillmentRequest, Eip191FulfillmentSignature, KeyPublic, Outcome, RawSignRequest,
        RawSignature, SignRequest, Signature,
    },
    signing::{ConfiguredSignerBackend, SignerBackendKind, SignerKeyRef, SignerRegistry},
    types::{NodeConfig, NodeType},
};

/// Stable name registered by the official neo-cli SignClient plugin and used
/// by DBFT startup.
pub const NODE_SIGN_CLIENT_NAME: &str = "SignClient";
pub const SIGNER_BOOTSTRAP_PLUGIN: &str = "NeoNexus.SignerBootstrap";
pub const REMOTE_SIGNER_NEO_CLI_VERSION: &str = "3.9.2";

/// The one signer implementation selected for a node launch. There is no
/// fallback variant and no ordered list.
#[derive(Clone, PartialEq, Eq)]
pub enum NodeSignerRuntime {
    NeoRs(NeoRsUnlock),
    LocalWallet {
        wallet: ServiceWallet,
        public_key: String,
        network_magic: u32,
    },
    SignClient {
        backend_kind: SignerBackendKind,
        endpoint: String,
        public_key: String,
        network_magic: u32,
    },
}

impl std::fmt::Debug for NodeSignerRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NeoRs(_) => formatter.write_str("NeoRs(<protected>)"),
            Self::LocalWallet {
                wallet,
                public_key,
                network_magic,
            } => formatter
                .debug_struct("LocalWallet")
                .field("wallet", wallet)
                .field("public_key", public_key)
                .field("network_magic", network_magic)
                .finish(),
            Self::SignClient {
                backend_kind,
                endpoint,
                public_key,
                network_magic,
            } => formatter
                .debug_struct("SignClient")
                .field("backend_kind", backend_kind)
                .field("endpoint", endpoint)
                .field("public_key", public_key)
                .field("network_magic", network_magic)
                .finish(),
        }
    }
}

/// Complete signer decision made before launch has side effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSignerLaunch {
    binding: Option<SignerKeyRef>,
    role: Option<NodeRole>,
    runtime: Option<NodeSignerRuntime>,
}

impl NodeSignerLaunch {
    pub fn inert(role: Option<NodeRole>) -> Self {
        Self {
            binding: None,
            role,
            runtime: None,
        }
    }

    /// Recheck the prepared duty after claiming Starting. Neither the role
    /// nor the key can be rebound while this launch owns that lease.
    pub(crate) fn validate_claim(&self, repository: &Repository, node: &NodeConfig) -> Result<()> {
        anyhow::ensure!(
            repository.load_node_role(&node.id)? == self.role,
            "Duty changed during launch. Review the node again"
        );
        if let Some(binding) = &self.binding {
            anyhow::ensure!(
                repository.load_node_signer_key(&node.id)?.as_ref() == Some(binding),
                "Signer changed during launch. Review the node again"
            );
        }
        Ok(())
    }

    pub fn role(&self) -> Option<NodeRole> {
        self.role
    }

    pub fn runtime(&self) -> Option<&NodeSignerRuntime> {
        self.runtime.as_ref()
    }

    pub(crate) fn neo_rs_unlock(&self) -> Option<&NeoRsUnlock> {
        match &self.runtime {
            Some(NodeSignerRuntime::NeoRs(unlock)) => Some(unlock),
            _ => None,
        }
    }

    pub fn generation_context(&self) -> GenerationContext {
        let context = self
            .role
            .map_or_else(GenerationContext::default, GenerationContext::for_role);
        match &self.runtime {
            Some(NodeSignerRuntime::NeoRs(unlock)) => GenerationContext {
                neo_rs_identity: Some((unlock.public_key.clone(), unlock.account.clone())),
                ..context
            },
            Some(NodeSignerRuntime::LocalWallet { wallet, .. }) => {
                context.with_wallet(wallet.clone())
            }
            Some(NodeSignerRuntime::SignClient {
                endpoint,
                public_key,
                network_magic,
                ..
            }) => context.with_sign_client(
                NODE_SIGN_CLIENT_NAME,
                endpoint,
                public_key,
                *network_magic,
            ),
            None => context,
        }
    }
}

/// Load the node's exact signer route and enforce it for duties that sign.
pub fn node_signer_key(repository: &Repository, node: &NodeConfig) -> Result<Option<SignerKeyRef>> {
    let key = repository.load_node_signer_key(&node.id)?;
    let role = repository.load_node_role(&node.id)?;
    if let Some(role) = role.filter(|role| role.requires_signer()) {
        if key.is_none() {
            anyhow::bail!(
                "{} has signing duty {} but no signer backend and key are bound",
                node.name,
                role.label()
            );
        }
    }
    Ok(key)
}

/// Whether this node's configuration needs a signer registry at all.
///
/// A lab node resolves its wallet from its own directory and a read-only duty
/// never signs, so neither has any use for one. Loading a registry these nodes
/// do not need turns a healthy workspace into an error whenever the environment
/// carries none.
pub fn node_needs_signer_registry(repository: &Repository, node: &NodeConfig) -> Result<bool> {
    Ok(repository
        .load_node_role(&node.id)?
        .is_some_and(|role| role.requires_signer())
        && repository.lab_profile(&node.id)?.is_none()
        && repository.load_node_signer_key(&node.id)?.is_some())
}

/// The registry a set of nodes needs, loaded only when at least one needs one.
///
/// Every read-only caller that renders what a launch would write - drift,
/// export, diagnostics - needs the same answer, and answering it in one place
/// is what keeps those surfaces from disagreeing about which nodes sign.
pub fn signer_registry_for_any<'a>(
    repository: &Repository,
    nodes: impl IntoIterator<Item = &'a NodeConfig>,
) -> Result<Option<SignerRegistry>> {
    let mut needs = false;
    for node in nodes {
        needs |= node_needs_signer_registry(repository, node)?;
    }
    if !needs {
        return Ok(None);
    }
    SignerRegistry::from_process_environment()
        .map(Some)
        .context("failed to load the signer registry for this node")
}

/// Resolve and validate the exact node signer before launch. Only signing
/// duties activate a bound profile; read-only duties never unlock a wallet or
/// contact custody merely because a dormant binding exists.
pub fn prepare_node_signer_launch(
    repository: &Repository,
    registry: Option<&SignerRegistry>,
    node: &NodeConfig,
    plugins: &[PluginState],
    working_dir: &Path,
) -> Result<NodeSignerLaunch> {
    let role = repository.load_node_role(&node.id)?;
    if let Some(assigned_role) = role {
        let availability = crate::roles::role_availability(node.node_type, assigned_role);
        if !availability.is_supported() {
            anyhow::bail!(
                "{} cannot perform {}: {}",
                node.node_type,
                assigned_role.label(),
                availability.reason().unwrap_or("duty is unavailable")
            );
        }
    }
    if let Some(profile) = repository.lab_profile(&node.id)? {
        anyhow::ensure!(
            node.node_type == crate::types::NodeType::NeoGo
                && node.network == crate::types::Network::Private
                && node.args.is_empty()
                && repository.load_node_signer_key(&node.id)?.is_none()
                && repository.load_node_wallet(&node.id)?.is_none()
                && role.is_some_and(|r| r.requires_signer() == profile.consensus_enabled)
                && (role == Some(NodeRole::Consensus)) == profile.consensus_enabled,
            "private lab identity or configuration changed"
        );
        if !profile.consensus_enabled {
            return Ok(NodeSignerLaunch::inert(role));
        }
        let (wallet, public_key, network_magic) = repository.lab_wallet(node, working_dir)?;
        return Ok(NodeSignerLaunch {
            binding: None,
            role,
            runtime: Some(NodeSignerRuntime::LocalWallet {
                wallet,
                public_key,
                network_magic,
            }),
        });
    }
    let key = node_signer_key(repository, node)?;
    let Some(role) = role.filter(|role| role.requires_signer()) else {
        return Ok(NodeSignerLaunch::inert(role));
    };
    let key = key.context("the signing duty has no signer backend and key binding")?;

    if let Some(peer) = repository.active_signer_peer(&node.id, &key)? {
        anyhow::bail!(
            "double-signing hazard: signer {}/{} is already leased to active node {}",
            key.backend_id,
            key.key_id,
            peer
        );
    }

    let registry = registry.context(
        "this signing node requires its configured signer registry; no fallback is available",
    )?;
    let backend = registry.backend(&key.backend_id).with_context(|| {
        format!(
            "node {} is bound to unavailable signer backend {}",
            node.name, key.backend_id
        )
    })?;

    ensure_role_plugin(node, role, plugins)?;
    let runtime = match backend {
        ConfiguredSignerBackend::LocalWallet { signer, .. } => {
            ensure_local_wallet_runtime(node, role)?;
            let identity = signer.key_info();
            ensure_bound_key(&key, &identity.key_id, "local wallet")?;
            ensure_neo_n3_identity(
                node,
                identity.chain_family.as_deref(),
                identity.network_magic,
                &identity.network,
            )?;
            let network_magic = identity
                .network_magic
                .context("the validated local wallet has no Neo N3 network magic")?;
            if node.node_type == NodeType::NeoCli {
                ensure_neo_cli_runtime_root(node, working_dir, &[role_plugin_name(role)?])?;
            }
            if node.node_type == NodeType::NeoRs {
                NodeSignerRuntime::NeoRs(NeoRsUnlock::prepare(repository, node, signer)?)
            } else {
                NodeSignerRuntime::LocalWallet {
                    wallet: signer.native_service_wallet()?,
                    public_key: identity.public_key,
                    network_magic,
                }
            }
        }
        ConfiguredSignerBackend::LocalSigner { config, .. } => {
            ensure_sign_client_runtime(node, role)?;
            ensure_bound_key(&key, config.public_key(), "local signer")?;
            ensure_network_magic(node, config.network_magic())?;
            ensure_neo_cli_runtime_root(
                node,
                working_dir,
                &["DBFTPlugin", "SignClient", SIGNER_BOOTSTRAP_PLUGIN],
            )?;
            NodeSignerRuntime::SignClient {
                backend_kind: SignerBackendKind::LocalSigner,
                endpoint: config.endpoint().to_string(),
                public_key: config.public_key().to_string(),
                network_magic: config.network_magic(),
            }
        }
        ConfiguredSignerBackend::NeoOsService { .. } => {
            ensure_sign_client_runtime(node, role)?;
            let bridge = backend.neo_os_node_signer_config().with_context(|| {
                format!(
                    "NeoOS signer profile {} has no node-facing gRPC bridge; configure endpoint, public_key, and network_magic",
                    backend.profile().id
                )
            })?;
            ensure_network_magic(node, bridge.network_magic())?;
            let identity = registry
                .key_info(&key)?
                .into_parts()
                .map_err(|refusal| anyhow::anyhow!(refusal.summary()))?;
            ensure_neo_n3_identity(
                node,
                identity.chain_family.as_deref(),
                identity.network_magic,
                &identity.network,
            )?;
            if !identity.signing_enabled {
                anyhow::bail!("NeoOS signer key {} is disabled", key.key_id);
            }
            if !identity
                .public_key
                .eq_ignore_ascii_case(bridge.public_key())
            {
                anyhow::bail!(
                    "NeoOS bridge public key {} does not match bound key {} public key {}",
                    bridge.public_key(),
                    key.key_id,
                    identity.public_key
                );
            }
            ensure_neo_cli_runtime_root(
                node,
                working_dir,
                &["DBFTPlugin", "SignClient", SIGNER_BOOTSTRAP_PLUGIN],
            )?;
            NodeSignerRuntime::SignClient {
                backend_kind: SignerBackendKind::NeoOsService,
                endpoint: bridge.endpoint().to_string(),
                public_key: bridge.public_key().to_string(),
                network_magic: bridge.network_magic(),
            }
        }
    };
    Ok(NodeSignerLaunch {
        binding: Some(key),
        role: Some(role),
        runtime: Some(runtime),
    })
}

/// The generation context a launch writes this node's managed config with.
///
/// Drift detection, reconciliation and the configuration preview all compare
/// against the file a launch would produce, so they need the same signer values
/// the launch path puts in it. They used to build a role-only context, which
/// made every signer-bound node look drifted and let "Put it back" rewrite the
/// file with its signing sections disabled and no wallet — and then report the
/// file it had just written as matching.
///
/// This resolves those values without the launch-only gates (lease, plugin
/// state, runtime layout, smoke test) and without spawning a process or
/// contacting a remote signer, so a read-only comparison stays read-only. It
/// fails rather than guessing: a signing duty with no binding, an unavailable
/// backend or a key that does not match the binding is an error the caller
/// shows, never a wallet-less configuration.
pub fn expected_config_context(
    repository: &Repository,
    registry: Option<&SignerRegistry>,
    node: &NodeConfig,
    config_path: &Path,
) -> Result<GenerationContext> {
    let role = repository.load_node_role(&node.id)?;
    let in_lab = repository.lab_profile(&node.id)?.is_some();
    expected_config_context_with_parts(repository, registry, node, config_path, role, in_lab)
}

/// The same expectation when the caller already loaded the node duty and lab
/// membership, so a fleet pass does not query both per node.
pub fn expected_config_context_with_parts(
    repository: &Repository,
    registry: Option<&SignerRegistry>,
    node: &NodeConfig,
    config_path: &Path,
    role: Option<NodeRole>,
    in_lab: bool,
) -> Result<GenerationContext> {
    let mut context = role.map_or_else(GenerationContext::default, GenerationContext::for_role);
    if let Some(parent) = config_path.parent() {
        context = context.with_node_dir(parent);
    }
    let peers = repository.load_node_peers(&node.id)?;
    context = context.with_peers(peers);
    if in_lab {
        return repository.lab_context(node, context, config_path);
    }
    let Some(role) = role.filter(|role| role.requires_signer()) else {
        return Ok(context);
    };
    signer_config_context(repository, registry, node, role, context)
}

/// The same expectation for a file written outside the managed node directory:
/// the workspace configuration export.
///
/// Repository::lab_context refuses any target but the managed one, so the
/// export resolves the lab identity and wallet directly. Without this the
/// export rendered a lab node as a plain private node - default magic, no
/// seeds, no committee - which is a different network from the one it runs in.
pub fn export_config_context(
    repository: &Repository,
    registry: Option<&SignerRegistry>,
    node: &NodeConfig,
    config_path: &Path,
) -> Result<GenerationContext> {
    let (context, role) = base_config_context(repository, node, config_path)?;
    if repository.lab_profile(&node.id)?.is_some() {
        return repository.lab_export_context(node, context);
    }
    let Some(role) = role.filter(|role| role.requires_signer()) else {
        return Ok(context);
    };
    signer_config_context(repository, registry, node, role, context)
}

fn base_config_context(
    repository: &Repository,
    node: &NodeConfig,
    config_path: &Path,
) -> Result<(GenerationContext, Option<NodeRole>)> {
    let role = repository.load_node_role(&node.id)?;
    let peers = repository.load_node_peers(&node.id)?;
    let mut context = role.map_or_else(GenerationContext::default, GenerationContext::for_role);
    if let Some(parent) = config_path.parent() {
        context = context.with_node_dir(parent);
    }
    context = context.with_peers(peers);
    Ok((context, role))
}

fn signer_config_context(
    repository: &Repository,
    registry: Option<&SignerRegistry>,
    node: &NodeConfig,
    role: NodeRole,
    context: GenerationContext,
) -> Result<GenerationContext> {
    let key = node_signer_key(repository, node)?
        .context("the signing duty has no signer backend and key binding")?;
    let registry = registry.context(
        "this signing node requires its configured signer registry; no fallback is available",
    )?;
    let backend = registry.backend(&key.backend_id).with_context(|| {
        format!(
            "node {} is bound to unavailable signer backend {}",
            node.name, key.backend_id
        )
    })?;
    Ok(match backend {
        ConfiguredSignerBackend::LocalWallet { signer, .. } => {
            ensure_local_wallet_runtime(node, role)?;
            let identity = signer.key_info();
            ensure_bound_key(&key, &identity.key_id, "local wallet")?;
            ensure_neo_n3_identity(
                node,
                identity.chain_family.as_deref(),
                identity.network_magic,
                &identity.network,
            )?;
            if node.node_type == NodeType::NeoRs {
                GenerationContext {
                    neo_rs_identity: Some((identity.public_key, identity.script_hash)),
                    ..context
                }
            } else {
                context.with_wallet(signer.native_service_wallet()?)
            }
        }
        ConfiguredSignerBackend::LocalSigner { config, .. } => {
            ensure_sign_client_runtime(node, role)?;
            ensure_bound_key(&key, config.public_key(), "local signer")?;
            ensure_network_magic(node, config.network_magic())?;
            context.with_sign_client(
                NODE_SIGN_CLIENT_NAME,
                config.endpoint(),
                config.public_key(),
                config.network_magic(),
            )
        }
        ConfiguredSignerBackend::NeoOsService { .. } => {
            ensure_sign_client_runtime(node, role)?;
            let bridge = backend.neo_os_node_signer_config().with_context(|| {
                format!(
                    "NeoOS signer profile {} has no node-facing gRPC bridge; configure endpoint, public_key, and network_magic",
                    backend.profile().id
                )
            })?;
            ensure_network_magic(node, bridge.network_magic())?;
            context.with_sign_client(
                NODE_SIGN_CLIENT_NAME,
                bridge.endpoint(),
                bridge.public_key(),
                bridge.network_magic(),
            )
        }
    })
}

fn ensure_local_wallet_runtime(node: &NodeConfig, role: NodeRole) -> Result<()> {
    // One table, consulted here and by the duty picker, so a duty the picker
    // offers is one this path can reach. The picker used to claim Neo X
    // Consensus was supported while every branch below refused it.
    if let Some(reason) = crate::roles::node_launch_support(node, role).reason() {
        anyhow::bail!(
            "{} cannot perform {} in NeoNexus: {reason}",
            node.node_type,
            role.label()
        );
    }
    match node.node_type {
        NodeType::NeoCli
            if matches!(
                role,
                NodeRole::Consensus | NodeRole::Oracle | NodeRole::StateValidator
            ) =>
        {
            Ok(())
        }
        NodeType::NeoGo => Ok(()),
        NodeType::NeoCli => anyhow::bail!(
            "neo-cli cannot perform {} with a local wallet in NeoNexus",
            role.label()
        ),
        NodeType::NeoRs => Ok(()),
        NodeType::NeoXGeth | NodeType::NeoXReth => anyhow::bail!(
            "{} uses NeoX key material and cannot consume a Neo N3 NEP-6 signer profile",
            node.node_type
        ),
    }
}

fn ensure_sign_client_runtime(node: &NodeConfig, role: NodeRole) -> Result<()> {
    if node.node_type != NodeType::NeoCli || role != NodeRole::Consensus {
        anyhow::bail!(
            "{} {} cannot consume the Neo SecureSign gRPC protocol; only neo-cli consensus is supported",
            node.node_type,
            role.label()
        );
    }
    if node.runtime_version.trim().trim_start_matches('v') != REMOTE_SIGNER_NEO_CLI_VERSION {
        anyhow::bail!(
            "remote signer consensus is ABI-locked to neo-cli {}; node {} declares {}",
            REMOTE_SIGNER_NEO_CLI_VERSION,
            node.name,
            node.runtime_version
        );
    }
    Ok(())
}

fn ensure_bound_key(key: &SignerKeyRef, actual: &str, label: &str) -> Result<()> {
    if key.key_id != actual.trim() {
        anyhow::bail!(
            "node binding names key {}, but {label} owns {}",
            key.key_id,
            actual.trim()
        );
    }
    Ok(())
}

pub(super) fn ensure_neo_n3_identity(
    node: &NodeConfig,
    chain_family: Option<&str>,
    magic: Option<u32>,
    network: &str,
) -> Result<()> {
    if chain_family.is_some_and(|family| family != "neo-n3") {
        anyhow::bail!("the selected signer key belongs to {chain_family:?}, not Neo N3");
    }
    let magic = magic.context("the selected signer key has no network magic")?;
    ensure_network_magic(node, magic)?;
    if network.trim() != node.network.to_string() {
        anyhow::bail!(
            "signer key network {} does not match node network {}",
            network.trim(),
            node.network
        );
    }
    Ok(())
}

fn ensure_network_magic(node: &NodeConfig, actual: u32) -> Result<()> {
    let expected = network_magic(node.network);
    if actual != expected {
        anyhow::bail!(
            "signer network magic {actual} does not match {} node magic {expected}",
            node.network
        );
    }
    Ok(())
}

fn ensure_role_plugin(node: &NodeConfig, role: NodeRole, plugins: &[PluginState]) -> Result<()> {
    if node.node_type != NodeType::NeoCli {
        return Ok(());
    }
    let id = match role {
        NodeRole::Consensus => PluginId::DBFTPlugin,
        NodeRole::Oracle => PluginId::OracleService,
        NodeRole::StateValidator => PluginId::StateService,
        _ => return Ok(()),
    };
    if plugins
        .iter()
        .any(|plugin| plugin.plugin_id == id && plugin.enabled)
    {
        Ok(())
    } else {
        anyhow::bail!("{} duty requires enabled {} plugin state", role.label(), id)
    }
}

fn role_plugin_name(role: NodeRole) -> Result<&'static str> {
    match role {
        NodeRole::Consensus => Ok("DBFTPlugin"),
        NodeRole::Oracle => Ok("OracleService"),
        NodeRole::StateValidator => Ok("StateService"),
        _ => anyhow::bail!("{} has no neo-cli signer plugin", role.label()),
    }
}

/// Read-only readiness check verifying whether a `neo-cli` node assigned a
/// signing duty has its runtime binary and required plugin assembly placed in
/// its working directory rather than a shared `runtimes/` directory.
pub fn check_neo_cli_signing_runtime_root(
    node: &NodeConfig,
    role: Option<NodeRole>,
    working_dir: &Path,
) -> Option<String> {
    if node.node_type != NodeType::NeoCli {
        return None;
    }
    let role = role.filter(|role| role.requires_signer())?;
    let plugin = match role_plugin_name(role) {
        Ok(plugin) => plugin,
        Err(error) => return Some(error.to_string()),
    };
    // Missing binary is already reported by binary_checks.
    let path = resolve_command_path(&node.binary_path)?;
    let binary = match std::fs::canonicalize(&path) {
        Ok(binary) => binary,
        Err(error) => {
            return Some(format!(
                "neo-cli runtime {} could not be resolved ({error})",
                path.display()
            ))
        }
    };
    let Some(runtime_root) = binary.parent() else {
        return Some("neo-cli runtime has no parent directory".to_string());
    };
    let resolved_working_dir = match std::fs::canonicalize(working_dir) {
        Ok(directory) => directory,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => working_dir.to_path_buf(),
        Err(error) => {
            return Some(format!(
                "node working directory {} could not be resolved ({error})",
                working_dir.display()
            ))
        }
    };
    if !same_path(runtime_root, &resolved_working_dir) {
        return Some(format!(
            "neo-cli {} duty loads plugins beside its binary, but this node writes isolated plugin config under {}; place a per-node neo-cli runtime in that directory or update the node binary path (current binary root: {})",
            role.label(),
            working_dir.display(),
            runtime_root.display()
        ));
    }
    let assembly = runtime_root
        .join("Plugins")
        .join(plugin)
        .join(format!("{plugin}.dll"));
    plugin_assembly_problem(&assembly, std::fs::symlink_metadata(&assembly))
}

/// What is wrong with a required neo-cli plugin assembly, if anything.
///
/// Absence is the only stat failure that says the assembly is not installed; a
/// permission refusal or malformed path is reported as an inspection failure
/// with its reason, so an operator does not reinstall a file already there.
fn plugin_assembly_problem(
    assembly: &Path,
    metadata: std::io::Result<std::fs::Metadata>,
) -> Option<String> {
    match metadata {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => None,
        Ok(_) => Some(format!(
            "required neo-cli plugin assembly {} must be a regular non-symlink file",
            assembly.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(format!(
            "required neo-cli plugin assembly {} is not installed",
            assembly.display()
        )),
        Err(error) => Some(format!(
            "required neo-cli plugin assembly {} could not be inspected ({error})",
            assembly.display()
        )),
    }
}

fn ensure_neo_cli_runtime_root(
    node: &NodeConfig,
    working_dir: &Path,
    plugins: &[&str],
) -> Result<()> {
    let binary = resolve_command_path(&node.binary_path).with_context(|| {
        format!(
            "neo-cli runtime {} could not be resolved",
            node.binary_path.display()
        )
    })?;
    let binary = std::fs::canonicalize(&binary)
        .with_context(|| format!("failed to resolve neo-cli runtime {}", binary.display()))?;
    let runtime_root = binary
        .parent()
        .context("neo-cli runtime has no parent directory")?;
    let working_dir = std::fs::canonicalize(working_dir).with_context(|| {
        format!(
            "failed to resolve node working directory {}",
            working_dir.display()
        )
    })?;
    if !same_path(runtime_root, &working_dir) {
        anyhow::bail!(
            "neo-cli loads plugins beside its binary, but this node writes isolated plugin config under {}; place a complete per-node neo-cli runtime in that directory (current binary root: {})",
            working_dir.display(),
            runtime_root.display()
        );
    }
    for plugin in plugins {
        let assembly = runtime_root
            .join("Plugins")
            .join(plugin)
            .join(format!("{plugin}.dll"));
        if let Some(problem) =
            plugin_assembly_problem(&assembly, std::fs::symlink_metadata(&assembly))
        {
            anyhow::bail!("{problem}");
        }
    }
    Ok(())
}

/// Whether a node duty has a neo-cli signer plugin that can live in a
/// per-node runtime tree.
pub fn supports_per_node_runtime(role: Option<NodeRole>) -> bool {
    role.filter(|role| role.requires_signer())
        .and_then(|role| role_plugin_name(role).ok())
        .is_some()
}

/// A per-node neo-cli runtime tree, inspected before anything is copied.
///
/// A neo-cli signing node loads its plugin assemblies from beside its binary,
/// while NeoNexus writes that node's isolated plugin configuration under the
/// node working directory. Copying the runtime tree into that directory is the
/// console's answer to the refusal; this plan names every file it would create
/// and refuses conflicts instead of overwriting a node's own files.
#[derive(Debug, Clone)]
pub struct NeoCliRuntimeRootPlan {
    source_root: PathBuf,
    working_dir: PathBuf,
    target_binary: PathBuf,
    plugin: &'static str,
    files: Vec<PlannedRuntimeFile>,
    directories_to_create: Vec<PathBuf>,
    pub copies: usize,
    pub identical: usize,
    pub preserved: usize,
    pub copy_bytes: u64,
}

#[derive(Debug, Clone)]
struct PlannedRuntimeFile {
    relative: PathBuf,
    source: PathBuf,
    destination: PathBuf,
    bytes: u64,
    action: RuntimeFileAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RuntimeFileAction {
    Copy,
    Identical,
    Preserve,
}

/// The files and directories a prepared runtime tree created.
#[derive(Debug, Clone)]
pub struct NeoCliRuntimeRootReceipt {
    pub target_binary: PathBuf,
    pub copied_files: usize,
    pub copied_bytes: u64,
    pub reused_files: usize,
    pub preserved_files: usize,
    created_files: Vec<PathBuf>,
    created_dirs: Vec<PathBuf>,
}

impl NeoCliRuntimeRootReceipt {
    /// Remove only what this preparation created. Existing files and
    /// directories in the node working directory are left alone.
    pub fn rollback(&self) {
        for file in self.created_files.iter().rev() {
            let _ = std::fs::remove_file(file);
        }
        for directory in self.created_dirs.iter().rev() {
            let _ = std::fs::remove_dir(directory);
        }
    }
}

impl NeoCliRuntimeRootPlan {
    pub fn source_root(&self) -> &Path {
        &self.source_root
    }

    pub fn working_dir(&self) -> &Path {
        &self.working_dir
    }

    pub fn target_binary(&self) -> &Path {
        &self.target_binary
    }

    pub fn plugin(&self) -> &'static str {
        self.plugin
    }

    /// Inspect the runtime beside this node's binary and the destination
    /// directory without changing either.
    pub fn inspect(node: &NodeConfig, role: Option<NodeRole>, working_dir: &Path) -> Result<Self> {
        anyhow::ensure!(
            node.node_type == NodeType::NeoCli,
            "only a neo-cli node can use a per-node runtime tree"
        );
        let role = role.filter(|role| role.requires_signer()).context(
            "this node has no signing duty that loads neo-cli plugins beside its binary",
        )?;
        let plugin = role_plugin_name(role)?;
        let resolved = resolve_command_path(&node.binary_path).with_context(|| {
            format!(
                "neo-cli runtime {} could not be resolved",
                node.binary_path.display()
            )
        })?;
        let binary = std::fs::canonicalize(&resolved)
            .with_context(|| format!("failed to resolve neo-cli runtime {}", resolved.display()))?;
        let binary_name = binary
            .file_name()
            .context("neo-cli runtime has no file name")?;
        let source_root = binary
            .parent()
            .context("neo-cli runtime has no parent directory")?;
        match std::fs::symlink_metadata(working_dir) {
            Ok(meta) if meta.file_type().is_symlink() => {
                anyhow::bail!(
                    "node working directory {} is a symbolic link; refusing to copy a runtime through it",
                    working_dir.display()
                );
            }
            Ok(meta) if !meta.is_dir() => {
                anyhow::bail!(
                    "node working directory {} exists and is not a directory",
                    working_dir.display()
                );
            }
            Ok(_) => {
                let resolved_working_dir =
                    std::fs::canonicalize(working_dir).with_context(|| {
                        format!(
                            "failed to resolve node working directory {}",
                            working_dir.display()
                        )
                    })?;
                if same_path(source_root, &resolved_working_dir) {
                    anyhow::bail!(
                        "node {} already loads plugins beside its binary in {}; no per-node copy is needed",
                        node.name,
                        working_dir.display()
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                anyhow::bail!(
                    "node working directory {} could not be inspected ({error})",
                    working_dir.display()
                );
            }
        }
        let mut files = Vec::new();
        let mut directories = Vec::new();
        collect_runtime_tree(source_root, Path::new(""), &mut files, &mut directories)?;
        let required = PathBuf::from("Plugins")
            .join(plugin)
            .join(format!("{plugin}.dll"));
        anyhow::ensure!(
            files
                .iter()
                .any(|file| file.relative.as_path() == required.as_path()),
            "the runtime root {} has no {plugin} plugin assembly at {}; place a complete neo-cli runtime there before preparing the per-node copy",
            source_root.display(),
            required.display()
        );
        let mut directories_to_create = Vec::new();
        for relative in &directories {
            let destination = working_dir.join(relative);
            match std::fs::symlink_metadata(&destination) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    anyhow::bail!(
                        "destination {} is a symbolic link; refusing to copy through it",
                        destination.display()
                    );
                }
                Ok(meta) if !meta.is_dir() => {
                    anyhow::bail!(
                        "destination {} exists and is not a directory; the runtime tree needs a directory there",
                        destination.display()
                    );
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    directories_to_create.push(destination);
                }
                Err(error) => {
                    anyhow::bail!(
                        "destination {} could not be inspected ({error})",
                        destination.display()
                    );
                }
            }
        }
        let binary_name_path = Path::new(binary_name);
        let mut copies = 0usize;
        let mut identical = 0usize;
        let mut preserved = 0usize;
        let mut copy_bytes = 0u64;
        for file in &mut files {
            let destination = working_dir.join(&file.relative);
            match std::fs::symlink_metadata(&destination) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    anyhow::bail!(
                        "destination {} is a symbolic link; refusing to copy through it",
                        destination.display()
                    );
                }
                Ok(meta) if meta.is_dir() => {
                    anyhow::bail!(
                        "destination {} is a directory where the runtime tree needs the file {}",
                        destination.display(),
                        file.relative.display()
                    );
                }
                Ok(meta) if meta.is_file() => {
                    if meta.len() == file.bytes && files_identical(&file.source, &destination)? {
                        file.action = RuntimeFileAction::Identical;
                        identical += 1;
                    } else if runtime_artifact(&file.relative, binary_name_path) {
                        anyhow::bail!(
                            "destination {} already exists with different contents; move it aside before preparing the per-node runtime so two runtime versions are not mixed",
                            destination.display()
                        );
                    } else {
                        file.action = RuntimeFileAction::Preserve;
                        preserved += 1;
                    }
                }
                Ok(_) => {
                    anyhow::bail!(
                        "destination {} is not a regular file",
                        destination.display()
                    );
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    file.action = RuntimeFileAction::Copy;
                    copies += 1;
                    copy_bytes = copy_bytes
                        .checked_add(file.bytes)
                        .context("runtime copy size overflowed")?;
                }
                Err(error) => {
                    anyhow::bail!(
                        "destination {} could not be inspected ({error})",
                        destination.display()
                    );
                }
            }
            file.destination = destination;
        }
        Ok(Self {
            source_root: source_root.to_path_buf(),
            working_dir: working_dir.to_path_buf(),
            target_binary: working_dir.join(binary_name),
            plugin,
            files,
            directories_to_create,
            copies,
            identical,
            preserved,
            copy_bytes,
        })
    }

    /// Copy the files this plan marked for copying, creating the destination
    /// tree. On failure everything this call created is removed again.
    pub fn apply(&self) -> Result<NeoCliRuntimeRootReceipt> {
        let mut created_files: Vec<PathBuf> = Vec::new();
        let mut created_dirs: Vec<PathBuf> = Vec::new();
        let outcome = (|| -> Result<(usize, u64)> {
            match std::fs::symlink_metadata(&self.working_dir) {
                Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                    anyhow::bail!(
                        "node working directory {} changed while the runtime was being prepared",
                        self.working_dir.display()
                    );
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir_all(&self.working_dir).with_context(|| {
                        format!(
                            "failed to create node working directory {}",
                            self.working_dir.display()
                        )
                    })?;
                }
                Err(error) => {
                    return Err(error).with_context(|| {
                        format!(
                            "node working directory {} could not be inspected",
                            self.working_dir.display()
                        )
                    });
                }
            }
            for directory in &self.directories_to_create {
                match std::fs::create_dir(directory) {
                    Ok(()) => created_dirs.push(directory.clone()),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        let metadata = std::fs::symlink_metadata(directory).with_context(|| {
                            format!("destination {} could not be inspected", directory.display())
                        })?;
                        anyhow::ensure!(
                            metadata.is_dir() && !metadata.file_type().is_symlink(),
                            "destination {} changed while the runtime was being prepared",
                            directory.display()
                        );
                    }
                    Err(error) => {
                        return Err(error).with_context(|| {
                            format!("failed to create runtime directory {}", directory.display())
                        });
                    }
                }
            }
            let mut copied = 0usize;
            let mut copied_bytes = 0u64;
            for file in &self.files {
                if file.action != RuntimeFileAction::Copy {
                    continue;
                }
                let mut source = std::fs::File::open(&file.source).with_context(|| {
                    format!("failed to open runtime file {}", file.source.display())
                })?;
                let mut target = match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&file.destination)
                {
                    Ok(target) => target,
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        anyhow::bail!(
                            "destination {} appeared while the runtime was being copied; move it aside and try again",
                            file.destination.display()
                        );
                    }
                    Err(error) => {
                        return Err(error).with_context(|| {
                            format!("failed to create {}", file.destination.display())
                        });
                    }
                };
                created_files.push(file.destination.clone());
                let written = std::io::copy(&mut source, &mut target).with_context(|| {
                    format!(
                        "failed to copy {} to {}",
                        file.source.display(),
                        file.destination.display()
                    )
                })?;
                anyhow::ensure!(
                    written == file.bytes,
                    "runtime file {} changed while it was being copied",
                    file.source.display()
                );
                drop(target);
                let permissions = std::fs::metadata(&file.source)
                    .with_context(|| format!("failed to inspect {}", file.source.display()))?
                    .permissions();
                std::fs::set_permissions(&file.destination, permissions).with_context(|| {
                    format!(
                        "failed to preserve permissions on {}",
                        file.destination.display()
                    )
                })?;
                copied += 1;
                copied_bytes = copied_bytes
                    .checked_add(written)
                    .context("runtime copy size overflowed")?;
            }
            Ok((copied, copied_bytes))
        })();
        match outcome {
            Ok((copied_files, copied_bytes)) => Ok(NeoCliRuntimeRootReceipt {
                target_binary: self.target_binary.clone(),
                copied_files,
                copied_bytes,
                reused_files: self.identical,
                preserved_files: self.preserved,
                created_files,
                created_dirs,
            }),
            Err(error) => {
                for file in created_files.iter().rev() {
                    let _ = std::fs::remove_file(file);
                }
                for directory in created_dirs.iter().rev() {
                    let _ = std::fs::remove_dir(directory);
                }
                Err(error)
            }
        }
    }
}

fn collect_runtime_tree(
    root: &Path,
    relative: &Path,
    files: &mut Vec<PlannedRuntimeFile>,
    directories: &mut Vec<PathBuf>,
) -> Result<()> {
    let directory = root.join(relative);
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&directory)
        .with_context(|| format!("failed to read runtime directory {}", directory.display()))?
    {
        entries.push(entry.with_context(|| {
            format!(
                "failed to read a runtime entry under {}",
                directory.display()
            )
        })?);
    }
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let child_relative = relative.join(entry.file_name());
        let source = root.join(&child_relative);
        let metadata = std::fs::symlink_metadata(&source).with_context(|| {
            format!("runtime entry {} could not be inspected", source.display())
        })?;
        let kind = metadata.file_type();
        if kind.is_symlink() {
            anyhow::bail!(
                "the runtime tree contains a symbolic link at {}; refusing to copy a linked runtime tree",
                source.display()
            );
        }
        if kind.is_dir() {
            directories.push(child_relative.clone());
            collect_runtime_tree(root, &child_relative, files, directories)?;
        } else if kind.is_file() {
            files.push(PlannedRuntimeFile {
                relative: child_relative,
                source,
                destination: PathBuf::new(),
                bytes: metadata.len(),
                action: RuntimeFileAction::Copy,
            });
        } else {
            anyhow::bail!(
                "the runtime tree contains a non-file entry at {}",
                source.display()
            );
        }
    }
    Ok(())
}

fn runtime_artifact(relative: &Path, binary_name: &Path) -> bool {
    if relative == binary_name {
        return true;
    }
    let name = relative
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if name.ends_with(".deps.json") || name.ends_with(".runtimeconfig.json") {
        return true;
    }
    relative
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "dll" | "exe" | "so" | "dylib"
            )
        })
}

fn files_identical(left: &Path, right: &Path) -> Result<bool> {
    let left_meta =
        std::fs::metadata(left).with_context(|| format!("failed to inspect {}", left.display()))?;
    let right_meta = std::fs::metadata(right)
        .with_context(|| format!("failed to inspect {}", right.display()))?;
    if left_meta.len() != right_meta.len() {
        return Ok(false);
    }
    let mut left_file =
        std::fs::File::open(left).with_context(|| format!("failed to open {}", left.display()))?;
    let mut right_file = std::fs::File::open(right)
        .with_context(|| format!("failed to open {}", right.display()))?;
    let mut left_buffer = [0u8; 64 * 1024];
    let mut right_buffer = [0u8; 64 * 1024];
    loop {
        let read = read_up_to(&mut left_file, &mut left_buffer)?;
        if read == 0 {
            return Ok(read_up_to(&mut right_file, &mut right_buffer)? == 0);
        }
        let other = read_up_to(&mut right_file, &mut right_buffer)?;
        if other != read || left_buffer[..read] != right_buffer[..other] {
            return Ok(false);
        }
    }
}

fn read_up_to(file: &mut std::fs::File, buffer: &mut [u8]) -> Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match std::io::Read::read(file, &mut buffer[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error).context("failed to compare runtime files"),
        }
    }
    Ok(filled)
}

#[cfg(windows)]
fn same_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

#[cfg(not(windows))]
fn same_path(left: &Path, right: &Path) -> bool {
    left == right
}

/// Resolve a node binding against the currently configured registry.
///
/// A missing profile is an error, never a reason to use a process-wide default
/// or another healthy backend.
pub fn resolve_node_signer<'a>(
    repository: &'a Repository,
    registry: &'a SignerRegistry,
    node: &NodeConfig,
) -> Result<Option<NodeSignerRoute<'a>>> {
    if repository.lab_profile(&node.id)?.is_some() {
        return Ok(None);
    }
    let Some(key) = node_signer_key(repository, node)? else {
        return Ok(None);
    };
    registry.backend(&key.backend_id).with_context(|| {
        format!(
            "node {} is bound to unavailable signer backend {}",
            node.name, key.backend_id
        )
    })?;
    Ok(Some(NodeSignerRoute {
        registry,
        key,
        repository,
        node_id: node.id.clone(),
        node_name: node.name.clone(),
    }))
}

/// The only application-level signer dispatch handle for a node.
#[derive(Debug)]
pub struct NodeSignerRoute<'a> {
    node_id: String,
    node_name: String,
    registry: &'a SignerRegistry,
    key: SignerKeyRef,
    repository: &'a Repository,
}

impl<'a> NodeSignerRoute<'a> {
    pub fn key(&self) -> &SignerKeyRef {
        &self.key
    }

    pub fn backend(&self) -> Result<&'a ConfiguredSignerBackend> {
        self.registry.backend(&self.key.backend_id)
    }

    fn record_signing_usage<T>(&self, operation: &str, result: &Outcome<T>) -> Option<String> {
        let decision = if result.is_allowed() {
            "allowed"
        } else {
            "refused"
        };
        match self.repository.record_event(NewRuntimeEvent {
            node_id: Some(self.node_id.clone()),
            node_name: Some(self.node_name.clone()),
            kind: crate::events::EventKind::NeoWalletProfileUsed,
            severity: if result.is_allowed() {
                crate::events::EventSeverity::Info
            } else {
                crate::events::EventSeverity::Warning
            },
            message: format!(
                "{operation} {decision} by signer {}/{}",
                self.key.backend_id, self.key.key_id
            ),
        }) {
            Ok(_) => None,
            Err(error) => {
                log::warn!("signer usage event was not journalled: {error}");
                Some(format!(
                    "the signer usage entry ({operation} {decision}) could not be recorded: {error}"
                ))
            }
        }
    }

    pub fn sign_transaction(
        &self,
        request: &SignRequest,
    ) -> Result<(Outcome<Signature>, Option<String>)> {
        let result = self.registry.sign_transaction(&self.key, request)?;
        let note = self.record_signing_usage("transaction signing", &result);
        Ok((result, note))
    }

    pub fn sign_consensus(
        &self,
        request: &SignRequest,
    ) -> Result<(Outcome<Signature>, Option<String>)> {
        let result = self.registry.sign_consensus(&self.key, request)?;
        let note = self.record_signing_usage("consensus signing", &result);
        Ok((result, note))
    }

    pub fn sign_raw(
        &self,
        request: &RawSignRequest,
    ) -> Result<(Outcome<RawSignature>, Option<String>)> {
        let result = self.registry.sign_raw(&self.key, request)?;
        let note = self.record_signing_usage("raw signing", &result);
        Ok((result, note))
    }

    pub fn sign_eip191_fulfillment(
        &self,
        request: &Eip191FulfillmentRequest,
    ) -> Result<(Outcome<Eip191FulfillmentSignature>, Option<String>)> {
        let result = self.registry.sign_eip191_fulfillment(&self.key, request)?;
        let note = self.record_signing_usage("EIP-191 fulfillment", &result);
        Ok((result, note))
    }

    pub fn key_info(&self) -> Result<Outcome<KeyPublic>> {
        self.registry.key_info(&self.key)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/core/node_signer/tests.rs"]
mod tests;
