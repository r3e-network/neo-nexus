//! Optional network-wide admission of cached payloads by two independent RPC
//! readers. A batch is published only if every non-genesis block is covered.
use super::*;
use crate::core::chain_comparison::{audit, Window};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Witness {
    pub node_id: String,
    pub genesis: String,
    pub generation: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Change {
    magic: u32,
    before: Option<Witness>,
    after: Option<(NodeConfig, String)>,
}

fn distinct(repo: &Repository, source: &NodeConfig, peer: &NodeConfig, magic: u32) -> Result<()> {
    ensure!(
        source.id != peer.id && source.rpc_port != peer.rpc_port,
        "区块库来源和见证必须使用两个不同的节点和 RPC 端口。"
    );
    ensure!(
        source.network == peer.network && network(repo, peer)? == magic,
        "区块库见证必须属于同一 N3 网络或私链实验组。"
    );
    ensure!(
        peer.status.is_running() && peer.rpc_port != 0,
        "区块库见证未运行或未启用 RPC，暂停追加，不回退到单节点。"
    );
    Ok(())
}

impl Change {
    pub fn prepare(repo: &Repository, node: &NodeConfig, selector: Option<&str>) -> Result<Self> {
        let magic = network(repo, node)?;
        let before = repo.cache_witness(magic)?;
        let after = if let Some(name) = selector {
            ensure!(!name.trim().is_empty(), "请指定见证节点。");
            let peer = repo.node_by_name_or_id(name)?;
            distinct(repo, node, &peer, magic)?;
            ensure!(
                before.as_ref().is_none_or(|w| w.node_id != peer.id),
                "该节点已经是区块库见证。"
            );
            ensure!(
                Follow::current(repo, node)?.is_none_or(|p| p.node_id != peer.id),
                "该节点是自动缓存来源，请选择其他见证。"
            );
            let (_, _, genesis) = chain_identity(node, Some(magic))?;
            let (_, _, other) = chain_identity(&peer, Some(magic))?;
            ensure!(
                genesis == other
                    && before.as_ref().is_none_or(|w| w.genesis == genesis)
                    && status(repo, node)?.is_none_or(|t| t.genesis == genesis),
                "区块库见证与来源或已存创世块不一致。"
            );
            Some((peer, genesis))
        } else {
            ensure!(before.is_some(), "该网络尚未设置区块库见证。");
            None
        };
        Ok(Self {
            magic,
            before,
            after,
        })
    }

    pub fn summary(&self, node: &NodeConfig) -> String {
        match &self.after {
            Some((p,g))=>format!("为网络 {} 设置区块库见证 {}（{} {} · {}）。创世块 {}。\n{}手动和自动缓存都将逐块核对哈希和状态根，证据不完整或结果不同则整批拒绝。仅适用于新增区块，不追认已有缓存。",
                self.magic,p.name,p.node_type,p.runtime_version,p.id,g,if p.node_type==node.node_type {"当前两端使用同一种客户端。"}else{"当前两端使用不同客户端。"}),
            None=>format!("解除网络 {} 的区块库见证。之后手动和自动缓存允许单个来源追加。保留既有检查点和分歧记录。",self.magic)
        }
    }

    pub fn apply(&self, repo: &Repository, node: &NodeConfig) -> Result<String> {
        ensure!(network(repo, node)? == self.magic, "网络已变化。");
        repo.set_cache_witness(
            self.magic,
            node,
            self.before.as_ref(),
            self.after.as_ref().map(|(p, g)| (p, g.as_str())),
        )?;
        let mut text = self.summary(node);
        if let Some(note) = journal(repo, node, EventKind::BlockCachePolicyChanged, text.clone()) {
            text.push_str(&note);
        }
        Ok(text)
    }
}

#[derive(Debug)]
pub(super) struct Refusal {
    message: String,
    pub verdict: crate::core::chain_comparison::Verdict,
    pub evidence: Value,
}

impl Refusal {
    pub(super) fn local(tip: &Tip, state: bool, cross_client: bool, historical: bool) -> Self {
        use crate::core::chain_comparison::Verdict;
        let h = tip.height;
        let (verdict, kind, field) = if state {
            (Verdict::DifferentState, "原始状态根", "state_root")
        } else {
            (Verdict::DifferentBlock, "本地区块哈希", "block_hash")
        };
        let impact = if historical {
            "该网络已暂停路由核验、双节点交易复核、追加和验证副本创建。请查看「区块库补验进度」。"
        } else {
            ""
        };
        Self {
            verdict,
            message:format!("高度 {h} 的{kind}与两端结果不同。两台在线节点一致，已拒绝整批。请保留本地数据，复核该高度及历史客户端版本。{impact}"),
            evidence:json!({"operation":if historical {"N3 block cache backfill"}else{"N3 block cache admission"},
                "network":tip.magic,"local_conflict":field,"live_pair_agrees":true,
                "first_observed":h,"cross_client":cross_client})
        }
    }
}
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub(super) struct Pair {
    pub config: Witness,
    pub peer: NodeConfig,
    pub height: u32,
}

impl Pair {
    pub(super) fn open(
        repo: &Repository,
        node: &NodeConfig,
        magic: u32,
        genesis: &str,
        expected: Option<Witness>,
    ) -> Result<Option<Self>> {
        let Some(config) = expected else {
            return Ok(None);
        };
        let peer = repo.node_by_name_or_id(&config.node_id)?;
        distinct(repo, node, &peer, magic)?;
        let (_, height, other) =
            chain_identity(&peer, Some(magic)).context("无法核验区块库见证的网络与创世块。")?;
        ensure!(
            config.node_id == peer.id && config.genesis == genesis && other == genesis,
            "来源或见证链身份与绑定时不同。"
        );
        if let Some(review) = repo.cache_review(&peer.id, magic)? {
            review.require_clear(genesis)?;
        }
        Ok(Some(Self {
            config,
            peer,
            height: u32::try_from(height)?,
        }))
    }

    pub(super) fn admit(
        &self,
        repo: &Repository,
        node: &NodeConfig,
        batch: &[(Tip, Vec<u8>)],
    ) -> Result<Vec<(u64, String, String)>> {
        let tips = batch.iter().map(|(t, _)| t).collect::<Vec<_>>();
        self.compare(repo, node, &tips, false)
    }

    pub(super) fn compare(
        &self,
        repo: &Repository,
        node: &NodeConfig,
        batch: &[&Tip],
        historical: bool,
    ) -> Result<Vec<(u64, String, String)>> {
        let head = batch.first().context("Empty cache batch")?;
        let end = batch.last().context("Empty cache batch")?;
        if end.height == 0 {
            return Ok(Vec::new());
        }
        let from = u64::from(head.height.max(1));
        let through = u64::from(end.height);
        let report = audit(
            &repo.lab_groups()?,
            &repo.list_nodes()?,
            node,
            &self.peer,
            Window::Range {
                from,
                through,
                offset: None,
            },
            Duration::from_secs(20),
        )
        .context("区块库双节点核验未完成，本批未写入。")?;
        ensure!(
            report.focus.network_id == u64::from(head.magic)
                && report.focus.left.genesis == head.genesis
                && report.focus.right.genesis == head.genesis,
            "核验期间网络或创世块变化，已拒绝本批数据。"
        );
        if !report.verified() {
            let operation = if historical {
                "区块库暂停补验"
            } else {
                "区块库暂停追加"
            };
            let message=format!("{operation} · {} ↔ {}。{}\n请检查两端历史状态服务。用「核验区间 {from} {through} {}」复查。",node.name,self.peer.name,report.summary(),self.peer.name);
            if report.pending_review.is_some() && repo.hold_cache_dispute(&report)? {
                repo.record_event(NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: EventKind::ChainComparisonChanged,
                    severity: EventSeverity::Critical,
                    message: message.clone(),
                })?;
            }
            let mut evidence = report.incident();
            evidence["operation"] = json!(if historical {
                "N3 block cache backfill"
            } else {
                "N3 block cache admission"
            });
            evidence["from"] = json!(from);
            evidence["through"] = json!(through);
            evidence["cross_client"] = json!(node.node_type != self.peer.node_type);
            return Err(anyhow::Error::msg(Refusal {
                message,
                verdict: if report.pending_review.is_none() {
                    crate::core::chain_comparison::Verdict::MissingStateRoot
                } else {
                    report.focus.verdict
                },
                evidence,
            }));
        }
        let staged = batch.iter().copied().filter(|t| t.height > 0);
        ensure!(
            staged.clone().count() == report.agreements.len(),
            "两端未覆盖整个待核验区间。"
        );
        for (tip, (height, hash, _)) in staged.zip(&report.agreements) {
            ensure!(
                u64::from(tip.height) == *height,
                "两端返回的区块高度不符合预期。"
            );
            // Historical batches persist all local disagreements together,
            // after rechecking the live pin and the cache snapshot.
            if !historical && tip.hash != *hash {
                return Err(anyhow::Error::msg(Refusal::local(
                    tip,
                    false,
                    node.node_type != self.peer.node_type,
                    historical,
                )));
            }
        }
        let (_, live_hash, root) = report.agreements.last().context("缺少末块核验结果。")?;
        for reader in [node, &self.peer] {
            let (pin, actual) =
                crate::core::chain_comparison::indexed_checkpoint(reader, end.height)?;
            ensure!(
                &pin == live_hash && actual.as_ref() == Some(root),
                "高度 {} 的哈希或状态根在核验期间变化，整批拒绝。",
                end.height
            );
        }
        Ok(report.agreements)
    }

    pub(super) fn record(
        &self,
        db: &Connection,
        node: &NodeConfig,
        tip: &Tip,
        start: u64,
    ) -> Result<()> {
        db.execute("INSERT INTO n3_admissions(magic,first_height,last_height,source_id,source_client,source_version,witness_id,witness_client,witness_version)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![tip.magic,start,tip.height,node.id,node.node_type.to_string(),node.runtime_version,self.peer.id,self.peer.node_type.to_string(),self.peer.runtime_version])?;
        Ok(())
    }
}

pub(crate) fn overview(repo: &Repository, node: &NodeConfig) -> Result<Value> {
    let magic = network(repo, node)?;
    let config = repo.cache_witness(magic)?;
    let mut current = Value::Null;
    let mut text = if let Some(w) = config {
        let peer = repo.node_by_name_or_id(&w.node_id)?;
        let running = peer.status.is_running() && peer.rpc_port != 0;
        current = json!({"id":peer.id,"name":peer.name,"client":peer.node_type.to_string(),"version":peer.runtime_version,"running":running,"genesis":w.genesis});
        format!("区块库见证 {} · {} {}。{}手动和自动缓存均要求逐块双节点核验。已有区块可用「补验区块库」复核。使用「解除区块库见证」恢复单源追加。",peer.name,peer.node_type,peer.runtime_version,
            if !running{"见证不可用，已暂停追加。"}else if peer.id==node.id{"请从另一台同网节点发起缓存。"}else{""})
    } else {
        "未设置区块库见证。使用「设置区块库见证 节点名」对新增区块逐块核对哈希和状态根。".into()
    };
    let mut latest = None;
    if path(repo)?.try_exists()? {
        let db = reader(repo)?;
        if db.table_exists(None, "n3_admissions")? {
            latest=db.query_row("SELECT first_height,last_height,source_id,source_client,source_version,witness_id,witness_client,witness_version FROM n3_admissions WHERE magic=?1 ORDER BY last_height DESC LIMIT 1",[magic],|r|{
                let from:u32=r.get(0)?;
                let through:u32=r.get(1)?;
                let source:String=r.get(3)?;
                let peer:String=r.get(6)?;
                Ok((from,through,json!({"from":from,"through":through,"source_id":r.get::<_,String>(2)?,"source_client":source,"source_version":r.get::<_,String>(4)?,
                "witness_id":r.get::<_,String>(5)?,"witness_client":peer,"witness_version":r.get::<_,String>(7)?,"cross_client":source!=peer})))
            }).optional()?;
        }
    }
    if let Some((from, through, v)) = &latest {
        text.push_str(&format!(
            "\n最近一次双节点写入为高度 {from} 至 {through}，{} 与 {}。",
            v["source_client"].as_str().unwrap_or_default(),
            v["witness_client"].as_str().unwrap_or_default()
        ));
    }
    Ok(json!({"magic":magic,"witness":current,"latest":latest.map(|(_,_,v)|v),"summary":text}))
}

#[cfg(test)]
#[path = "../../../tests/unit/core/admission.rs"]
mod tests;
