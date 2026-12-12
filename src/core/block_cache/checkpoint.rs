use super::*;
use crate::core::chain_comparison::indexed_checkpoint;

/// A matching block hash alone cannot authorize overwriting the execution
/// history at a batch boundary where the previous source supplied a root.
pub(super) fn confirm_source(db: &Connection, node: &NodeConfig, tip: &Tip) -> Result<()> {
    let saved = reference(db, tip)?.root;
    let (hash, observed) = indexed_checkpoint(node, tip.height)?;
    ensure!(
        hash == tip.hash,
        "高度 {} 的区块哈希与缓存不一致，已停止追加。请检查分叉。",
        tip.height
    );
    if let Some(expected) = saved {
        let actual = observed.with_context(|| {
            format!(
                "无法读取高度 {} 的状态根，已停止追加。请检查历史状态服务。",
                tip.height
            )
        })?;
        ensure!(
            actual == expected,
            "高度 {} 的区块相同但状态根不一致，已停止追加。请核验该块的交易执行结果。",
            tip.height
        );
    }
    Ok(())
}

#[derive(Debug, Serialize)]
struct Supplement {
    witness_client: String,
    witness_version: String,
    cross_client: bool,
}

pub(super) struct Reference {
    supplement: Option<Supplement>,
    pub source_id: String,
    pub client: String,
    pub version: String,
    pub root: Option<String>,
}

pub(super) fn reference(db: &Connection, tip: &Tip) -> Result<Reference> {
    reference_at(db, tip, backfill::frontier(db, tip.magic)?)
}

pub(super) fn reference_at(db: &Connection, tip: &Tip, marker: u32) -> Result<Reference> {
    if tip.height > 0 && tip.height <= marker {
        let mut result = None;
        backfill::read(db, tip.magic, tip.height, tip.height, |point| {
            ensure!(point.hash == tip.hash, "补验记录与区块不一致。");
            result = Some(Reference {
                supplement: Some(Supplement {
                    witness_client: point.witness_client.clone(),
                    witness_version: point.witness_version.clone(),
                    cross_client: point.client != point.witness_client,
                }),
                source_id: point.id.clone(),
                client: point.client.clone(),
                version: point.version.clone(),
                root: Some(point.root.clone()),
            });
            Ok(())
        })?;
        return result.context("缺少补验记录。");
    }
    db.query_row(
        "SELECT source_id,client,version,root FROM n3_checkpoints WHERE magic=?1 AND height=?2 AND hash=?3",
        params![tip.magic,tip.height,tip.hash],
        |r| Ok(Reference{supplement:None,source_id:r.get(0)?,client:r.get(1)?,version:r.get(2)?,root:r.get(3)?}))
        .optional()?.context("该高度没有留存检查点。请省略高度核验最新一批。")
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Verdict {
    Verified,
    SameSource,
    DifferentGenesis,
    DifferentBlock,
    DifferentState,
    MissingStateRoot,
}

#[derive(Debug, Serialize)]
pub(crate) struct Check {
    tip: Tip,
    source_id: String,
    source_client: String,
    source_version: String,
    cached_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    supplement: Option<Supplement>,
    node_id: String,
    client: String,
    version: String,
    live_hash: String,
    live_root: Option<String>,
    verdict: Verdict,
    pub verified: bool,
    cross_client: bool,
}

impl Check {
    pub fn summary(&self) -> String {
        let outcome = match self.verdict {
            Verdict::DifferentGenesis => "创世块不一致，检查网络和私链配置。",
            Verdict::DifferentBlock => "区块哈希不一致，请暂停切换并核对分叉。",
            Verdict::DifferentState => "同块状态根不一致，请暂停切换并核验交易执行结果。",
            Verdict::MissingStateRoot => "缺少状态根，仅区块哈希一致，无法确认执行结果。",
            Verdict::SameSource => "同一来源复查一致。本次读取来自原来源节点。",
            Verdict::Verified if self.cross_client => "跨客户端检查点的区块哈希和状态根一致。",
            Verdict::Verified => "两个节点的检查点一致，使用了同一种客户端。",
        };
        let history = self
            .supplement
            .as_ref()
            .map(|s| {
                format!(
                    "\n历史补验见证 {} {} · {}。",
                    s.witness_client,
                    s.witness_version,
                    if s.cross_client {
                        "跨客户端"
                    } else {
                        "同一客户端的不同节点"
                    }
                )
            })
            .unwrap_or_default();
        format!("高度 {} · {} {} → {} {}\n{outcome}{history}\n缓存区块 {}\n当前区块 {}\n缓存状态根 {}\n当前状态根 {}",
            self.tip.height,self.source_client,self.source_version,self.client,self.version,
            self.tip.hash,self.live_hash,self.cached_root.as_deref().unwrap_or("缺失"),self.live_root.as_deref().unwrap_or("缺失"))
    }
}

pub(crate) fn verify(repo: &Repository, node: &NodeConfig, height: Option<u32>) -> Result<Check> {
    let magic = network(repo, node)?;
    ensure!(path(repo)?.is_file(), "当前网络没有缓存。");
    let db = reader(repo)?;
    let tip = tip_at(&db, magic, height.unwrap_or(u32::MAX))?.context("当前网络没有缓存。")?;
    ensure!(height.is_none_or(|h| h == tip.height), "所选高度尚未缓存。");
    cached_header(&db, &tip)?;
    let saved = reference(&db, &tip)?;
    verify_reference(node, tip, saved)
}

pub(super) fn verify_reference(node: &NodeConfig, tip: Tip, saved: Reference) -> Result<Check> {
    let magic = tip.magic;
    let Reference {
        supplement,
        source_id,
        client: source_client,
        version: source_version,
        root: cached_root,
    } = saved;
    let (_, latest, genesis) = chain_identity(node, Some(magic))?;
    ensure!(
        latest >= tip.height as u64,
        "节点当前高度 {latest}，尚未到达检查点 {}。",
        tip.height
    );
    let (live_hash, live_root) = indexed_checkpoint(node, tip.height)?;
    let verdict = if tip.genesis != genesis {
        Verdict::DifferentGenesis
    } else if tip.hash != live_hash {
        Verdict::DifferentBlock
    } else if cached_root.is_none() || live_root.is_none() {
        Verdict::MissingStateRoot
    } else if cached_root != live_root {
        Verdict::DifferentState
    } else if source_id == node.id {
        Verdict::SameSource
    } else {
        Verdict::Verified
    };
    Ok(Check {
        verified: verdict == Verdict::Verified,
        cross_client: source_id != node.id && source_client != node.node_type.to_string(),
        tip,
        source_id,
        source_client,
        source_version,
        cached_root,
        supplement,
        live_hash,
        live_root,
        verdict,
        node_id: node.id.clone(),
        client: node.node_type.to_string(),
        version: node.runtime_version.clone(),
    })
}
