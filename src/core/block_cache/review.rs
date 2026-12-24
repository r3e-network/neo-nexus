//! Compare running nodes with retained batch boundaries, including those
//! whose original source is offline. Failures survive node and manager restarts.
use super::*;
use crate::core::chain_comparison::checkpoint_reader;
use serde::Deserialize;
use std::collections::BTreeSet;
mod corroboration;
mod protection;
pub(crate) use protection::protect;

const LIMIT: usize = 8;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Problem {
    DifferentGenesis,
    DifferentBlock,
    DifferentState,
    ConflictingRecords,
    MissingState,
    MissingCheckpoint,
    Behind,
    Unavailable,
}

impl Problem {
    fn critical(self) -> bool {
        matches!(
            self,
            Self::DifferentGenesis
                | Self::DifferentBlock
                | Self::DifferentState
                | Self::ConflictingRecords
        )
    }
    fn advice(self) -> &'static str {
        match self {
            Self::DifferentGenesis => "创世块不一致，核对网络和私链成员。",
            Self::DifferentBlock => "区块哈希不一致，核对分叉和独立见证节点。",
            Self::DifferentState => "同块状态根不一致，保留两份数据库，核对交易回执和协议版本。",
            Self::ConflictingRecords => {
                "原始检查点与补验记录同块状态根不一致，保留本地区块库和副本报告，检查数据完整性。"
            }
            Self::MissingState => "缺少历史状态根，检查状态服务及历史保留范围。",
            Self::MissingCheckpoint => "检查点缺失或数据损坏，请核对本机区块库。",
            Self::Behind => "节点高度回退，等待同步后复核原异常高度。",
            Self::Unavailable => "无法完成 RPC 读取，检查连接、索引及响应时间。",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Issue {
    height: u32,
    problem: Problem,
    #[serde(default)]
    requires_root: bool,
    source: Option<String>,
    expected_hash: Option<String>,
    actual_hash: Option<String>,
    expected_root: Option<String>,
    actual_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rechecked_root: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Review {
    pub node_id: String,
    pub magic: u32,
    pub revision: u64,
    genesis: String,
    client: String,
    version: String,
    checked_at_unix: u64,
    live_height: u32,
    cache_height: u32,
    sampled: Vec<u32>,
    independent_matches: usize,
    self_matches: usize,
    hash_only: usize,
    next_height: u32,
    issues: Vec<Issue>,
    #[serde(default)]
    corroboration: Option<corroboration::Corroboration>,
}

impl Review {
    pub fn json(&self) -> Result<serde_json::Value> {
        let mut value = serde_json::to_value(self)?;
        value["verified"] = json!(self.verified());
        value["blocked"] = json!(!self.clear());
        Ok(value)
    }
    pub fn clear(&self) -> bool {
        self.issues.is_empty()
    }
    pub fn verified(&self) -> bool {
        self.clear()
            && self.independent_matches > 0
            && self.hash_only == 0
            && self.self_matches == 0
    }
    pub fn severity(&self) -> EventSeverity {
        if self.issues.iter().any(|i| i.problem.critical()) {
            EventSeverity::Critical
        } else if !self.clear() || self.hash_only > 0 {
            EventSeverity::Warning
        } else {
            EventSeverity::Info
        }
    }
    pub fn require_clear(&self, genesis: &str) -> Result<()> {
        ensure!(
            self.genesis == genesis,
            "Stored cache review belongs to a different genesis"
        );
        if let Some(issue) = self.issues.first() {
            anyhow::bail!(
                "区块库巡检尚未通过，节点 {} 高度 {}。{} 请执行「巡检区块库」复核。",
                self.node_id,
                issue.height,
                issue.problem.advice()
            );
        }
        Ok(())
    }
    pub fn summary(&self) -> String {
        let mut lines=vec![format!("{} {} · 区块库巡检 · 在线高度 {} · 缓存高度 {}\n本轮检查点 {:?} · 独立一致 {} · 同源复查 {} · 仅哈希一致 {} · 待处理 {}",
            self.client,self.version,self.live_height,self.cache_height,self.sampled,self.independent_matches,self.self_matches,self.hash_only,self.issues.len())];
        for issue in &self.issues {
            lines.push(format!(
                "高度 {} · {} 来源 {}",
                issue.height,
                issue.problem.advice(),
                issue.source.as_deref().unwrap_or("未知")
            ));
            if issue.problem == Problem::DifferentState {
                if let Some(source) = issue.source.as_ref().filter(|s| **s != self.node_id) {
                    lines.push(format!(
                        "来源在线时可选用「核验交易 {} 0 {}」。",
                        issue.height, source
                    ));
                }
            }
        }
        if let Some(other) = &self.corroboration {
            lines.push(other.summary());
        }
        if !self.clear() {
            lines.push(
                "已暂停从该节点追加区块，以及涉及该节点的路由核验和双节点交易复核。修复后执行「巡检区块库」。".into(),
            );
        }
        if self.hash_only > 0 {
            lines.push("部分来源未留存状态根，无法核验这些检查点的执行结果。".into());
        }
        lines.join("\n")
    }
    pub fn incident(&self) -> serde_json::Value {
        json!({"network":self.magic,"live_height":self.live_height,"cache_height":self.cache_height,
            "corroboration":self.corroboration.as_ref().map(|c|c.incident()),
            "hash_only":self.hash_only,"issues":self.issues.iter().map(|i|json!({"height":i.height,"problem":i.problem})).collect::<Vec<_>>()})
    }
    fn changed(&self, old: Option<&Self>) -> bool {
        old.is_none_or(|r| {
            r.issues != self.issues
                || r.corroboration != self.corroboration
                || (r.hash_only > 0) != (self.hash_only > 0)
        })
    }
}

pub(crate) fn combined(
    repo: &Repository,
    magic: u32,
    report: Option<&Review>,
) -> Result<Option<serde_json::Value>> {
    let mut out = report.map(Review::json).transpose()?;
    if let Some(pin) = repo.cache_conflict(magic)? {
        let row = out.get_or_insert_with(|| json!({"magic":magic,"sampled":[],"issues":[]}));
        row["blocked"] = json!(true);
        row["verified"] = json!(false);
        row["network_conflict"] = json!(pin);
    }
    Ok(out)
}

pub(crate) fn saved(repo: &Repository, node: &NodeConfig) -> Result<Option<serde_json::Value>> {
    let magic = network(repo, node)?;
    combined(repo, magic, repo.cache_review(&node.id, magic)?.as_ref())
}

pub(crate) fn available(repo: &Repository) -> Result<bool> {
    Ok(cache_database_state(repo)? == CacheDatabaseState::File)
}

fn point(db: &Connection, magic: u32, height: u32) -> Result<(Tip, checkpoint::Reference)> {
    let tip = tip_at(db, magic, height)?
        .filter(|t| t.height == height)
        .context("Missing cached height")?;
    cached_header(db, &tip)?;
    let saved = checkpoint::reference(db, &tip)?;
    Ok((tip, saved))
}

// Always revisit unresolved heights. Reserve one slot for the most recent
// comparable point, then walk older boundaries in ascending cyclic order.
fn schedule(
    db: &Connection,
    magic: u32,
    live: u32,
    cached: u32,
    old: Option<&Review>,
) -> Result<(BTreeSet<u32>, u32)> {
    let mut heights = BTreeSet::new();
    let mut next = 0;
    if let Some(prior) = old {
        heights.extend(prior.issues.iter().map(|i| i.height));
        next = prior.next_height;
    }
    ensure!(heights.len() <= LIMIT, "Invalid saved review");
    let limit = live.min(cached);
    let marker = backfill::frontier(db, magic)?.min(limit);
    let newest: Option<u32> = if live >= cached {
        Some(cached)
    } else {
        db.query_row(
            "SELECT MAX(height) FROM n3_checkpoints WHERE magic=?1 AND height<=?2",
            params![magic, limit],
            |row| row.get(0),
        )?
    };
    let newest = newest.max((marker > 0).then_some(marker));
    if let Some(h) = newest.filter(|_| heights.len() < LIMIT) {
        heights.insert(h);
    }
    if heights.len() < LIMIT {
        // Visit each expected height, including holes. Avoid sorting or
        // scanning a potentially multi-million-row supplemental prefix.
        let mut query = db.prepare("SELECT height FROM n3_checkpoints WHERE magic=?1 AND height BETWEEN ?2 AND ?3 ORDER BY height LIMIT 9")?;
        let tail = if marker > 0 {
            u64::from(next).max(u64::from(marker) + 1)
        } else {
            u64::from(next)
        };
        let rows = query.query_map(params![magic, tail, limit], |row| row.get::<_, u32>(0))?;
        let prefix = next.max(1)..=marker;
        next = 0;
        for item in prefix.map(Ok).chain(rows) {
            let h = item?;
            if heights.len() == LIMIT {
                next = h;
                break;
            }
            heights.insert(h);
        }
    }
    ensure!(!heights.is_empty(), "尚未到达首个缓存检查点。");
    Ok((heights, next))
}

fn scheduled_tip(repo: &Repository, node: &NodeConfig) -> Result<Option<Tip>> {
    if node.network != Network::Private || node.node_type.family() != ChainFamily::NeoN3 {
        return status(repo, node);
    }
    // An unmanaged private node has no checkpoint namespace. A broken
    // registration is still a failed review, not an absent one.
    let Some(magic) = repo.with_health_snapshot(|reader| reader.lab_magic(node))? else {
        return Ok(None);
    };
    status_for(repo, node, magic)
}

pub(crate) fn scheduled(repo: &Repository, node: &NodeConfig) -> Result<Option<(Review, bool)>> {
    let Some(cache) = scheduled_tip(repo, node)? else {
        return Ok(None);
    };
    let previous = repo.cache_review(&node.id, cache.magic)?;
    review_tip(repo, node, cache, previous, false).map(Some)
}

pub(crate) fn run(repo: &Repository, node: &NodeConfig, manual: bool) -> Result<(Review, bool)> {
    let magic = network(repo, node)?;
    let previous = repo.cache_review(&node.id, magic)?;
    let cache = status_for(repo, node, magic)?.context("当前网络没有缓存。")?;
    review_tip(repo, node, cache, previous, manual)
}

fn review_tip(
    repo: &Repository,
    node: &NodeConfig,
    cache: Tip,
    previous: Option<Review>,
    manual: bool,
) -> Result<(Review, bool)> {
    let magic = cache.magic;
    let (_, height, genesis) = chain_identity(node, Some(magic))?;
    let live_height = u32::try_from(height)?;
    let db = reader(repo)?;
    let (heights, next_height) =
        schedule(&db, magic, live_height, cache.height, previous.as_ref())?;
    let mut report = Review {
        node_id: node.id.clone(),
        magic,
        client: node.node_type.to_string(),
        version: node.runtime_version.clone(),
        revision: previous
            .as_ref()
            .map_or(0, |r| r.revision)
            .checked_add(1)
            .context("Review counter overflow")?,
        checked_at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
        genesis: cache.genesis,
        live_height,
        cache_height: cache.height,
        sampled: Vec::new(),
        independent_matches: 0,
        self_matches: 0,
        hash_only: 0,
        next_height,
        issues: Vec::new(),
        corroboration: None,
    };
    let read = checkpoint_reader(Duration::from_secs(8));
    for h in heights {
        report.sampled.push(h);
        let mut issue = Issue {
            height: h,
            problem: Problem::MissingCheckpoint,
            requires_root: previous.as_ref().is_some_and(|p| {
                p.issues.iter().any(|i| {
                    i.height == h
                        && (i.requires_root
                            || i.expected_root.is_some()
                            || i.problem == Problem::MissingState)
                })
            }),
            source: None,
            expected_hash: None,
            actual_hash: None,
            expected_root: None,
            actual_root: None,
            rechecked_root: None,
        };
        let (tip, saved) = match point(&db, magic, h) {
            Ok(point) => point,
            Err(err) => {
                if let Some(conflict) = err.downcast_ref::<backfill::ConflictingRoots>() {
                    issue.problem = Problem::ConflictingRecords;
                    issue.source = Some(conflict.source.clone());
                    issue.expected_hash = Some(conflict.hash.clone());
                    issue.expected_root = Some(conflict.original.clone());
                    issue.rechecked_root = Some(conflict.rechecked.clone());
                    issue.requires_root = true;
                    if h <= live_height && genesis == report.genesis {
                        if let Ok((hash, root)) = read(node, h) {
                            issue.actual_hash = Some(hash);
                            issue.actual_root = root;
                        }
                    }
                }
                report.issues.push(issue);
                continue;
            }
        };
        issue.source = Some(saved.source_id.clone());
        issue.expected_hash = Some(tip.hash);
        issue.expected_root = saved.root;
        issue.requires_root |= issue.expected_root.is_some();
        issue.problem = if report.genesis != genesis || tip.genesis != genesis {
            Problem::DifferentGenesis
        } else if h > live_height {
            Problem::Behind
        } else if let Ok((block, root)) = read(node, h) {
            issue.actual_hash = Some(block);
            issue.actual_root = root;
            if issue.expected_hash != issue.actual_hash {
                Problem::DifferentBlock
            } else if issue.expected_root.is_none() && !issue.requires_root {
                report.hash_only += 1;
                continue;
            } else if issue.expected_root.is_none() || issue.actual_root.is_none() {
                Problem::MissingState
            } else if issue.expected_root != issue.actual_root {
                Problem::DifferentState
            } else {
                if saved.source_id == node.id {
                    report.self_matches += 1;
                } else {
                    report.independent_matches += 1;
                }
                continue;
            }
        } else {
            Problem::Unavailable
        };
        report.issues.push(issue);
    }
    report.corroboration = corroboration::gather(repo, node, &report)?;
    let changed = report.changed(previous.as_ref());
    repo.save_cache_review(node, &report)?;
    if manual || (changed && (!report.clear() || report.hash_only > 0 || previous.is_some())) {
        repo.record_event(NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind: EventKind::BlockCacheReviewed,
            severity: report.severity(),
            message: report.summary(),
        })?;
    }
    Ok((report, changed))
}

#[cfg(test)]
#[path = "../../../tests/unit/core/cache_review.rs"]
mod tests;
