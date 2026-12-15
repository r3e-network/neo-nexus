//! Retrospective, append-only evidence. Never rewrite the original cache
//! checkpoints. Old replica receipts keep their original selection.
use super::*;
use crate::repository::cache_conflicts::{self, Conflict};
use admission::{Pair, Witness};
use serde_json::Value;

mod monitor;
mod records;
pub(crate) use monitor::Monitor;
pub(super) use records::{read, ConflictingRoots};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Job {
    pub magic: u32,
    pub source_id: String,
    pub generation: String,
    pub target: u32,
    pub hash: String,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Run,
    Start,
    Stop,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    action: Action,
    before: Option<Job>,
    through: u32,
    target: Tip,
    witness: Witness,
    peer: NodeConfig,
}

pub(super) fn frontier(db: &Connection, magic: u32) -> Result<u32> {
    if !db.table_exists(None, "n3_recheck_heads")? {
        ensure!(!db.table_exists(None, "n3_rechecks")?, "补验进度表缺失。");
        return Ok(0);
    }
    // A single read snapshot prevents a concurrent commit from looking
    // like a missing or replaced last record.
    let (head, last) = db.query_row(
        "SELECT h.height,h.hash,r.height,r.hash FROM (SELECT ?1 AS magic) m
        LEFT JOIN n3_recheck_heads h ON h.magic=m.magic
        LEFT JOIN n3_rechecks r ON r.magic=m.magic AND r.height=(
           SELECT MAX(height) FROM n3_rechecks WHERE magic=?1)",
        [magic],
        |r| {
            Ok((
                (r.get::<_, Option<u32>>(0)?, r.get::<_, Option<String>>(1)?),
                (r.get::<_, Option<u32>>(2)?, r.get::<_, Option<String>>(3)?),
            ))
        },
    )?;
    ensure!(head == last, "补验进度与末条记录不符，请检查本地区块库。");
    Ok(head.0.unwrap_or_default())
}

// If a process stopped between committing the evidence and retiring
// a workspace hold, revisit the affected height without rewriting evidence.
fn progress(repo: &Repository, db: &Connection, magic: u32) -> Result<u32> {
    let physical = frontier(db, magic)?;
    Ok(repo
        .cache_conflict(magic)?
        .map_or(physical, |held| physical.min(held.height - 1)))
}

