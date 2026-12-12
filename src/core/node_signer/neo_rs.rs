use crate::{
    config::ConfigExporter,
    launch::{LaunchPlan, LaunchPlanner},
    repository::Repository,
    runtime::{RuntimeInstallation, RuntimePackageManager, RuntimePlatform},
    signing::LocalWalletSigner,
    types::{node_workspace_path, NodeConfig},
};
use anyhow::{ensure, Context, Result};
use std::{path::Path, process::Command, sync::Arc};
use zeroize::Zeroizing;

/// Never part of the generic process spec, command preview, or serialized config.
#[derive(Clone)]
pub struct NeoRsUnlock {
    pub(super) public_key: String,
    pub(super) account: String,
    path: Arc<tempfile::TempPath>,
    password: Zeroizing<String>,
}

impl PartialEq for NeoRsUnlock {
    fn eq(&self, other: &Self) -> bool {
        self.public_key == other.public_key
            && self.account == other.account
            && Arc::ptr_eq(&self.path, &other.path)
    }
}
impl Eq for NeoRsUnlock {}

impl NeoRsUnlock {
    /// Both proposal and execution identify the same installed package.
    pub(crate) fn installation(
        repo: &Repository,
        node: &NodeConfig,
    ) -> Result<RuntimeInstallation> {
        let mut matches = repo.list_runtime_installations()?.into_iter().filter(|p| {
            p.node_type == node.node_type
                && p.version == node.runtime_version
                && p.binary_path == node.binary_path
                && p.platform == RuntimePlatform::current()
        });
        let installed = matches
            .next()
            .context("请先安装并绑定本机的 neo-rs 0.24.0 运行包。")?;
        ensure!(
            matches.all(|other| other.sha256 == installed.sha256 && other.bytes == installed.bytes),
            "同一运行文件有不同的安装摘要，请先核对并重新绑定。"
        );
        ensure!(
            installed.binary_path.is_absolute(),
            "neo-rs 签名节点需要绝对路径。"
        );
        Ok(installed)
    }

    pub(super) fn prepare(
        repo: &Repository,
        node: &NodeConfig,
        signer: &LocalWalletSigner,
    ) -> Result<Self> {
        let installed = Self::installation(repo, node)?;
        RuntimePackageManager::verify_installation(&installed)?;
        crate::runtime_smoke::check_neo_rs_signer(&installed.binary_path)?;
        let identity = signer.key_info();
        let (path, password) = signer.isolated_node_wallet()?;
        Ok(Self {
            public_key: identity.public_key,
            account: identity.script_hash,
            path: Arc::new(path),
            password,
        })
    }

    pub(crate) fn validate_plan(
        &self,
        repo: &Repository,
        node: &NodeConfig,
        plan: &LaunchPlan,
        config: Option<&Path>,
    ) -> Result<()> {
        let root = repo
            .db_path()
            .parent()
            .context("Missing workspace")?
            .join("nodes");
        let dir = node_workspace_path(&root, &node.id)?;
        let path = ConfigExporter::managed_target_path(&dir, node);
        ensure!(
            config == Some(path.as_path()) && plan == &LaunchPlanner::plan(node, &path, &dir),
            "neo-rs 签名节点必须使用当前工作区的托管配置与启动参数。"
        );
        Ok(())
    }

    pub(crate) fn configure(&self, command: &mut Command) {
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("NEO_")
            {
                command.env_remove(name);
            }
        }
        command
            .env("RUST_LOG", "info")
            .env("NO_COLOR", "1")
            .env("NEO_WALLET", self.path.as_os_str())
            .env("NEO_WALLET_PASSWORD", self.password.as_str());
    }
}
