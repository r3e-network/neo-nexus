//! A separate local N3 RPC can supply public chain evidence for a node that
//! deliberately runs without RPC. The subject always owns the signer binding,
//! reports and alerts. The reader supplies neither keys nor liveness evidence.
use crate::{
    core::chain_comparison::chain_identity,
    repository::Repository,
    types::{ChainFamily, Network, NodeConfig},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Source {
    pub id: String,
    pub name: String,
    pub magic: u32,
    pub genesis: String,
    pub generation: String,
    pub running: bool,
    pub stamp: String,
}

/// Only these process fields are relevant to a public RPC sample. The
/// serialized form is hashed locally and never includes launch arguments.
#[derive(Serialize)]
pub(crate) struct ReaderState {
    pub id: String,
    pub name: String,
    pub client: String,
    pub network: String,
    pub version: String,
    pub rpc_port: u16,
    pub pid: Option<u32>,
    pub status: String,
}

impl ReaderState {
    pub fn stamp(&self) -> Result<String> {
        Ok(crate::wallet::crypto::sha256_hex(&serde_json::to_vec(
            self,
        )?))
    }
}

impl Source {
    pub fn describe(&self) -> String {
        format!("巡检来源 {} · 网络 {} · {}。仅代表该节点观察到的链上数据，不能证明目标节点的同步或签名状态。",
            self.name,self.magic,if self.running{"运行中"}else{"已停止，暂停读取，不自动回退"})
    }

    pub fn scoped_description(&self) -> &'static str {
        if self.running {
            "独立巡检来源运行中，链上数据不能证明本机进度或签名状态。"
        } else {
            "独立巡检来源已停止，暂停读取，不自动回退。"
        }
    }

    pub fn stamp(node: &NodeConfig) -> Result<String> {
        ReaderState {
            id: node.id.clone(),
            name: node.name.clone(),
            client: node.node_type.to_string(),
            network: node.network.to_string(),
            version: node.runtime_version.clone(),
            rpc_port: node.rpc_port,
            pid: node.pid,
            status: node.status.to_string(),
        }
        .stamp()
    }
}

/// Resolve once and use the same endpoint throughout a sample. The source
/// generation and process are checked again at publication time.
pub(crate) fn reader(
    repo: &Repository,
    node: &NodeConfig,
    source: Option<&Source>,
) -> Result<(NodeConfig, u64, u64, String)> {
    reader_while(repo, node, source, None)
}

pub(crate) fn reader_while(
    repo: &Repository,
    node: &NodeConfig,
    source: Option<&Source>,
    active: Option<&dyn Fn() -> bool>,
) -> Result<(NodeConfig, u64, u64, String)> {
    let groups = repo.lab_groups()?;
    let lab = groups.get(&node.id).copied();
    let peer = if let Some(s) = source {
        ensure!(node.status.is_running(), "请先启动被巡检节点。");
        let p = if active.is_some() {
            repo.node_by_id(&s.id)?
                .context("无法确定已绑定的巡检来源，请核对来源配置。")?
        } else {
            repo.node_by_name_or_id(&s.id)
                .context("无法确定已绑定的巡检来源，请核对来源配置。")?
        };
        ensure!(
            p.id == s.id && Source::stamp(&p)? == s.stamp,
            "巡检来源已发生变化，请重新检查。"
        );
        check_pair(node, &p)?;
        p
    } else {
        node.clone()
    };
    let (magic, height, genesis) =
        match super::chain_comparison::chain_identity_while(&peer, lab, active) {
            Err(e) if source.is_some() => {
                let reason = if e.is::<super::chain_comparison::ChainMismatch>() {
                    "独立巡检来源的链身份不符。"
                } else {
                    "无法核验独立巡检来源的链身份。"
                };
                return Err(e.context(reason));
            }
            other => other?,
        };
    if let Some(s) = source {
        super::chain_comparison::require_chain(
            magic == u64::from(s.magic) && genesis == s.genesis,
            "巡检来源的网络编号或创世块与绑定时不符。",
        )?;
    }
    Ok((peer, magic, height, genesis))
}