/// A failure that retrying cannot clear: the target is no longer in the local
/// block cache, so the job can never advance. The monitor says so instead of
/// promising a retry that will fail the same way every round.
#[derive(Debug)]
pub(crate) struct Unrecoverable(pub(crate) &'static str);

impl std::fmt::Display for Unrecoverable {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for Unrecoverable {}

fn snapshot(repo: &Repository, magic: u32, limit: Option<u32>) -> Result<(u32, Tip)> {
    match cache_database_state(repo)? {
        CacheDatabaseState::File => {}
        CacheDatabaseState::Missing => {
            return Err(anyhow::Error::new(Unrecoverable("尚无可补验的本地区块。")))
        }
        CacheDatabaseState::NotFile => {
            return Err(anyhow::Error::new(Unrecoverable(
                "共享区块库路径不是普通文件。",
            )))
        }
    }
    let mut db = reader(repo)?;
    let tx = db.transaction()?;
    let Some(tip) = tip_at(&tx, magic, limit.unwrap_or(u32::MAX))? else {
        return Err(anyhow::Error::new(Unrecoverable("该网络暂无缓存。")));
    };
    if tip.height == 0 || limit.is_some_and(|h| h != tip.height) {
        return Err(anyhow::Error::new(Unrecoverable(
            "目标高度尚未缓存或只有创世块。",
        )));
    }
    Ok((progress(repo, &tx, magic)?, tip))
}

/// Only the source node may see this projection via node-scoped diagnosis.
/// Keep names, RPC errors, hashes and identifiers in the workspace view.
pub(crate) fn diagnostic(
    repo: &Repository,
    node: &NodeConfig,
    actions: &mut Vec<String>,
) -> Result<Value> {
    let Some(job) = repo
        .backfill_jobs()?
        .into_iter()
        .find(|job| job.source_id == node.id)
    else {
        return Ok(Value::Null);
    };
    let (through, unavailable) = match snapshot(repo, job.magic, Some(job.target)) {
        Ok((height, tip)) if height <= job.target && tip.hash == job.hash => (Some(height), None),
        Ok(_) => (
            None,
            Some("补验进度或目标区块哈希与任务记录不一致".to_string()),
        ),
        Err(error) => (None, Some(format!("{error:#}"))),
    };
    let enabled = repo.load_rpc_health_monitor_policy()?.enabled;
    let failed = repo.backfill_failure(&job)?.is_some();
    let (status, notice) = if let Some(reason) = unavailable {
        (
            "unavailable",
            format!("本地补验进度或目标无法核实：{reason}。请检查共享区块库。"),
        )
    } else if through == Some(job.target) {
        ("finishing", "目标已核验，等待管理器结束任务。".to_string())
    } else if !enabled {
        ("paused", "RPC 监控已关闭，历史补验暂停。".to_string())
    } else if !node.status.is_running() {
        ("stopped", "历史补验等待本节点启动。".to_string())
    } else if failed {
        (
            "retrying",
            "上次补验未完成，请检查历史状态服务及区块库巡检告警。".to_string(),
        )
    } else {
        ("scheduled", "历史补验已排队。".to_string())
    };
    if repo.backfill_job(job.magic)?.as_ref() != Some(&job) {
        return Ok(Value::Null);
    }
    actions.push(format!(
        "{notice}目标高度 {}。输入「区块库补验进度」查看详情。",
        job.target
    ));
    Ok(
        json!({"status":status,"through":through,"target":job.target,
        "remaining":through.map(|h|job.target-h),"monitor_enabled":enabled,"last_attempt_failed":failed}),
    )
}

pub(crate) fn overview(repo: &Repository, node: &NodeConfig) -> Result<Value> {
    let magic = network(repo, node)?;
    let job = repo.backfill_job(magic)?;
    let policy = repo.load_rpc_health_monitor_policy()?;
    let (height, through) = if path(repo)?.try_exists()? {
        let mut db = reader(repo)?;
        let tx = db.transaction()?;
        let tip = tip_at(&tx, magic, u32::MAX)?;
        if let Some(tip) = &tip {
            ensure!(
                public_genesis(node).is_none_or(|g| g == tip.genesis),
                "缓存创世块与所选网络不符。"
            );
        }
        (tip.map_or(0, |t| t.height), progress(repo, &tx, magic)?)
    } else {
        (0, 0)
    };
    ensure!(
        through <= height,
        "补验记录高于本地区块库，请检查缓存完整性。"
    );
    let mut text = format!("历史补验 · 已记录至高度 {through} · 缓存高度 {height}。");
    let (conflict, held_heights) = repo.cache_conflict_window(magic)?;
    if let Some(pin) = &conflict {
        text.push_str(&format!(
            "\n待复核冲突高度（最多 64 个）{held_heights:?}。以下为最早一处的首次记录。"
        ));
        text.push_str(&format!(
            "\n{}\n本地哈希 {}\n在线哈希 {}\n原始根 {}\n在线根 {}",
            pin.summary(),
            pin.local_hash,
            pin.live_hash,
            pin.local_root.as_deref().unwrap_or("未留存"),
            pin.live_root
        ));
    }
    let mut active = Value::Null;
    if let Some(job) = job {
        let source = repo.node_by_name_or_id(&job.source_id)?;
        let w = repo.cache_witness(magic)?.context("区块库见证配置缺失。")?;
        let peer = repo.node_by_name_or_id(&w.node_id)?;
        let failure = repo.backfill_failure(&job)?;
        let state = if height < job.target {
            "缓存缺失或低于固定目标，请核查共享区块库"
        } else if through == job.target {
            "目标已核验，等待任务结束"
        } else if !policy.enabled {
            "监控关闭，已暂停"
        } else if !source.status.is_running() || !peer.status.is_running() {
            "等待两端启动"
        } else if failure.is_some() {
            "上次未完成，等待重试"
        } else {
            "等待下一轮巡检"
        };
        let remaining = job.target.saturating_sub(through);
        text.push_str(&format!(
            "\n{} ↔ {} · 目标 {} · 还需 {remaining} 块 · {state}。",
            source.name, peer.name, job.target
        ));
        if let Some(reason) = &failure {
            text.push_str(&format!("\n{reason}"));
        }
        text.push_str("\n用「停止区块库补验」取消任务并保留证据。");
        active = json!({"target":job.target,"target_hash":job.hash,"remaining":remaining,"source_id":source.id,"witness_id":peer.id,"failure":failure,"state":state});
    } else if height > through {
        text.push_str(
            "\n用「补验区块库」检查下一批，或「启动区块库补验」在后台补验至当前缓存高度。",
        );
    }
    Ok(
        json!({"magic":magic,"cached":height,"through":through,"next":(through<height).then(||through+1),
        "blocked":conflict.is_some(),"conflict_heights":held_heights,"first_conflict":conflict,"job":active,"monitor_enabled":policy.enabled,"summary":text}),
    )
}

impl Plan {
    pub fn prepare(
        repo: &Repository,
        node: &NodeConfig,
        action: Action,
        limit: Option<u32>,
    ) -> Result<Self> {
        let magic = network(repo, node)?;
        let before = repo.backfill_job(magic)?;
        ensure!(
            limit.is_none() || action != Action::Stop,
            "停止区块库补验无需高度。"
        );
        ensure!(
            before.is_some() == (action == Action::Stop),
            "当前任务状态不允许此操作，请查看「区块库补验进度」。"
        );
        let witness = repo.cache_witness(magic)?.context("请先设置区块库见证。")?;
        let peer = repo.node_by_name_or_id(&witness.node_id)?;
        let (through, target) = if let Some(job) = &before {
            // Cancellation must work even when the cache is missing.
            (
                0,
                Tip {
                    magic,
                    height: job.target,
                    hash: job.hash.clone(),
                    genesis: witness.genesis.clone(),
                    bytes: 0,
                    transactions: 0,
                },
            )
        } else {
            ensure!(
                node.id != peer.id
                    && node.rpc_port != 0
                    && node.rpc_port != peer.rpc_port
                    && network(repo, &peer)? == magic,
                "请选择与见证不同且启用 RPC 的同网来源。"
            );
            if action == Action::Run {
                ensure!(
                    node.status.is_running() && peer.status.is_running(),
                    "请先启动补验来源和见证。"
                );
            }
            let (through, target) = snapshot(repo, magic, limit)?;
            ensure!(
                target.genesis == witness.genesis,
                "共享区块库创世块与见证绑定不符。"
            );
            ensure!(through < target.height, "目标高度已完成补验。");
            (through, target)
        };
        Ok(Self {
            action,
            before,
            through,
            target,
            witness,
            peer,
        })
    }

    pub fn summary(&self, node: &NodeConfig) -> String {
        let end = self.target.height;
        if self.action == Action::Stop {
            return format!(
                "停止网络 {} 补验至高度 {end} 的任务，保留所有已提交的补验证据。",
                self.target.magic
            );
        }
        let mode = if self.action == Action::Run {
            "本次最多核验 64 块"
        } else {
            "开启 RPC 监控后分批执行，达到目标即停止"
        };
        format!("历史补验 · {} ↔ {} · 网络 {}\n从高度 {} 继续，目标 {end} · {mode}。逐块复查本地数据与两端执行结果，不改写原始区块和已有检查点，不切换路由。",node.name,self.peer.name,self.target.magic,self.through+1)
    }

    pub fn apply(&self, repo: &Repository, node: &NodeConfig) -> Result<Value> {
        let mut summary = self.summary(node);
        if let Some(job) = &self.before {
            ensure!(repo.finish_backfill(job)?, "补验任务已变化。");
        } else {
            let (through, tip) = snapshot(repo, self.target.magic, Some(self.target.height))?;
            ensure!(
                tip == self.target && through == self.through,
                "补验进度或目标已变化，请重新确认。"
            );
            let job = Job {
                magic: tip.magic,
                source_id: node.id.clone(),
                generation: self.witness.generation.clone(),
                target: tip.height,
                hash: tip.hash,
                id: uuid::Uuid::new_v4().to_string(),
            };
            if self.action == Action::Run {
                let end = match step(repo, node, &job, false, Some(self)) {
                    Ok(end) => end,
                    Err(error) => return Err(record_critical_refusal(repo, node, error)),
                };
                let pending = repo.cache_conflict(job.magic)?;
                let mut text = format!(
                    "历史补验通过 · 高度 {} 至 {end} · 目标 {}。",
                    through + 1,
                    job.target
                );
                if let Some(pin) = &pending {
                    text.push_str(&format!("\n{}", pin.summary()));
                }
                if let Some(note) = journal(repo, node, EventKind::BlockCacheReviewed, text.clone())
                {
                    text.push_str(&note);
                }
                return Ok(
                    json!({"from":through+1,"through":end,"target":job.target,"remaining":job.target-end,"blocked":pending.is_some(),"first_conflict":pending,"summary":text}),
                );
            }
            repo.start_backfill(&job, node, &self.witness, &self.peer)?;
        }
        if let Some(note) = journal(
            repo,
            node,
            EventKind::BlockCachePolicyChanged,
            summary.clone(),
        ) {
            summary.push_str(&note);
        }
        Ok(
            json!({"summary":summary,"active":self.action==Action::Start,"target":self.target.height}),
        )
    }
}

/// Journal a live-pair refusal before the error is returned to the operator.
///
/// The refusal stopped the whole batch; that fact belongs in the critical
/// journal. When the journal itself refuses the write, the returned error
/// keeps the refusal and says the entry is missing rather than looking as
/// though the record exists.
fn record_critical_refusal(
    repo: &Repository,
    node: &NodeConfig,
    error: anyhow::Error,
) -> anyhow::Error {
    let Some(message) = error
        .downcast_ref::<admission::Refusal>()
        .filter(|refusal| refusal.evidence["live_pair_agrees"] == true)
        .map(ToString::to_string)
    else {
        return error;
    };
    match repo.record_event(NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::BlockCacheReviewed,
        severity: EventSeverity::Critical,
        message,
    }) {
        Ok(_) => error,
        Err(write_error) => {
            log::warn!(
                "could not record the critical block cache refusal for {}: {write_error}",
                node.id
            );
            anyhow::anyhow!(
                "{error}\n审计事件未能记录：区块库补验拒绝原因未能写入事件日志（{write_error}）。"
            )
        }
    }
}

#[derive(PartialEq, Eq)]
struct Row {
    tip: Tip,
    digest: String,
    original: Option<Option<String>>,
}

fn stage(db: &Connection, magic: u32, from: u32, end: u32) -> Result<Vec<Row>> {
    let parent = tip_at(db, magic, from - 1)?
        .filter(|t| t.height == from - 1)
        .context("缺少补验起点的父区块。")?;
    if from > 1 {
        checkpoint::reference(db, &parent)?;
    }
    let mut header = cached_header(db, &parent)?;
    let mut bytes = parent.bytes;
    let mut txs = parent.transactions;
    let mut out = Vec::new();
    let mut query = db.prepare(
        "SELECT b.height,b.hash,b.payload,b.digest,b.total_bytes,b.total_transactions,c.hash,c.root
        FROM n3_blocks b LEFT JOIN n3_checkpoints c ON c.magic=b.magic AND c.height=b.height
        WHERE b.magic=?1 AND b.height BETWEEN ?2 AND ?3 ORDER BY b.height",
    )?;
    let mut rows = query.query(params![magic, from, end])?;
    for height in from..=end {
        let row = rows
            .next()?
            .with_context(|| format!("缺少高度 {height} 的本地区块。"))?;
        let hash: String = row.get(1)?;
        let raw: Vec<u8> = row.get(2)?;
        let digest: String = row.get(3)?;
        ensure!(
            row.get::<_, u32>(0)? == height && digest == sha256_hex(&raw),
            "高度 {height} 的本地区块缺失或摘要不一致。"
        );
        let (next, n) = checked(&raw, height, &hash, magic, Some(&header))
            .with_context(|| format!("高度 {height} 的本地区块无效。"))?;
        header = next;
        bytes = bytes
            .checked_add(raw.len() as u64)
            .context("Cache size overflow")?;
        txs = txs
            .checked_add(n as u64)
            .context("Transaction count overflow")?;
        ensure!(
            row.get::<_, u64>(4)? == bytes && row.get::<_, u64>(5)? == txs,
            "高度 {height} 的累计统计不符。"
        );
        let original = if let Some(saved) = row.get::<_, Option<String>>(6)? {
            ensure!(saved == hash, "高度 {height} 的原始检查点与缓存哈希不符。");
            Some(row.get(7)?)
        } else {
            None
        };
        out.push(Row {
            tip: Tip {
                magic,
                genesis: parent.genesis.clone(),
                height,
                hash,
                bytes,
                transactions: txs,
            },
            digest,
            original,
        });
        if bytes - parent.bytes >= 8 * 1024 * 1024 {
            break;
        }
    }
    Ok(out)
}

fn step(
    repo: &Repository,
    node: &NodeConfig,
    job: &Job,
    automatic: bool,
    manual: Option<&Plan>,
) -> Result<u32> {
    let magic = network(repo, node)?;
    ensure!(
        job.magic == magic && node.id == job.source_id,
        "补验来源发生变化。"
    );
    let (through, tip) = snapshot(repo, magic, Some(job.target))?;
    ensure!(
        tip.hash == job.hash && through <= job.target,
        "补验目标已变化，暂停核验。"
    );
    if through == job.target {
        return Ok(through);
    }
    let witness = repo
        .cache_witness(magic)?
        .filter(|w| w.generation == job.generation)
        .context("见证已变化，暂停补验。")?;
    ensure!(
        node.status.is_running() && node.rpc_port != 0,
        "等待补验来源启动并启用 RPC。"
    );
    let (_, live, genesis) = chain_identity(node, Some(magic))?;
    ensure!(genesis == tip.genesis, "来源创世块不匹配。");
    let pair = Pair::open(repo, node, magic, &genesis, Some(witness))?.context("缺少补验见证。")?;
    ensure!(
        manual.is_none_or(|m| m.through == through && m.peer == pair.peer),
        "补验进度或见证进程已变化。"
    );
    let end = through
        .saturating_add(64)
        .min(job.target)
        .min(pair.height)
        .min(u32::try_from(live)?);
    ensure!(end > through, "等待两端同步至高度 {}。", through + 1);
    let from = through + 1;
    // data_version is meaningful only on this connection. Avoid repeating
    // block signature verification under the write lock on an unchanged DB.
    let mut db = writer(repo)?;
    let version = |db: &Connection| db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0));
    let before = version(&db)?;
    let staged = stage(&db, magic, from, end)?;
    let tips = staged.iter().map(|r| &r.tip).collect::<Vec<_>>();
    let answers = pair.compare(repo, node, &tips, true)?;
    let last = tips.last().context("缺少待补验区块。")?.height;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        progress(repo, &tx, magic)? == through
            && tip_at(&tx, magic, job.target)?.as_ref() == Some(&tip)
            && (version(&tx)? == before || stage(&tx, magic, from, last)? == staged),
        "补验期间本地区块或进度已变化，本批未提交。"
    );
    let mut conflicts = Vec::new();
    let mut baselines = Vec::with_capacity(staged.len());
    for (row, (_, hash, root)) in staged.iter().zip(&answers) {
        let baseline = match &row.original {
            None => 0,
            Some(None) => 1,
            Some(Some(_)) => 2,
        };
        baselines.push(baseline);
        let old = row.original.as_ref().and_then(Option::as_ref);
        if row.tip.hash != *hash || old.is_some_and(|r| r != root) {
            conflicts.push(Conflict {
                magic,
                genesis: genesis.clone(),
                height: row.tip.height,
                local_hash: row.tip.hash.clone(),
                local_root: old.cloned(),
                live_hash: hash.clone(),
                live_root: root.clone(),
                baseline,
            });
        }
    }
    if conflicts.is_empty() {
        let physical = frontier(&tx, magic)?;
        if physical >= from {
            read(&tx, magic, from, physical.min(last), |p| {
                let (_, hash, root) = &answers[(p.height - from) as usize];
                ensure!(
                    p.hash == *hash && p.root == *root,
                    "高度 {} 的已提交补验证据与本轮结果不一致。",
                    p.height
                );
                Ok(())
            })?;
        }
        let mut insert=tx.prepare("INSERT INTO n3_rechecks(magic,height,hash,root,digest,baseline,source_id,client,version,witness_id,witness_client,witness_version)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)")?;
        for ((row, (h, hash, root)), baseline) in staged.iter().zip(&answers).zip(&baselines) {
            if row.tip.height <= physical {
                continue;
            }
            insert.execute(params![
                magic,
                h,
                hash,
                root,
                row.digest,
                baseline,
                node.id,
                node.node_type.to_string(),
                node.runtime_version,
                pair.peer.id,
                pair.peer.node_type.to_string(),
                pair.peer.runtime_version
            ])?;
        }
        if last > physical {
            tx.execute(
                "INSERT INTO n3_recheck_heads(magic,height,hash) VALUES(?1,?2,?3)
                ON CONFLICT(magic) DO UPDATE SET height=excluded.height,hash=excluded.hash",
                params![magic, last, tips.last().context("缺少末块。")?.hash],
            )?;
        }
    }
    let mut cleared = 0;
    repo.publish_cache_batch(
        magic,
        node,
        Some((&pair.config, &pair.peer)),
        None,
        |workspace| {
            ensure!(
                repo.backfill_job(magic)?.as_ref() == automatic.then_some(job),
                "补验任务已取消或变化。"
            );
            ensure!(
                !automatic || repo.load_rpc_health_monitor_policy()?.enabled,
                "监控已关闭。"
            );
            if conflicts.is_empty() {
                cleared = cache_conflicts::release(workspace, magic, &genesis, from, &baselines)?;
                tx.commit()?;
            } else {
                for conflict in &conflicts {
                    conflict.retain(workspace)?;
                }
            }
            Ok(())
        },
    )?;
    if let Some(held) = conflicts.first() {
        let mut issue = admission::Refusal::local(
            tips[(held.height - from) as usize],
            held.problem() == "state_root",
            node.node_type != pair.peer.node_type,
            true,
        );
        issue.evidence["held_heights"] = json!(conflicts.len());
        return Err(anyhow::Error::msg(issue));
    }
    if cleared > 0 {
        let _ = journal(repo,node,EventKind::BlockCacheReviewed,format!("网络 {magic} 高度 {from} 至 {last} 双节点补验通过，解除 {cleared} 处历史冲突限制。"));
    }
    Ok(last)
}

#[cfg(test)]
#[path = "../../../tests/unit/core/block_cache_backfill.rs"]
mod tests;
