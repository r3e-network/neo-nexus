//! Persisted acceptance of a scheduled restart. Progress is measured against
//! the old process, never against an arbitrary sample from before that launch.
use super::{
    block_at, bounded_rpc, checked_genesis, identity, verify_lab_magic, Call, ChainMismatch,
};
use crate::{
    events::EventSeverity,
    repository::Repository,
    types::{ChainFamily, NodeConfig},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};

mod abandon;
pub(crate) use abandon::Abandonment;
mod witness;
pub(crate) use witness::WitnessChange;

type Labs = HashMap<String, u32>;
const BUDGET: Duration = Duration::from_secs(8);
const GRACE: u64 = 90;
const MAX_BLOCKS: u64 = 16;
#[derive(Debug)]
struct Reading {
    checked: Point,
    common: u64,
}
pub(crate) fn scope(node: &NodeConfig, labs: &Labs) -> String {
    format!(
        "{}/{}/{}",
        node.node_type.family().slug(),
        node.network,
        labs.get(&node.id)
            .map_or_else(|| "-".into(), u32::to_string)
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Point {
    pub height: u64,
    hash: String,
    root: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Baseline {
    pub scope: String,
    pub witness: Option<String>,
    pub magic: u64,
    genesis: String,
    pub point: Point,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Pending,
    Advancing,
    CatchingUp,
    Verified,
    Abandoned,
    Stopped,
    RpcUnavailable,
    WitnessUnavailable,
    WrongNetwork,
    MissingRoot,
    Behind,
    Stalled,
    DifferentBlock,
    DifferentState,
    PriorDispute,
    BindingChanged,
}
use Status::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Conflict {
    kind: Status,
    expected: Point,
    observed: Point,
    #[serde(default)]
    observed_on_witness: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Review {
    pub sequence: i64,
    pub baseline: Baseline,
    #[serde(default)]
    replacement: Option<String>,
    #[serde(default)]
    witness_revision: u64,
    pub started_at: u64,
    pub checked_at: u64,
    pub status: Status,
    pub progress: Option<Point>,
    pub common_tip: Option<u64>,
    pub required_through: u64,
    pub conflict: Option<Conflict>,
    pub last_conflict: Option<Conflict>,
    pub checked_version: Option<i64>,
    pid: Option<u32>,
    advanced_at: u64,
}

#[derive(Debug)]
struct Failure(Status, Option<Box<Conflict>>);
type Read<T> = std::result::Result<T, Failure>;
impl From<Status> for Failure {
    fn from(reason: Status) -> Self {
        Self(reason, None)
    }
}
fn same(a: &Point, b: &Point) -> Read<()> {
    let kind = if a.hash != b.hash {
        DifferentBlock
    } else if a.root != b.root {
        DifferentState
    } else {
        return Ok(());
    };
    Err(Failure(
        kind,
        Some(Box::new(Conflict {
            kind,
            expected: a.clone(),
            observed: b.clone(),
            observed_on_witness: false,
        })),
    ))
}
fn point(n: &NodeConfig, h: u64, rpc: &Call<'_>, unavailable: Status) -> Read<Point> {
    let (hash, root) = block_at(n, h, rpc, true).map_err(|_| unavailable)?;
    let root = root.ok_or(MissingRoot)?;
    if block_at(n, h, rpc, false).map_err(|_| unavailable)?.0 != hash {
        return Err(unavailable.into());
    }
    Ok(Point {
        height: h,
        hash,
        root,
    })
}

fn chain(
    n: &NodeConfig,
    labs: &Labs,
    rpc: &Call<'_>,
    unavailable: Status,
) -> Read<(u64, u64, String)> {
    if !n.status.is_running() || n.rpc_port == 0 {
        return Err(unavailable.into());
    }
    let read = || -> Result<_> {
        let (magic, tip) = identity(n, rpc)?;
        verify_lab_magic(labs.get(&n.id).copied(), magic)?;
        Ok((magic, tip, checked_genesis(n, rpc)?))
    };
    read().map_err(|e| {
        Failure::from(if e.is::<ChainMismatch>() {
            WrongNetwork
        } else {
            unavailable
        })
    })
}

fn eligible(a: &NodeConfig, b: &NodeConfig, labs: &Labs) -> bool {
    a.id != b.id
        && a.rpc_port != b.rpc_port
        && b.rpc_port > 0
        && b.status.is_running()
        && a.network == b.network
        && a.node_type.family() == b.node_type.family()
        && labs.get(&a.id) == labs.get(&b.id)
}

pub(crate) fn require_clean(repo: &Repository, node: &NodeConfig, magic: u64) -> Result<()> {
    ensure!(
        repo.open_chain_disputes(Some(&node.id))?.is_empty(),
        "节点有未解决的执行分歧，请查看「分歧记录」。"
    );
    if node.node_type.family() == ChainFamily::NeoN3 {
        ensure!(
            repo.cache_conflict(u32::try_from(magic)?)?.is_none(),
            "共享区块库的历史冲突尚未解除。"
        );
    }
    Ok(())
}

pub(crate) fn capture(repo: &Repository, node: &NodeConfig) -> Result<Baseline> {
    let labs = repo.lab_groups()?;
    let nodes = repo.list_nodes()?;
    let other = nodes
        .iter()
        .filter(|n| eligible(node, n, &labs))
        .min_by_key(|n| {
            (
                node.node_type == n.node_type,
                node.runtime_version == n.runtime_version,
                &n.id,
            )
        });
    ensure!(
        node.rpc_port != 0,
        "运行中定时升级需要本机 RPC，请手动维护此节点。"
    );
    let baseline = baseline(node, other, &labs, &bounded_rpc(BUDGET))
        .map_err(|e| anyhow::anyhow!("升级前核验失败，未停止节点。{}", e.0.label()))?;
    require_clean(repo, node, baseline.magic)?;
    if let Some(peer) = other {
        require_clean(repo, peer, baseline.magic)?;
    }
    Ok(baseline)
}

fn baseline(
    node: &NodeConfig,
    peer: Option<&NodeConfig>,
    labs: &Labs,
    rpc: &Call<'_>,
) -> Read<Baseline> {
    let (magic, tip, genesis) = chain(node, labs, rpc, RpcUnavailable)?;
    let original = point(node, tip, rpc, RpcUnavailable)?;
    if let Some(peer) = peer {
        let (other, h, g) = chain(peer, labs, rpc, WitnessUnavailable)?;
        if other != magic || g != genesis {
            return Err(WrongNetwork.into());
        }
        let common = tip.min(h);
        if tip.abs_diff(h) > 2 {
            return Err(Behind.into());
        }
        let local = if tip == common {
            original.clone()
        } else {
            point(node, common, rpc, RpcUnavailable)?
        };
        same(&local, &point(peer, common, rpc, WitnessUnavailable)?)?;
    }
    Ok(Baseline {
        scope: scope(node, labs),
        magic,
        genesis,
        point: original,
        witness: peer.map(|p| p.id.clone()),
    })
}

impl Review {
    pub fn new(sequence: i64, baseline: Baseline, now: u64) -> Self {
        Self {
            sequence,
            baseline,
            replacement: None,
            witness_revision: 0,
            started_at: now,
            checked_at: 0,
            status: Pending,
            progress: None,
            common_tip: None,
            required_through: 0,
            conflict: None,
            last_conflict: None,
            checked_version: None,
            pid: None,
            advanced_at: now,
        }
    }
    pub fn pending(&self) -> bool {
        !matches!(self.status, Verified | Abandoned)
    }

    fn sample(
        &self,
        node: &NodeConfig,
        peer: Option<&NodeConfig>,
        labs: &Labs,
        rpc: &Call<'_>,
    ) -> Read<Reading> {
        let b = &self.baseline;
        if scope(node, labs) != b.scope {
            return Err(WrongNetwork.into());
        }
        if !node.status.is_running() || node.pid.is_none() {
            return Err(Stopped.into());
        }
        let (id, tip, genesis) = chain(node, labs, rpc, RpcUnavailable)?;
        if id != b.magic || genesis != b.genesis {
            return Err(WrongNetwork.into());
        }
        let mut common = tip;
        if let Some(witness) = self.witness_id() {
            let p = peer
                .filter(|p| p.id == witness && eligible(node, p, labs))
                .ok_or(WitnessUnavailable)?;
            let (other, h, g) = chain(p, labs, rpc, WitnessUnavailable)?;
            if other != id || g != genesis {
                return Err(WrongNetwork.into());
            }
            common = tip.min(h);
            if tip.abs_diff(h) > 2 {
                return Err(Behind.into());
            }
        }
        let read = |h, saved: Option<&Point>| -> Read<Point> {
            if common < h {
                return Err(Behind.into());
            }
            let local = point(node, h, rpc, RpcUnavailable)?;
            if let Some(anchor) = saved {
                same(anchor, &local)?;
            }
            if let Some(p) = peer {
                let other = point(p, h, rpc, WitnessUnavailable)?;
                if let Some(anchor) = saved {
                    // A changed witness must not replace a stored checkpoint
                    // as the expected value for a subsequent replacement.
                    same(anchor, &other).map_err(|mut fault| {
                        if let Some(c) = &mut fault.1 {
                            c.observed_on_witness = true;
                        }
                        fault
                    })?;
                } else {
                    same(&other, &local)?;
                }
            }
            Ok(local)
        };
        read(b.point.height, Some(&b.point))?;
        if let Some(previous) = &self.progress {
            read(previous.height, Some(previous))?;
        }
        let start = self.progress.as_ref().unwrap_or(&b.point).height;
        if common < self.required_through {
            return Err(Behind.into());
        }
        if common <= start {
            return Err(Stalled.into());
        }
        // dBFT execution can reconverge. Never sample across a gap and
        // never count draining a backlog as two separate advances.
        let end = common.min(start.saturating_add(MAX_BLOCKS));
        let mut checked = read(start + 1, None)?;
        while checked.height < end {
            checked = read(checked.height + 1, None)?;
        }
        Ok(Reading { checked, common })
    }

    fn assess(
        &mut self,
        node: &NodeConfig,
        peer: Option<&NodeConfig>,
        version: Option<i64>,
        labs: &Labs,
        rpc: &Call<'_>,
    ) -> Read<Reading> {
        // Even an apparently healthy replacement can disagree at a height
        // already visited by the prior process. Keep the high-water mark.
        if self.pid != node.pid || self.checked_version != version {
            self.progress = None;
            self.common_tip = None;
        }
        if version.is_none() {
            return Err(BindingChanged.into());
        }
        self.sample(node, peer, labs, rpc)
    }

    fn observe(
        &mut self,
        now: u64,
        node: &NodeConfig,
        version: Option<i64>,
        result: Read<Reading>,
    ) {
        self.checked_at = now;
        let continuous =
            self.pid == node.pid && self.checked_version == version && self.status == Advancing;
        self.pid = node.pid;
        self.checked_version = version;
        match result {
            Ok(Reading { checked: p, common }) => {
                self.status = if p.height < common {
                    CatchingUp
                } else if continuous && self.progress.is_some() {
                    Verified
                } else {
                    Advancing
                };
                self.common_tip = Some(common);
                self.required_through = common;
                self.progress = Some(p);
                self.advanced_at = now;
                if self.conflict.as_ref().is_some_and(|c| {
                    self.progress
                        .as_ref()
                        .is_some_and(|p| p.height >= c.expected.height)
                }) {
                    self.conflict = None;
                }
            }
            Err(Failure(reason, conflict)) => {
                if let Some(c) = conflict {
                    self.required_through = self.required_through.max(c.expected.height);
                    if self.conflict.as_ref() != Some(c.as_ref()) {
                        self.last_conflict = Some(*c.clone());
                        self.conflict = Some(*c)
                    }
                }
                let early = now
                    .checked_sub(self.advanced_at)
                    .is_some_and(|age| age < GRACE);
                self.status = if let Some(c) = &self.conflict {
                    c.kind
                } else if matches!(reason, WrongNetwork | PriorDispute | BindingChanged) || !early {
                    reason
                } else if continuous && reason == Stalled {
                    Advancing
                } else {
                    Pending
                };
            }
        }
    }
}

impl Status {
    pub fn severity(self) -> EventSeverity {
        match self {
            Verified | Advancing | Pending | CatchingUp => EventSeverity::Info,
            WrongNetwork | DifferentBlock | DifferentState | PriorDispute | Stopped
            | BindingChanged => EventSeverity::Critical,
            _ => EventSeverity::Warning,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Pending => "等待启动及链上进度。",
            CatchingUp => "正在逐块核验期间的区块哈希和状态根。",
            Advancing => "已验证一次进度，等待下一次区块增长。",
            Verified => "已验证旧检查点和两次区块增长。",
            Abandoned => "操作员已放弃本次验收，未完成核验；证据保留，同网定时升级恢复。",
            BindingChanged => {
                "运行包与版本登记不符，已暂停验收。请核对版本历史和安装记录，重新绑定可信版本。"
            }
            WrongNetwork => "网络编号或创世块不符，检查网络预设、数据目录和 RPC 端口。",
            DifferentBlock => "区块哈希不一致，保留数据并核对分叉、同步来源和验证人配置。",
            DifferentState => {
                "同一区块的状态根不一致，请核对硬分叉配置、合约执行结果和第三方客户端。"
            }
            MissingRoot => "缺少状态根，请检查 StateService、历史保留及 RPC 配置。",
            PriorDispute => "存在尚未解决的执行或缓存分歧，请检查分歧记录和区块库补验进度。",
            Behind => "节点高度回退或与见证高度相差超过两块，请检查同步进度和数据目录。",
            Stalled => "区块未继续增长，请检查共识状态、连接数和同步日志。",
            RpcUnavailable => "本机 RPC 或历史区块不可读，请检查监听端口与启动日志。",
            WitnessUnavailable => "见证不可用。请检查进程、RPC 和历史区块，或用「更换升级见证 同网节点名」指定替代节点。",
            Stopped => "节点未运行，请检查进程退出记录和日志。",
        }
    }
}

impl Review {
    pub fn summary(&self) -> String {
        // A closed review is not automatically a verified one: an abandoned
        // acceptance released the hold without ever checking the new runtime.
        let outcome = match self.status {
            Verified => "验收通过",
            Abandoned => "验收已放弃",
            _ => "同网定时升级暂停",
        };
        let mut line = format!(
            "升级验收 #{} · {} · 原高度 {} · {}{}",
            self.sequence,
            outcome,
            self.baseline.point.height,
            if self.witness_id().is_some() {
                "双节点核验。"
            } else {
                "仅本机连续性检查，未进行跨节点核验。"
            },
            self.status.label()
        );
        if let Some(p) = &self.progress {
            line.push_str(&format!(" 已连续核验至高度 {}。", p.height));
            if self.required_through > p.height {
                line.push_str(&format!(" 待核验至 {}。", self.required_through));
            }
        }
        if let Some(c) = &self.conflict {
            line.push_str(&format!(
                " 待复查高度 {}。请用独立客户端复核该高度。",
                c.expected.height
            ));
        }
        if self.checked_version.is_some() && self.checked_version != Some(self.sequence) {
            line.push_str(" 期间曾再次换包，检查结果针对后续运行包。");
        }
        line
    }
    pub fn brief(&self) -> Value {
        json!({"sequence":self.sequence,"status":self.status,"pending":self.pending(),"checked_at":self.checked_at,
            "common_tip":self.common_tip,"required_through":self.required_through,"witness_required":self.witness_id().is_some(),"original_height":self.baseline.point.height,
            "progress_height":self.progress.as_ref().map(|p|p.height),"conflict_height":self.conflict.as_ref().map(|c|c.expected.height)})
    }
    /// `confined` drops the peer that witnesses this acceptance. A credential
    /// scoped to one instance is the one handed to a third-party model, and
    /// another node's identifier is not something it is entitled to — the same
    /// boundary a chain reader gets. The cross-node check is still real, so the
    /// answer says a witness exists without naming it.
    fn render(&self, confined: bool) -> Result<Value> {
        let mut v = serde_json::to_value(self)?;
        v["pending"] = json!(self.pending());
        let mut summary = self.summary();
        if confined {
            v["replacement"] = Value::Null;
            v["baseline"]["witness"] = Value::Null;
            v["active_witness"] = Value::Null;
            if self.witness_id().is_some() {
                summary.push_str("\n验收由同网另一节点见证；该节点标识不在本次回答内。");
            }
        } else {
            v["active_witness"] = json!(self.witness_id());
            if let Some(id) = self.witness_id() {
                summary.push_str(&format!("\n见证节点 {id}"));
            }
        }
        if let Some(c) = self.conflict.as_ref().or(self.last_conflict.as_ref()) {
            summary.push_str(&format!(
                "\n{}分歧 · 高度 {}\n参照区块 {} · 状态根 {}\n{}区块 {} · 状态根 {}",
                if self.conflict.is_some() {
                    "未解决"
                } else {
                    "历史"
                },
                c.expected.height,
                c.expected.hash,
                c.expected.root,
                if c.observed_on_witness {
                    "见证"
                } else {
                    "本机"
                },
                c.observed.hash,
                c.observed.root
            ));
        }
        v["summary"] = Value::String(summary);
        Ok(v)
    }
}

pub(crate) fn inspect(
    repo: &Repository,
    id: &str,
    previous: &Review,
    now: u64,
) -> Result<Option<(NodeConfig, Review)>> {
    let nodes = repo.list_nodes()?;
    let node = nodes
        .iter()
        .find(|n| n.id == id)
        .context("Removed upgrade subject")?;
    let witness = previous
        .witness_id()
        .and_then(|peer| nodes.iter().find(|n| n.id == peer));
    let version = crate::core::runtime_change::registered_revision(repo, node)?;
    let mut next = previous.clone();
    let labs = repo.lab_groups()?;
    let result = next
        .assess(node, witness, version, &labs, &bounded_rpc(BUDGET))
        .and_then(|point| {
            for n in std::iter::once(node).chain(witness) {
                require_clean(repo, n, previous.baseline.magic).map_err(|_| PriorDispute)?;
            }
            Ok(point)
        });
    next.observe(now, node, version, result);
    if repo.publish_upgrade_review(node, witness, previous, &next, version)?
        && next.status != previous.status
    {
        return Ok(Some((node.clone(), next)));
    }
    Ok(None)
}
/// This node's recorded upgrade acceptance, and the peer on the same scope
/// whose own pending acceptance holds this node's scheduled upgrade back.
///
/// `confined` drops the peer. A credential scoped to one instance is the one
/// handed to a third-party model, and another node's identifier is not
/// something it is entitled to — the same boundary `inspection_view` enforces
/// for a chain reader. The hold itself is still real, so the answer says a peer
/// is holding without naming it.
pub(crate) fn report(repo: &Repository, node: &NodeConfig, confined: bool) -> Result<Value> {
    let scope = scope(node, &repo.lab_groups()?);
    let own = repo.upgrade_review(&node.id)?;
    let other = repo
        .pending_upgrades()?
        .into_iter()
        .find(|(id, r)| id != &node.id && r.baseline.scope == scope);
    let detail = own.map(|r| r.render(confined)).transpose()?;
    let mut lines = vec![];
    match &other {
        Some((id, r)) if !confined => {
            lines.push(format!("同网节点 {id} 需要完成验收。{}", r.summary()));
        }
        Some(_) => {
            lines.push(
                "同网另有节点需要完成验收，本节点的定时升级因此被保持；该节点的标识不在本次回答内。"
                    .to_string(),
            );
        }
        None => {}
    }
    if let Some(d) = &detail {
        lines.push(d["summary"].as_str().unwrap_or_default().to_owned());
    } else {
        lines.push(
            "该节点暂无运行中定时升级验收记录。手动换包和停止状态下的换包不会触发在线验收。".into(),
        );
    }
    Ok(json!({"review":detail,
        "network_hold": if confined { serde_json::Value::Null } else { other.map(|(id,r)|json!({"node_id":id,"review":r.brief()})).unwrap_or(serde_json::Value::Null) },
        "summary":lines.join("\n")}))
}

/// Every stored runtime-upgrade acceptance review in the workspace, with the
/// nodes whose scheduled upgrades each pending review holds back.
///
/// A workspace-wide reader is allowed to see each subject and held node by id
/// and name; the confined node report keeps that boundary for one instance.
pub(crate) fn workspace_reviews(repo: &Repository, nodes: &[NodeConfig]) -> Result<Value> {
    let reviews = repo.list_upgrade_reviews()?;
    let labs = repo.lab_groups()?;
    let name = |id: &str| {
        nodes
            .iter()
            .find(|node| node.id == id)
            .map(|node| node.name.clone())
    };
    let mut rows = Vec::new();
    let mut pending_count = 0usize;
    for (node_id, review) in &reviews {
        let pending = review.pending();
        if pending {
            pending_count += 1;
        }
        rows.push(json!({
            "node_id": node_id,
            "node_name": name(node_id),
            "pending": pending,
            "review": review.render(false)?,
        }));
    }
    let mut scope_holds = Vec::new();
    for (node_id, review) in &reviews {
        if !review.pending() {
            continue;
        }
        let held_nodes = nodes
            .iter()
            .filter(|node| &node.id != node_id && scope(node, &labs) == review.baseline.scope)
            .map(|node| json!({"node_id": node.id, "node_name": node.name}))
            .collect::<Vec<_>>();
        scope_holds.push(json!({
            "scope": review.baseline.scope,
            "subject": {"node_id": node_id, "node_name": name(node_id)},
            "held_nodes": held_nodes,
        }));
    }
    Ok(json!({
        "review_count": rows.len(),
        "pending_count": pending_count,
        "reviews": rows,
        "scope_holds": scope_holds,
    }))
}

#[cfg(test)]
#[path = "../../../tests/unit/core/upgrade_review.rs"]
mod tests;
