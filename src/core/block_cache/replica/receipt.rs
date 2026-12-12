//! Retain the exact checkpoint selection accepted when a replica was built.
//! Later cache growth is fine; a rewrite of that prefix needs investigation.
use super::*;

#[derive(Serialize, serde::Deserialize)]
pub(crate) struct Receipt {
    node_id: String,
    checked_at_unix: u64,
    package_id: String,
    client: String,
    version: String,
    binary_sha256: String,
    tip: Tip,
    observed_height: u64,
    manifest: Manifest,
}

impl Receipt {
    pub(super) fn new(plan: &Replica, node: &NodeConfig, observed_height: u64) -> Result<Self> {
        Ok(Self {
            node_id: node.id.clone(),
            checked_at_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs(),
            package_id: plan.package.package_id.clone(),
            client: node.node_type.to_string(),
            version: node.runtime_version.clone(),
            binary_sha256: plan.package.sha256.clone(),
            tip: plan.tip.clone(),
            observed_height,
            manifest: plan.manifest.clone(),
        })
    }
    pub(crate) fn magic(&self) -> u32 {
        self.tip.magic
    }

    fn check_prefix(
        &self,
        repo: &Repository,
        node: &NodeConfig,
        tx: &Connection,
    ) -> Result<checkpoint::Reference> {
        ensure!(
            self.node_id == node.id
                && self.client == node.node_type.to_string()
                && self.tip.magic == network(repo, node)?
                && self.observed_height >= u64::from(self.tip.height)
                && public_genesis(node).is_none_or(|g| g == self.tip.genesis),
            "副本创建记录与当前节点不符。"
        );
        ensure!(
            tip_at(tx, self.tip.magic, self.tip.height)?.as_ref() == Some(&self.tip),
            "创建时的缓存高度、区块或统计已变化。"
        );
        let now = manifest_at(
            tx,
            &self.tip,
            node.node_type,
            self.manifest.backfilled_through.unwrap_or(0),
            |_, _, _| Ok(()),
        )?;
        ensure!(
            now == self.manifest,
            "创建时的检查点清单已变化，请核对历史区块及状态根。"
        );
        checkpoint::reference_at(tx, &self.tip, self.manifest.backfilled_through.unwrap_or(0))
    }
}

pub(crate) fn report(repo: &Repository, node: &NodeConfig) -> Result<Value> {
    let Some(record) = repo.replica_receipt(&node.id)? else {
        return Ok(json!({"receipt":null,"summary":"没有该节点的验证副本创建记录。"}));
    };
    let check = (|| -> Result<()> {
        ensure!(path(repo)?.is_file(), "缺少创建时的共享区块库。");
        let mut db = reader(repo)?;
        let tx = db.transaction()?;
        record.check_prefix(repo, node, &tx)?;
        Ok(())
    })();
    let build = repo.list_runtime_installations()?.into_iter().any(|p| {
        p.package_id == record.package_id
            && p.sha256 == record.binary_sha256
            && p.binary_path == node.binary_path
            && p.node_type == node.node_type
            && p.version == node.runtime_version
            && p.version == record.version
    });
    let detail = match &check {
        Ok(()) => "创建时的检查点清单与当前缓存一致。".to_owned(),
        Err(e) => format!("无法重现原检查点清单，暂停切换。{e}"),
    };
    let summary=format!("副本创建记录 · {} {} · 网络 {}\n回放至 {} · 已核验 {} 个检查点 · 跨客户端 {} 个 · 临时节点采样高度 {}\n区块 {}\n{}{}\n这是历史记录。用「巡检区块库」复核当前运行状态。",record.client,record.version,record.tip.magic,record.tip.height,
        record.manifest.checkpoints,record.manifest.cross_client,record.observed_height,record.tip.hash,detail,
        if build{""}else{"当前安装记录与创建时不同，请复核版本。"});
    Ok(
        json!({"receipt":record,"cache_matches":check.is_ok(),"registration_matches":build,"summary":summary}),
    )
}

/// Verify against the original source even if the replica later became
/// the reader for a supplemental pass. New evidence must still agree.
pub(crate) fn require_consistent(repo: &Repository, nodes: &[&NodeConfig]) -> Result<()> {
    for node in nodes {
        let Some(record) = repo.replica_receipt(&node.id)? else {
            continue;
        };
        let original = {
            let mut db = reader(repo)?;
            let tx = db.transaction()?;
            let original = record.check_prefix(repo, node, &tx)?;
            cached_header(&tx, &record.tip)?;
            let current = checkpoint::reference(&tx, &record.tip)?;
            ensure!(
                current.root == original.root && original.root.is_some(),
                "副本创建时的状态根与当前记录不符。"
            );
            original
        };
        let check = checkpoint::verify_reference(node, record.tip, original)?;
        ensure!(
            check.verified,
            "副本 {} 创建时的检查点未能通过在线复核。{}",
            node.name,
            check.summary()
        );
    }
    Ok(())
}