fn check_pair(node: &NodeConfig, peer: &NodeConfig) -> Result<()> {
    ensure!(
        node.id != peer.id && (node.rpc_port == 0 || node.rpc_port != peer.rpc_port),
        "请选择另一个独立 RPC 节点。"
    );
    ensure!(
        node.node_type.family() == ChainFamily::NeoN3
            && peer.node_type.family() == ChainFamily::NeoN3
            && node.network == peer.network,
        "巡检来源必须是同一网络的 N3 节点。"
    );
    ensure!(
        peer.status.is_running() && peer.rpc_port > 0,
        "请先启动巡检来源并确认其 RPC 可读。"
    );
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub witness: bool,
    pub other: Option<Source>,
    pub before: Option<Source>,
    pub after: Option<(NodeConfig, u32, String)>,
}

impl Change {
    pub fn select(
        repo: &Repository,
        node: &NodeConfig,
        selector: Option<&str>,
        witness: bool,
    ) -> Result<Self> {
        let primary = repo.inspection_source(&node.id)?;
        let second = repo.identity_witness(&node.id)?;
        let (before, other) = if witness {
            (second, primary)
        } else {
            (primary, second)
        };
        let after = if let Some(selector) = selector {
            ensure!(!selector.is_empty(), "请指定工作区内的节点名称或 ID。");
            let peer = repo.node_by_name_or_id(selector)?;
            check_pair(node, &peer)?;
            ensure!(
                other.as_ref().is_none_or(|s| s.id != peer.id),
                "身份见证和巡检来源必须是两个不同的节点。"
            );
            ensure!(
                before.as_ref().is_none_or(|s| s.id != peer.id),
                "该节点已用于当前设置。"
            );
            let groups = repo.lab_groups()?;
            let lab = groups.get(&node.id).copied();
            ensure!(lab == groups.get(&peer.id).copied(), "私链实验组不一致。");
            let (magic, _, genesis) = chain_identity(&peer, lab)?;
            if node.network == Network::Private
                && lab.is_none()
                && before.is_none()
                && other.is_none()
            {
                let (own, _, zero) = chain_identity(node, None)
                    .context("自定义私网首次绑定时，请用两个运行中的节点核对创世块。")?;
                ensure!(
                    magic == own && genesis == zero,
                    "两个私网的网络编号或创世块不一致。"
                );
            }
            for s in before.iter().chain(&other) {
                ensure!(
                    magic == u64::from(s.magic) && genesis == s.genesis,
                    "新来源与原巡检来源的链身份不一致。"
                );
            }
            Some((peer, u32::try_from(magic)?, genesis))
        } else {
            ensure!(before.is_some(), "当前节点尚未配置该项。");
            None
        };
        Ok(Self {
            before,
            after,
            other,
            witness,
        })
    }

    pub fn summary(&self, node: &NodeConfig) -> String {
        if self.witness {
            let primary = self
                .other
                .as_ref()
                .map_or(node.name.as_str(), |s| s.name.as_str());
            let hint = if self.other.is_none() && node.rpc_port == 0 {
                "本机 RPC 已关闭，请先设置独立巡检来源才能采样。"
            } else {
                ""
            };
            return match &self.after {
                Some((peer,magic,genesis))=>format!("为 {} 设置身份见证 {}（{} · {}）。\n巡检来源 {primary} · 网络 {magic} · 创世块 {genesis}\n要求两端在相同高度返回相同的区块哈希和成员名单。若两端提供状态根，也必须一致。见证不可用时暂停更新，不回退到单节点。仅影响 N3 身份查询和巡检，不改变签名、钱包或交易路由。{hint}",node.name,peer.name,peer.node_type,peer.id),
                None=>format!("解除 {} 的身份见证。后续身份巡检仅依赖 {primary}，不再交叉核对名单。{hint}",node.name),
            };
        }
        let previous = self.before.as_ref().map_or("本节点", |s| s.name.as_str());
        let hint = self
            .other
            .as_ref()
            .map_or_else(String::new, |w| format!("身份见证仍为 {}。", w.name));
        match &self.after{
            Some((peer,magic,genesis))=>format!("将 {} 的巡检来源从 {previous} 切换至 {}（{} · {}）。\n网络 {magic} · 创世块 {genesis}\n仅用于身份和共识见证核验。已启用的后台巡检会在来源不可用时报警，不自动更换。不会开启目标 RPC、转移钱包或改变交易路由。{hint}",node.name,peer.name,peer.node_type,peer.id),
            None=>format!("解除 {} 的巡检来源 {previous}。{}{hint}",node.name,if node.rpc_port==0{"本节点 RPC 已关闭，无法继续链上巡检。"}else{"后续巡检将读取本节点的 RPC。"}),
        }
    }

