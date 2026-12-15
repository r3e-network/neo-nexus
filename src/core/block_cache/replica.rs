//! Build a new N3 store in a disposable workspace and run the actual client
//! against it. A verified publication never replaces an existing node.
use super::*;
use crate::{
    config::RuntimeConfigProfile,
    core::{chain_comparison::checkpoint_reader, lifecycle::LaunchAction},
    port_planner::plan_available_node_ports,
    runtime::{RuntimeInstallation, RuntimePackageManager, RuntimePlatform},
    supervision::{launch_node, EngineState},
    types::{node_workspace_path, NewNode, NodeType},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
mod receipt;
pub(crate) use receipt::{report, require_consistent, Receipt};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
struct Manifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backfilled_through: Option<u32>,
    checkpoints: u32,
    cross_client: u32,
    digest: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Replica {
    source: NodeConfig,
    target: NewNode,
    package: RuntimeInstallation,
    profile: Option<RuntimeConfigProfile>,
    tip: Tip,
    manifest: Manifest,
}

fn manifest(
    db: &Connection,
    tip: &Tip,
    target: NodeType,
    check: impl FnMut(u32, &str, &str) -> Result<()>,
) -> Result<Manifest> {
    let marker = backfill::frontier(db, tip.magic)?.min(tip.height);
    manifest_at(db, tip, target, marker, check)
}

fn manifest_at(
    db: &Connection,
    tip: &Tip,
    target: NodeType,
    marker: u32,
    mut check: impl FnMut(u32, &str, &str) -> Result<()>,
) -> Result<Manifest> {
    let mut q = db.prepare(
        "SELECT c.height,c.hash,c.root,c.source_id,c.client,c.version,b.hash
        FROM n3_checkpoints c LEFT JOIN n3_blocks b ON b.magic=c.magic AND b.height=c.height
        WHERE c.magic=?1 AND c.height>?3 AND c.height<=?2 ORDER BY c.height",
    )?;
    let mut rows = q.query(params![tip.magic, tip.height, marker])?;
    let mut last = 0;
    let mut count = 0;
    let mut cross = 0;
    let mut digest = Sha256::new();
    let valid = |s: &str| {
        s.len() == 66 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
    };
    ensure!(marker <= tip.height, "补验记录超出副本目标。");
    if marker > 0 {
        backfill::read(db, tip.magic, 1, marker, |p| {
            ensure!(
                p.height != tip.height || p.hash == tip.hash,
                "补验高度的目标哈希已变化。"
            );
            check(p.height, &p.hash, &p.root)?;
            digest.update(serde_json::to_vec(p)?);
            cross +=
                u32::from(p.client != target.to_string() || p.witness_client != target.to_string());
            count += 1;
            last = p.height;
            Ok(())
        })?;
    }
    while let Some(row) = rows.next()? {
        let h: u32 = row.get(0)?;
        let hash: String = row.get(1)?;
        let root: Option<String> = row.get(2)?;
        let id: String = row.get(3)?;
        let client: String = row.get(4)?;
        let version: String = row.get(5)?;
        ensure!(
            h > last && h - last <= 64,
            "缓存检查点在高度 {last} 至 {h} 之间存在空缺。"
        );
        ensure!(
            row.get::<_, Option<String>>(6)?.as_ref() == Some(&hash)
                && valid(&hash)
                && (h != tip.height || hash == tip.hash),
            "高度 {h} 的缓存区块与检查点不一致。"
        );
        let root = root.filter(|s| valid(s)).with_context(|| {
            format!("高度 {h} 缺少有效状态根。可先用「补验区块库」复核历史状态，或用「回放区块」导入未验证数据。")
        })?;
        let kind = client.parse::<NodeType>()?;
        ensure!(
            !id.is_empty() && kind.family() == ChainFamily::NeoN3,
            "检查点来源无效。"
        );
        check(h, &hash, &root)?;
        count += 1;
        cross += u32::from(kind != target);
        digest.update(serde_json::to_vec(&(h, hash, root, id, client, version))?);
        last = h;
    }
    ensure!(
        last == tip.height && count > 0,
        "高度 {} 没有缓存检查点，请选取已保存的检查点或补验至该高度。",
        tip.height
    );
    Ok(Manifest {
        backfilled_through: (marker > 0).then_some(marker),
        checkpoints: count,
        cross_client: cross,
        digest: format!("{:x}", digest.finalize()),
    })
}

impl Replica {
    pub fn parse(repo: &Repository, source: &NodeConfig, value: &str) -> Result<Self> {
        let fields = value.split_whitespace().collect::<Vec<_>>();
        ensure!(
            (2..=3).contains(&fields.len()),
            "用法「创建验证副本 新节点名 安装包ID [高度]」。"
        );
        Self::prepare(
            repo,
            source,
            fields[0],
            fields[1],
            fields
                .get(2)
                .map(|s| s.parse())
                .transpose()
                .context("请输入检查点高度。")?,
        )
    }
    pub fn prepare(
        repo: &Repository,
        source: &NodeConfig,
        name: &str,
        package_id: &str,
        height: Option<u32>,
    ) -> Result<Self> {
        ensure!(
            !name.is_empty()
                && name.len() <= 80
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
                && name != "."
                && name != "..",
            "副本名称限 80 字节，使用字母、数字、点、横线或下划线。"
        );
        let nodes = repo.list_nodes()?;
        ensure!(
            nodes.contains(source)
                && !nodes
                    .iter()
                    .any(|n| n.id == name || n.name.eq_ignore_ascii_case(name)),
            "节点选择发生变化或副本名称已被占用。"
        );
        let magic = network(repo, source)?;
        repo.require_clear_cache(magic)?;
        let package = repo
            .list_runtime_installations()?
            .into_iter()
            .find(|p| p.package_id == package_id && p.platform == RuntimePlatform::current())
            .context("请用「版本列表」选择本机安装包 ID。")?;
        let kind = package.node_type;
        ensure!(
            matches!(kind, NodeType::NeoGo | NodeType::NeoRs),
            "验证副本需要 neo-go 或 neo-rs 安装包。"
        );
        let profile = if source.network == Network::Private {
            ensure!(
                kind == NodeType::NeoGo,
                "托管私链使用自定义委员会，请选择能复现该创世配置的 neo-go。"
            );
            Some(repo.observer_profile(magic)?)
        } else {
            None
        };
        require_cache_database(repo, "尚无缓存，请先在来源节点上执行「缓存区块 128」。")?;
        let db = reader(repo)?;
        let tip = tip_at(&db, magic, height.unwrap_or(u32::MAX))?
            .context("该网络没有缓存。请先缓存区块。")?;
        ensure!(
            tip.height > 0 && tip.height < u32::MAX && height.is_none_or(|h| h == tip.height),
            "指定高度没有缓存。"
        );
        ensure!(
            public_genesis(source).is_none_or(|g| g == tip.genesis),
            "缓存创世块与网络不符。"
        );
        if let Some(review) = repo.cache_review(&source.id, magic)? {
            review.require_clear(&tip.genesis)?;
        }
        let manifest = manifest(&db, &tip, kind, |_, _, _| Ok(()))?;
        let base = match source.network {
            Network::Mainnet => 10332,
            Network::Testnet => 20332,
            Network::Private => 30332,
        };
        let ports = plan_available_node_ports(&nodes, None, base, false)?;
        let target = NewNode {
            name: name.to_owned(),
            node_type: kind,
            network: source.network,
            binary_path: package.binary_path.clone(),
            args: vec![],
            runtime_version: package.version.clone(),
            storage_engine: kind.default_storage_engine(),
            rpc_port: ports.rpc_port,
            p2p_port: ports.p2p_port,
            ws_port: None,
        };
        Ok(Self {
            source: source.clone(),
            target,
            package,
            profile,
            tip,
            manifest,
        })
    }
    pub fn summary(&self) -> String {
        let role_note = if self.target.node_type == NodeType::NeoRs {
            "核验角色将启用完整状态和应用日志，额外占用磁盘空间。"
        } else {
            ""
        };
        format!("创建验证副本 {} · {} {} · {} · RPC {} · P2P {}\n安装包 {} · SHA-256 {}\n{}\n离线回放后临时启动客户端（可连接 P2P），核对 {} 个检查点的区块哈希与状态根，其中 {} 个来自其他客户端实现。全部通过并正常退出后才登记，副本保持停止。不复制身份，不改变原节点或路由。{role_note}",
            self.target.name,self.target.node_type,self.package.version,self.target.network,self.target.rpc_port,self.target.p2p_port,
            self.package.package_id,self.package.sha256,self.tip.summary(),self.manifest.checkpoints,self.manifest.cross_client)
    }
    pub fn preview(&self) -> Value {
        json!({"name":self.target.name,"package_id":self.package.package_id,"sha256":self.package.sha256,"client":self.target.node_type.to_string(),
            "version":self.package.version,"network":self.source.network.to_string(),"rpc_port":self.target.rpc_port,"p2p_port":self.target.p2p_port,
            "role":if self.target.node_type==NodeType::NeoRs {"auditor"} else {"observer"},"tip":self.tip,"manifest":self.manifest,"summary":self.summary()})
    }
    pub fn execute(&self, repo: &Repository) -> Result<Value> {
        match self.build(repo) {
            Ok(value) => Ok(value),
            Err(err) => {
                let message = format!(
                    "验证副本 {} 未发布。{}",
                    self.target.name,
                    crate::redaction::redact_multiline(&err.to_string())
                );
                match repo.record_event(NewRuntimeEvent {
                    node_id: Some(self.source.id.clone()),
                    node_name: Some(self.source.name.clone()),
                    kind: EventKind::ReplicaRejected,
                    severity: EventSeverity::Warning,
                    message,
                }) {
                    Ok(_) => Err(err),
                    // The replica is not published either way. Say that the
                    // rejection itself went unrecorded instead of returning an
                    // error that looks as though the journal entry exists.
                    Err(write_error) => {
                        log::warn!(
                            "could not record the rejected verified replica {}: {write_error}",
                            self.target.name
                        );
                        Err(anyhow::anyhow!(
                            "{err}\n审计事件未能记录：验证副本未发布的记录未能写入事件日志（{write_error}）。"
                        ))
                    }
                }
            }
        }
    }
    fn build(&self, repo: &Repository) -> Result<Value> {
        RuntimePackageManager::verify_installation(&self.package)?;
        let parent = repo.db_path().parent().context("Missing workspace")?;
        let stage = tempfile::Builder::new()
            .prefix(".n3-replica-")
            .tempdir_in(parent)?;
        let temp = Repository::open(stage.path().join("candidate.db"))?;
        let node = temp.stage_replica(self.target.clone(), self.profile.as_ref())?;
        let dir = node_workspace_path(stage.path().join("nodes"), &node.id)?;
        fs::create_dir_all(&dir)?;
        let plan = Plan {
            node: node.clone(),
            tip: self.tip.clone(),
            package: self.package.clone(),
            role: temp.load_node_role(&node.id)?,
            profile: self.profile.clone(),
        };
        let data = replay::stage_data(repo, &plan, &dir)?;
        let observed = self.probe(repo, temp, stage.path(), &node)?;
        RuntimePackageManager::verify_installation(&self.package)?;
        ensure!(
            chain_database_file_exists(
                &crate::snapshots::resolve_node_data_dir(&node, &dir).join("CURRENT")
            )?,
            "临时客户端退出后数据库不完整。"
        );
        let mut db = Connection::open_with_flags(path(repo)?, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        db.busy_timeout(Duration::from_secs(3))?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            tip_at(&tx, self.tip.magic, self.tip.height)?.as_ref() == Some(&self.tip)
                && manifest(&tx, &self.tip, node.node_type, |_, _, _| Ok(()))? == self.manifest,
            "验证期间检查点已变化，取消发布。"
        );
        if let Some(review) = repo.cache_review(&self.source.id, self.tip.magic)? {
            review.require_clear(&self.tip.genesis)?;
        }
        let text=format!("已创建验证副本 {} · {} {} · 高度 {} · {} 个检查点全部一致，其中跨客户端 {} 个。\n区块 {}\n副本已停止。请选择副本执行「启动」，追上链头后用「对比 {}」复核。原节点和路由未改变。",
            node.name,node.node_type,node.runtime_version,self.tip.height,self.manifest.checkpoints,self.manifest.cross_client,self.tip.hash,self.source.name);
        let receipt = Receipt::new(self, &node, observed)?;
        repo.publish_replica(
            &self.source,
            &node,
            &self.package,
            self.profile.as_ref(),
            &data,
            (&receipt, &text),
        )?;
        drop(tx);
        let mut result = self.preview();
        result["summary"] = json!(text);
        result["node_id"] = json!(node.id);
        result["verified"] = json!(true);
        result["observed_height"] = json!(observed);
        result["verified_through"] = json!(self.tip.height);
        result["running"] = json!(false);
        Ok(result)
    }
    fn probe(
        &self,
        repo: &Repository,
        temp: Repository,
        root: &Path,
        node: &NodeConfig,
    ) -> Result<u64> {
        let engine = EngineState {
            repository: temp,
            data_dir: root.to_owned(),
            supervisor: Default::default(),
            metrics: Default::default(),
            signer_registry: crate::signing::SignerRegistry::empty(),
        };
        RuntimePackageManager::verify_installation(&self.package)?;
        launch_node(&engine, node, LaunchAction::Start)?;
        let running = engine.repository.node_by_name_or_id(&node.id)?;
        let validation = self.check_running(repo, &running);
        let stopped = engine
            .supervisor
            .lock()
            .map_err(|_| anyhow::anyhow!("Replica supervisor unavailable"))?
            .stop_process(&node.id)?
            .context("丢失验证进程句柄。")?;
        let height = validation?;
        ensure!(
            Some(stopped.pid) == running.pid
                && stopped.graceful
                && !stopped.forced
                && stopped.exit_code.is_none_or(|c| c == 0),
            "验证进程未正常退出，取消发布。{}",
            stopped.operator_summary()
        );
        Ok(height)
    }
    fn check_running(&self, repo: &Repository, node: &NodeConfig) -> Result<u64> {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            if let Ok((id, height, genesis)) = chain_identity(node, Some(self.tip.magic)) {
                ensure!(
                    id == self.tip.magic as u64 && genesis == self.tip.genesis,
                    "临时客户端创世块或网络不一致。"
                );
                if height >= u64::from(self.tip.height) {
                    break;
                }
            }
            ensure!(
                Instant::now() < deadline,
                "临时客户端未能在 40 秒内提供目标高度的 RPC。"
            );
            std::thread::sleep(Duration::from_millis(250));
        }
        let read = checkpoint_reader(Duration::from_secs(1800));
        let checked = manifest(
            &reader(repo)?,
            &self.tip,
            node.node_type,
            |h, hash, root| {
                let (actual, state) =
                    read(node, h).with_context(|| format!("高度 {h} 的区块读取失败。"))?;
                ensure!(
                    hash == actual,
                    "高度 {h} 区块哈希分歧。缓存 {hash}，副本 {actual}。"
                );
                let observed =
                    state.with_context(|| format!("高度 {h} 的状态根不可用，取消发布。"))?;
                ensure!(root==observed,"高度 {h} 同块状态根分歧。缓存 {root}，副本 {observed}。请用独立客户端复核该高度。");
                Ok(())
            },
        )?;
        ensure!(checked == self.manifest, "待核验的检查点已变化。");
        let (magic, height, genesis) = chain_identity(node, Some(self.tip.magic))?;
        ensure!(
            magic == self.tip.magic as u64
                && genesis == self.tip.genesis
                && height >= u64::from(self.tip.height),
            "复核时链身份或高度变化。"
        );
        Ok(height)
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/core/replica.rs"]
mod tests;
