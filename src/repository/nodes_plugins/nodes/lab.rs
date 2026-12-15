//! Private labs persist only public topology and encrypted-wallet digests.
use super::*;
use crate::{
    config::{RuntimeConfigProfile, ServiceWallet},
    port_planner::plan_available_node_ports,
    roles::{NodeRole, PrivateNetworkPlanner, PrivateNetworkTemplate},
    runtime::RuntimePackageManager,
    types::node_workspace_path,
};
use anyhow::ensure;
use std::{collections::HashMap, io::Write};
use zeroize::Zeroizing;

type LabRoster = HashMap<String, (u32, usize, Option<String>)>;

fn lab_template_key(magic: u32) -> String {
    format!("private_lab.template.{magic:08x}")
}

impl Repository {
    pub(crate) fn lab_roster(&self) -> Result<LabRoster> {
        let db = self.connection()?;
        let mut query = db.prepare(
            "SELECT node_id,magic,position,profile,wallet_digest IS NOT NULL FROM lab_members",
        )?;
        let mut rows = query.query([])?;
        let mut members = HashMap::new();
        while let Some(row) = rows.next()? {
            let magic: u32 = row.get(1)?;
            let pos: usize = row.get(2)?;
            let profile: RuntimeConfigProfile = serde_json::from_str(&row.get::<_, String>(3)?)?;
            let count = usize::from(profile.validators_count);
            ensure!(
                magic == profile.network_magic
                    && count > 0
                    && count == profile.committee_public_keys.len(),
                "Invalid lab roster"
            );
            let key = if profile.consensus_enabled && row.get::<_, bool>(4)? {
                Some(
                    profile
                        .committee_public_keys
                        .get(pos)
                        .context("Invalid lab validator position")?
                        .to_ascii_lowercase(),
                )
            } else {
                None
            };
            members.insert(row.get(0)?, (magic, count, key));
        }
        Ok(members)
    }