    pub fn apply(self, repo: &Repository, node: &NodeConfig) -> Result<String> {
        let summary = self.summary(node);
        repo.change_inspection_source(node, &self, &summary)?;
        Ok(format!("已应用经用户确认的变更\n{summary}"))
    }
}

pub(crate) fn affected(subjects: &[(String, String)]) -> String {
    subjects
        .iter()
        .map(|(_, name)| name.as_str())
        .collect::<Vec<_>>()
        .join("、")
}

pub(crate) fn overview(repo: &Repository, node: &NodeConfig) -> Result<serde_json::Value> {
    use serde_json::json;
    ensure!(
        node.node_type.family() == ChainFamily::NeoN3,
        "独立巡检来源仅适用于 N3。"
    );
    let current = repo.inspection_source(&node.id)?;
    let witness = repo.identity_witness(&node.id)?;
    let mut text = match &current {
        Some(s) => format!("{}\n{} · 创世块 {}", s.describe(), s.id, s.genesis),
        None if node.rpc_port == 0 => "本机 RPC 已关闭，尚未设置独立巡检来源。".into(),
        None => "当前使用本机 RPC 巡检。".into(),
    };
    let groups = repo.lab_groups()?;
    if let Some(w) = &witness {
        text.push_str(&format!(
            "\n身份见证 {} · {}。双节点核验，证据不全时暂停更新。",
            w.name,
            if w.running { "运行中" } else { "已停止" }
        ));
    }
    let peers = repo
        .list_nodes()?
        .into_iter()
        .filter(|n| current.iter().chain(&witness).all(|s| s.id != n.id))
        .filter(|n| check_pair(node, n).is_ok() && groups.get(&node.id) == groups.get(&n.id))
        .collect::<Vec<_>>();
    if !peers.is_empty() {
        text.push_str(&format!(
            "\n同网候选（绑定时核验链身份）\n{}",
            peers
                .iter()
                .map(|n| format!("{} · {} {}", n.name, n.node_type, n.runtime_version))
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }
    if node.network == Network::Private
        && !groups.contains_key(&node.id)
        && current.is_none()
        && witness.is_none()
    {
        text.push_str("\n自定义私网首次绑定时，需要两个节点同时运行且启用 RPC。");
    }
    text.push_str("\n使用「设置巡检来源 节点名」或「解除巡检来源」。用「设置身份见证 节点名」开启双节点核验，用「解除身份见证」恢复单源。");
    let subjects = repo.inspection_dependents(&node.id)?;
    if !subjects.is_empty() {
        text.push_str(&format!(
            "\n本节点为 {} 台节点提供巡检数据。停机将中断以下节点的链上巡检。\n{}",
            subjects.len(),
            affected(&subjects)
        ));
    }
    let candidates=peers.iter().map(|n|json!({"id":n.id,"name":n.name,"client":n.node_type.to_string(),"version":n.runtime_version})).collect::<Vec<_>>();
    let dependents = subjects
        .iter()
        .map(|(id, name)| json!({"id":id,"name":name}))
        .collect::<Vec<_>>();
    let public = |s: &Source| json!({"id":s.id,"name":s.name,"magic":s.magic,"genesis":s.genesis,"running":s.running});
    let source = current.as_ref().map(public);
    let witness = witness.as_ref().map(public);
    Ok(
        json!({"node_id":node.id,"source":source,"identity_witness":witness,"summary":text,"candidates":candidates,"dependents":dependents}),
    )
}
