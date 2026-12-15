//! A candidate runs against a disposable inventory. Only the checked data
//! directory and the public, non-signing configuration enter the workspace.
use super::*;
use crate::core::block_cache::replica::Receipt;
use crate::{config::RuntimeConfigProfile, roles::NodeRole, types::node_workspace_path};
use anyhow::ensure;
use rusqlite::Transaction;

pub(super) fn observer_for_lab(db: &Connection, magic: u32) -> Result<RuntimeConfigProfile> {
    let raw:String=db.query_row(
        "SELECT profile FROM lab_members WHERE magic=?1 AND wallet_digest IS NOT NULL ORDER BY position LIMIT 1",
        [magic],|r|r.get(0)).context("No validator found for this lab")?;
    let mut profile: RuntimeConfigProfile = serde_json::from_str(&raw)?;
    let mut stmt = db.prepare(
        "SELECT n.p2p_port FROM lab_members m JOIN nodes n ON n.id=m.node_id
         WHERE m.magic=?1 AND m.wallet_digest IS NOT NULL ORDER BY m.position",
    )?;
    let seeds = stmt
        .query_map([magic], |r| r.get::<_, u16>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    ensure!(
        profile.network_magic == magic
            && !seeds.is_empty()
            && seeds.len() == usize::from(profile.validators_count)
            && seeds.len() == profile.committee_public_keys.len(),
        "Incomplete validator roster. Check the lab before adding replicas"
    );
    profile.seed_nodes = seeds.iter().map(|p| format!("127.0.0.1:{p}")).collect();
    profile.consensus_enabled = false;
    Ok(profile)
}

pub(super) fn configure(
    tx: &Transaction<'_>,
    node: &NodeConfig,
    profile: Option<&RuntimeConfigProfile>,
) -> Result<()> {
    super::create::check_planned_ports(tx, node)?;
    let role = match node.node_type {
        NodeType::NeoGo => NodeRole::Observer,
        NodeType::NeoRs => NodeRole::Auditor,
        _ => anyhow::bail!("Unsupported N3 replica"),
    };
    Repository::set_node_role_tx(tx, &node.id, Some(role))?;
    ensure!(
        profile.is_some() == (node.network == Network::Private),
        "Missing replica network configuration"
    );
    if let Some(p) = profile {
        ensure!(
            node.node_type == NodeType::NeoGo && !p.consensus_enabled,
            "Invalid replica profile"
        );
        tx.execute(
            "INSERT INTO lab_members(node_id,magic,position,profile)
             SELECT ?1,?2,COALESCE(MAX(position)+1,0),?3 FROM lab_members WHERE magic=?2",
            params![node.id, p.network_magic, serde_json::to_string(p)?],
        )?;
    }
    Ok(())
}

impl Repository {
    pub(crate) fn replica_receipt(&self, id: &str) -> Result<Option<Receipt>> {
        let text: Option<String> = self
            .connection()?
            .query_row(
                "SELECT receipt FROM n3_replica_receipts WHERE node_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        text.map(|s| serde_json::from_str(&s).context("Invalid N3 replica receipt"))
            .transpose()
    }
    pub(crate) fn observer_profile(&self, magic: u32) -> Result<RuntimeConfigProfile> {
        observer_for_lab(&self.connection()?, magic)
    }
    pub(crate) fn stage_replica(
        &self,
        input: NewNode,
        profile: Option<&RuntimeConfigProfile>,
    ) -> Result<NodeConfig> {
        let node = new_node_config(input)?;
        self.insert_nodes(vec![(node.clone(), vec![])], |tx, _, n| {
            configure(tx, n, profile)
        })?;
        Ok(node)
    }

    pub(crate) fn publish_replica(
        &self,
        source: &NodeConfig,
        node: &NodeConfig,
        package: &RuntimeInstallation,
        profile: Option<&RuntimeConfigProfile>,
        data: &Path,
        (receipt, proof): (&Receipt, &str),
    ) -> Result<()> {
        ensure!(
            node.status.is_stopped()
                && node.pid.is_none()
                && node.args.is_empty()
                && node.network == source.network
                && node.node_type == package.node_type
                && node.binary_path == package.binary_path
                && node.runtime_version == package.version,
            "Replica settings changed before publication"
        );
        let root = self
            .db_path()
            .parent()
            .context("Missing workspace")?
            .join("nodes");
        match classify_replica_directory(&root, fs::symlink_metadata(&root))? {
            ReplicaPathState::Missing | ReplicaPathState::Directory => {}
            ReplicaPathState::Other => anyhow::bail!("Invalid replica path"),
        }
        match classify_replica_directory(data, fs::symlink_metadata(data))? {
            ReplicaPathState::Directory => {}
            ReplicaPathState::Missing | ReplicaPathState::Other => {
                anyhow::bail!("Invalid replica path")
            }
        }
        fs::create_dir_all(&root)?;
        let dir = node_workspace_path(&root, &node.id)?;
        self.insert_nodes(vec![(node.clone(),vec![])],|tx,_,n|{
            let valid:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM nodes WHERE id=?1 AND network=?2 AND node_type=?3)
                AND NOT EXISTS(SELECT 1 FROM nodes WHERE id<>?4 AND (name=?5 COLLATE NOCASE OR id=?5 OR name=?4))
                AND EXISTS(SELECT 1 FROM runtime_installations WHERE package_id=?6 AND node_type=?7 AND version=?8 AND binary_path=?9 AND sha256=?10 AND bytes=?11)",
                params![source.id,source.network.to_string(),source.node_type.to_string(),n.id,n.name,package.package_id,
                package.node_type.to_string(),package.version,package.binary_path.to_string_lossy(),package.sha256,package.bytes],|r|r.get(0))?;
            ensure!(valid,"节点名称、网络或安装记录已变化，取消发布。");
            crate::repository::cache_conflicts::require_clear(tx,receipt.magic())?;
            if let Some(p)=profile{
                let magic:u32=tx.query_row("SELECT magic FROM lab_members WHERE node_id=?1",[&source.id],|r|r.get(0))?;
                ensure!(observer_for_lab(tx,magic)?==*p,"私链成员已变化，取消发布。");
            }
            configure(tx,n,profile)?;
            tx.execute("INSERT INTO n3_replica_receipts(node_id,receipt) VALUES(?1,?2)",params![n.id,serde_json::to_string(receipt)?])?;
            tx.execute("INSERT INTO runtime_events(occurred_at_unix,node_id,node_name,kind,severity,message)
                VALUES(?1,?2,?3,?4,?5,?6)",params![current_unix_time()?,n.id,n.name,crate::events::EventKind::ReplicaVerified.to_string(),
                    EventSeverity::Info.to_string(),proof])?;
            // Fresh UUID directory only. No replacement of existing stores,
            // even if another process populated the intended directory.
            fs::create_dir(&dir)?;
            fs::rename(data,dir.join("data"))?;
            Ok(())
        })?;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplicaPathState {
    Missing,
    Directory,
    Other,
}

fn classify_replica_directory(
    path: &Path,
    metadata: std::io::Result<std::fs::Metadata>,
) -> Result<ReplicaPathState> {
    match metadata {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            anyhow::bail!("Invalid replica path")
        }
        Ok(metadata) if metadata.is_dir() => Ok(ReplicaPathState::Directory),
        Ok(_) => Ok(ReplicaPathState::Other),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(ReplicaPathState::Missing),
        Err(error) => anyhow::bail!("无法检查副本路径 {}（{error}）", path.display()),
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/repository/replica_paths/tests.rs"]
mod tests;