    pub(crate) fn lab_validator_key(&self, id: &str) -> Result<Option<String>> {
        let key:Option<(String,usize)>=self.connection()?.query_row(
            "SELECT profile,position FROM lab_members WHERE node_id=?1 AND wallet_digest IS NOT NULL",[id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((raw, pos)) = key else {
            return Ok(None);
        };
        let profile: RuntimeConfigProfile = serde_json::from_str(&raw)?;
        Ok(Some(
            profile
                .committee_public_keys
                .get(pos)
                .context("invalid validator position")?
                .clone(),
        ))
    }

    pub(crate) fn lab_expected_peers(&self) -> Result<HashMap<String, u32>> {
        let db = self.connection()?;
        let mut query = db.prepare("SELECT node_id,profile FROM lab_members")?;
        let mut rows = query.query([])?;
        let mut peers = HashMap::new();
        while let Some(row) = rows.next()? {
            let profile: RuntimeConfigProfile = serde_json::from_str(&row.get::<_, String>(1)?)?;
            peers.insert(
                row.get(0)?,
                u32::from(
                    profile
                        .validators_count
                        .saturating_sub(u8::from(profile.consensus_enabled)),
                ),
            );
        }
        Ok(peers)
    }

    pub(crate) fn lab_groups(&self) -> Result<HashMap<String, u32>> {
        let db = self.connection()?;
        Self::lab_groups_on(&db)
    }

    pub(in crate::repository) fn lab_groups_on(
        connection: &Connection,
    ) -> Result<HashMap<String, u32>> {
        let mut query = connection.prepare("SELECT node_id,magic FROM lab_members")?;
        let groups = query
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(groups)
    }

    pub(crate) fn lab_context(
        &self,
        node: &NodeConfig,
        mut context: crate::config::GenerationContext,
        target: &Path,
    ) -> Result<crate::config::GenerationContext> {
        if node.network != Network::Private || node.node_type != NodeType::NeoGo {
            return Ok(context);
        }
        if let Some(profile) = self.lab_profile(&node.id)? {
            let dir = node_workspace_path(
                self.db_path()
                    .parent()
                    .context("missing workspace root")?
                    .join("nodes"),
                &node.id,
            )?;
            ensure!(
                target == crate::config::ConfigExporter::managed_target_path(&dir, node),
                "Lab configuration is restricted to the managed node directory"
            );
            if profile.consensus_enabled {
                let (wallet, _, _) = self.lab_wallet(node, &dir)?;
                context = context.with_wallet(wallet);
            }
            context.lab_profile = Some(profile);
        }
        Ok(context)
    }

    /// The same lab identity and wallet, for a file written outside the managed
    /// node directory - the workspace configuration export.
    ///
    /// lab_context refuses any other target on purpose, so the export cannot
    /// reuse it. Without this the export rendered a lab node as a plain private
    /// node: default magic, no seeds, no committee, no wallet.
    pub(crate) fn lab_export_context(
        &self,
        node: &NodeConfig,
        mut context: crate::config::GenerationContext,
    ) -> Result<crate::config::GenerationContext> {
        if node.network != Network::Private || node.node_type != NodeType::NeoGo {
            return Ok(context);
        }
        if let Some(profile) = self.lab_profile(&node.id)? {
            if profile.consensus_enabled {
                let dir = node_workspace_path(
                    self.db_path()
                        .parent()
                        .context("missing workspace root")?
                        .join("nodes"),
                    &node.id,
                )?;
                let (wallet, _, _) = self.lab_wallet(node, &dir)?;
                context = context.with_wallet(wallet);
            }
            context.lab_profile = Some(profile);
        }
        Ok(context)
    }

    pub(crate) fn lab_profile(&self, id: &str) -> Result<Option<RuntimeConfigProfile>> {
        let profile: Option<String> = self
            .connection()?
            .query_row(
                "SELECT profile FROM lab_members WHERE node_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(profile.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    pub fn lab_template(&self, magic: u32) -> Result<Option<PrivateNetworkTemplate>> {
        let connection = self.connection()?;
        let raw = load_setting(&connection, &lab_template_key(magic))?;
        Ok(raw.as_deref().and_then(PrivateNetworkTemplate::from_id))
    }

    pub(crate) fn lab_members_for_export(
        &self,
        magic: u32,
    ) -> Result<Vec<(NodeConfig, RuntimeConfigProfile, bool)>> {
        let connection = self.connection()?;
        let mut query = connection.prepare(
            "SELECT node_id,profile,wallet_digest IS NOT NULL FROM lab_members WHERE magic=?1 ORDER BY position",
        )?;
        let rows = query
            .query_map([magic], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, bool>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let nodes = self.list_nodes()?;
        let mut members = Vec::with_capacity(rows.len());
        for (node_id, raw_profile, has_wallet) in rows {
            let profile: RuntimeConfigProfile = serde_json::from_str(&raw_profile)?;
            let node = nodes
                .iter()
                .find(|node| node.id == node_id)
                .cloned()
                .with_context(|| format!("private lab member {node_id} is no longer registered"))?;
            members.push((node, profile, has_wallet));
        }
        Ok(members)
    }

    pub(crate) fn lab_wallet(
        &self,
        node: &NodeConfig,
        dir: &Path,
    ) -> Result<(ServiceWallet, String, u32)> {
        let (position, magic, digest, profile): (usize, u32, String, String) =
            self.connection()?.query_row(
                "SELECT position,magic,wallet_digest,profile FROM lab_members WHERE node_id=?1",
                [&node.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )?;
        let profile: RuntimeConfigProfile = serde_json::from_str(&profile)?;
        ensure!(
            profile.network_magic == magic && profile.consensus_enabled,
            "invalid lab validator assignment"
        );
        let key = profile
            .committee_public_keys
            .get(position)
            .context("unknown lab validator")?
            .clone();
        let path = dir.join("lab-wallet.json");
        let wallet = crate::secret_file::read_secret(&path, 8192, "lab wallet")?;
        ensure!(
            crate::wallet::crypto::sha256_hex(&wallet) == digest,
            "lab validator wallet changed"
        );
        let password =
            crate::secret_file::read_secret(&dir.join("lab-password"), 128, "lab password")?;
        ensure!(
            password.len() == 64 && password.iter().all(u8::is_ascii_hexdigit),
            "invalid lab password file"
        );
        Ok((
            ServiceWallet {
                path: path.to_str().context("non-UTF8 wallet path")?.to_owned(),
                password: Some(std::str::from_utf8(&password)?.to_owned()),
            },
            key,
            magic,
        ))
    }

    /// Add an observer with its own empty store. Copy only public genesis
    /// settings, and resolve all validator seeds inside the insertion transaction.
    pub(crate) fn add_lab_replica(
        &self,
        magic: u32,
        runtime: &RuntimeInstallation,
    ) -> Result<NodeConfig> {
        ensure!(
            runtime.node_type == NodeType::NeoGo,
            "Select a neo-go installation"
        );
        RuntimePackageManager::verify_installation(runtime)?;
        let ports = plan_available_node_ports(&self.list_nodes()?, None, 30332, false)?;
        let replica = new_node_config(NewNode {
            name: format!("lab-{magic:08x}-replica-{}", ports.rpc_port),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: runtime.binary_path.clone(),
            args: vec![],
            runtime_version: runtime.version.clone(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: ports.rpc_port,
            p2p_port: ports.p2p_port,
            ws_port: None,
        })?;
        let nodes = self.insert_nodes(vec![(replica, Vec::new())], |tx, _, node| {
            let profile = super::replica::observer_for_lab(tx, magic)?;
            super::replica::configure(tx, node, Some(&profile))
        })?;
        nodes
            .into_iter()
            .next()
            .context("Failed to register an observer")
    }

    pub fn create_private_lab(
        &self,
        root: &Path,
        template: PrivateNetworkTemplate,
        runtime: &RuntimeInstallation,
    ) -> Result<Vec<NodeConfig>> {
        self.create_private_lab_recorded(root, template, runtime)
            .map(|(nodes, _)| nodes)
    }

    /// Like [`Self::create_private_lab`], and answers the warning when the
    /// `private-network-materialized` event could not be journalled, so a
    /// caller that talks to an operator can append it to the answer.
    pub fn create_private_lab_journalled(
        &self,
        root: &Path,
        template: PrivateNetworkTemplate,
        runtime: &RuntimeInstallation,
    ) -> Result<(Vec<NodeConfig>, Option<String>)> {
        self.create_private_lab_recorded(root, template, runtime)
    }

    fn create_private_lab_recorded(
        &self,
        root: &Path,
        template: PrivateNetworkTemplate,
        runtime: &RuntimeInstallation,
    ) -> Result<(Vec<NodeConfig>, Option<String>)> {
        ensure!(
            runtime.node_type == NodeType::NeoGo,
            "a neo-go installation is required"
        );
        RuntimePackageManager::verify_installation(runtime)?;
        let magic = rand::random::<u32>() | 0x8000_0000;
        let plan = PrivateNetworkPlanner::plan(template, NodeType::NeoGo);
        let mut reserved = self.list_nodes()?;
        let mut batch = Vec::new();
        let mut seeds = Vec::new();
        let mut keys = Vec::new();
        let mut digests = Vec::new();
        let mut pending = PendingFiles::default();
        for entry in &plan.nodes {
            let ports = plan_available_node_ports(&reserved, None, entry.rpc_port, false)?;
            let node = new_node_config(NewNode {
                name: format!("lab-{magic:08x}-{}", entry.name),
                node_type: NodeType::NeoGo,
                network: Network::Private,
                binary_path: runtime.binary_path.clone(),
                args: Vec::new(),
                runtime_version: runtime.version.clone(),
                storage_engine: StorageEngine::LevelDb,
                rpc_port: ports.rpc_port,
                p2p_port: ports.p2p_port,
                ws_port: None,
            })?;
            if entry.role == NodeRole::Consensus {
                let dir = node_workspace_path(root, &node.id)?;
                fs::create_dir_all(root)?;
                fs::create_dir(&dir)?;
                pending.dirs.push(dir.clone());
                let pass = Zeroizing::new(format!(
                    "{}{}",
                    Uuid::new_v4().simple(),
                    Uuid::new_v4().simple()
                ));
                let (public, wallet) = crate::signing::new_lab_wallet(&pass)?;
                pending.write(dir.join("lab-wallet.json"), &wallet)?;
                pending.write(dir.join("lab-password"), pass.as_bytes())?;
                keys.push(public);
                digests.push(crate::wallet::crypto::sha256_hex(&wallet));
                seeds.push(format!("127.0.0.1:{}", node.p2p_port));
            }
            reserved.push(node.clone());
            batch.push((node, vec![]));
        }
        let nodes = self.insert_nodes(batch, |tx, index, node| {
            super::create::check_planned_ports(tx, node)?;
            if index == 0 {
                save_setting(tx, &lab_template_key(magic), template.id())?;
            }
            let role = plan.nodes[index].role;
            Self::set_node_role_tx(tx, &node.id, Some(role))?;
            let local = format!("127.0.0.1:{}", node.p2p_port);
            let profile = RuntimeConfigProfile {
                network_magic: magic,
                seed_nodes: seeds
                    .iter()
                    .filter(|seed| **seed != local)
                    .cloned()
                    .collect(),
                committee_public_keys: keys.clone(),
                validators_count: keys.len() as u8,
                consensus_enabled: role == NodeRole::Consensus,
            };
            tx.execute(
                "INSERT INTO lab_members(node_id,magic,position,profile,wallet_digest)
                 VALUES (?1,?2,?3,?4,?5)",
                params![
                    node.id,
                    magic,
                    index,
                    serde_json::to_string(&profile)?,
                    digests.get(index)
                ],
            )?;
            Ok(())
        })?;
        pending.committed = true;
        let note = match self.record_event(crate::events::NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind: crate::events::EventKind::PrivateNetworkMaterialized,
            severity: crate::events::EventSeverity::Info,
            message: format!(
                "private network {magic:08x} created with {} node(s) ({})",
                nodes.len(),
                template.label()
            ),
        }) {
            Ok(_) => None,
            Err(error) => {
                log::warn!(
                    "private network {magic:08x} was created with {} node(s) but its journal entry could not be recorded: {error}",
                    nodes.len()
                );
                Some(format!("The journal entry could not be recorded: {error}"))
            }
        };
        Ok((nodes, note))
    }
}

#[derive(Default)]
struct PendingFiles {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    committed: bool,
}
impl PendingFiles {
    fn write(&mut self, path: PathBuf, data: &[u8]) -> Result<()> {
        let mut opts = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.create_new(true).write(true).open(&path)?;
        self.files.push(path.clone());
        crate::secret_file::protect_secret(&path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    }
}
impl Drop for PendingFiles {
    fn drop(&mut self) {
        if !self.committed {
            for file in &self.files {
                let _ = fs::remove_file(file);
            }
            for dir in &self.dirs {
                let _ = fs::remove_dir(dir);
            }
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/repository/labs.rs"]
mod tests;
