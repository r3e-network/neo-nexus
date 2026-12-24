//! One append-only database of N3 block bytes per workspace. Independent
//! clients can replay identical inputs without sharing mutable VM state.
pub(crate) mod admission;
pub(crate) mod backfill;
mod body;
mod checkpoint;
mod follow;
pub(crate) use follow::{Follow, Monitor, PolicyChange};
mod replay;
pub(crate) mod replica;
pub(crate) mod review;
use crate::{
    chain_state::ReadOnlyRpc,
    core::{
        chain_comparison::{chain_identity, public_genesis},
        consensus::Header,
    },
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    repository::Repository,
    rpc_health::node_rpc_endpoint,
    types::{ChainFamily, Network, NodeConfig},
    wallet::crypto::sha256_hex,
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
pub(crate) use checkpoint::verify;
pub(crate) use replay::{prepare, restore, Plan};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
pub(crate) struct Tip {
    pub magic: u32,
    pub genesis: String,
    pub height: u32,
    pub hash: String,
    pub bytes: u64,
    pub transactions: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct Progress {
    pub tip: Tip,
    pub source_height: u32,
    pub appended: u32,
    pub paired_blocks: u32,
    pub witness_height: Option<u32>,
    pub remaining: u32,
}

impl Tip {
    pub fn summary(&self) -> String {
        format!(
            "N3 共享区块库 · 网络 {} · 高度 {} · {} 笔交易 · 原始区块 {} 字节\n区块 {}",
            self.magic, self.height, self.transactions, self.bytes, self.hash
        )
    }
}

pub(crate) fn network(repo: &Repository, node: &NodeConfig) -> Result<u32> {
    ensure!(
        node.node_type.family() == ChainFamily::NeoN3,
        "当前区块库支持 Neo N3。"
    );
    if node.network == Network::Private {
        repo.lab_groups()?
            .get(&node.id)
            .copied()
            .context("私链需使用托管实验室。")
    } else {
        Ok(crate::config::network_magic(node.network))
    }
}

fn path(repo: &Repository) -> Result<PathBuf> {
    let path = repo
        .db_path()
        .parent()
        .context("Missing workspace")?
        .join("n3-blocks.sqlite3");
    ensure!(path != repo.db_path(), "Invalid block cache path");
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            anyhow::bail!("Invalid block cache path")
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => anyhow::bail!("无法检查共享区块库路径 {}（{error}）", path.display()),
    }
    Ok(path)
}

/// What the shared block-cache database path is on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CacheDatabaseState {
    Missing,
    File,
    NotFile,
}

fn classify_cache_database(
    path: &Path,
    metadata: std::io::Result<std::fs::Metadata>,
) -> Result<CacheDatabaseState> {
    match metadata {
        Ok(metadata) if metadata.is_file() => Ok(CacheDatabaseState::File),
        Ok(_) => Ok(CacheDatabaseState::NotFile),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(CacheDatabaseState::Missing)
        }
        Err(error) => anyhow::bail!("无法检查共享区块库 {}（{error}）", path.display()),
    }
}

/// Classify the shared block-cache database without folding a failed metadata
/// read into absence.
pub(crate) fn cache_database_state(repo: &Repository) -> Result<CacheDatabaseState> {
    let path = path(repo)?;
    classify_cache_database(&path, std::fs::symlink_metadata(&path))
}

/// Require the shared block-cache database to exist as a regular file.
///
/// Absence gets the caller's own message; a wrong kind or an uninspectable
/// path says which of those happened instead of reporting no cache.
pub(crate) fn require_cache_database(repo: &Repository, missing: &str) -> Result<()> {
    let path = path(repo)?;
    match classify_cache_database(&path, std::fs::symlink_metadata(&path))? {
        CacheDatabaseState::File => Ok(()),
        CacheDatabaseState::Missing => anyhow::bail!("{missing}"),
        CacheDatabaseState::NotFile => anyhow::bail!(
            "共享区块库 {} 存在但不是普通文件；请检查该路径。",
            path.display()
        ),
    }
}

/// Whether a chain database directory holds its `CURRENT` file, without
/// reading an uninspectable path as an incomplete database.
pub(crate) fn chain_database_file_exists(path: &Path) -> Result<bool> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => {
            anyhow::bail!("无法检查链数据库文件 {}（{error}）", path.display())
        }
    }
}
/// What a path entry is without following symbolic links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathEntryState {
    Missing,
    Directory,
    File,
    Symlink,
    Other,
}

fn classify_path_entry(
    path: &Path,
    metadata: std::io::Result<std::fs::Metadata>,
) -> Result<PathEntryState> {
    match metadata {
        Ok(metadata) if metadata.file_type().is_symlink() => Ok(PathEntryState::Symlink),
        Ok(metadata) if metadata.is_dir() => Ok(PathEntryState::Directory),
        Ok(metadata) if metadata.is_file() => Ok(PathEntryState::File),
        Ok(_) => Ok(PathEntryState::Other),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(PathEntryState::Missing),
        Err(error) => anyhow::bail!("无法检查路径 {}（{error}）", path.display()),
    }
}

pub(crate) fn path_entry_state(path: &Path) -> Result<PathEntryState> {
    classify_path_entry(path, std::fs::symlink_metadata(path))
}

fn reader(repo: &Repository) -> Result<Connection> {
    let db = Connection::open_with_flags(path(repo)?, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_secs(2))?;
    Ok(db)
}
fn writer(repo: &Repository) -> Result<Connection> {
    let db = Connection::open(path(repo)?)?;
    db.busy_timeout(Duration::from_secs(2))?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
        CREATE TABLE IF NOT EXISTS n3_blocks(
            magic INTEGER NOT NULL,height INTEGER NOT NULL,hash TEXT NOT NULL,
            payload BLOB NOT NULL,digest TEXT NOT NULL,
            total_bytes INTEGER NOT NULL,total_transactions INTEGER NOT NULL,
            PRIMARY KEY(magic,height)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS n3_recheck_heads(
            magic INTEGER PRIMARY KEY, height INTEGER NOT NULL CHECK(height>0),hash TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS n3_rechecks(
            magic INTEGER NOT NULL,height INTEGER NOT NULL CHECK(height>0),
            hash TEXT NOT NULL,root TEXT NOT NULL,digest TEXT NOT NULL,
            baseline INTEGER NOT NULL CHECK(baseline BETWEEN 0 AND 2),
            source_id TEXT NOT NULL,client TEXT NOT NULL,version TEXT NOT NULL,
            witness_id TEXT NOT NULL,witness_client TEXT NOT NULL,witness_version TEXT NOT NULL,
            CHECK(source_id<>witness_id),PRIMARY KEY(magic,height)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS n3_admissions(
            magic INTEGER NOT NULL,first_height INTEGER NOT NULL,last_height INTEGER NOT NULL,
            source_id TEXT NOT NULL,source_client TEXT NOT NULL,source_version TEXT NOT NULL,
            witness_id TEXT NOT NULL,witness_client TEXT NOT NULL,witness_version TEXT NOT NULL,
            CHECK(first_height>0 AND last_height>=first_height AND source_id<>witness_id),
            PRIMARY KEY(magic,last_height)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS n3_checkpoints(
            magic INTEGER NOT NULL,height INTEGER NOT NULL,hash TEXT NOT NULL,
            root TEXT,source_id TEXT NOT NULL,client TEXT NOT NULL,version TEXT NOT NULL,
            PRIMARY KEY(magic,height)) WITHOUT ROWID;",
    )?;
    Ok(db)
}
fn tip_at(db: &Connection, magic: u32, limit: u32) -> Result<Option<Tip>> {
    Ok(db
        .query_row(
            "SELECT height,hash,total_bytes,total_transactions,
        (SELECT hash FROM n3_blocks WHERE magic=?1 AND height=0)
        FROM n3_blocks WHERE magic=?1 AND height<=?2 ORDER BY height DESC LIMIT 1",
            params![magic, limit],
            |r| {
                Ok(Tip {
                    magic,
                    height: r.get(0)?,
                    hash: r.get(1)?,
                    bytes: r.get(2)?,
                    transactions: r.get(3)?,
                    genesis: r.get(4)?,
                })
            },
        )
        .optional()?)
}

pub(crate) fn status(repo: &Repository, node: &NodeConfig) -> Result<Option<Tip>> {
    status_for(repo, node, network(repo, node)?)
}

fn status_for(repo: &Repository, node: &NodeConfig, magic: u32) -> Result<Option<Tip>> {
    if !path(repo)?.try_exists()? {
        return Ok(None);
    }
    let tip = tip_at(&reader(repo)?, magic, u32::MAX)?;
    if let Some(head) = &tip {
        ensure!(
            public_genesis(node).is_none_or(|g| g == head.genesis),
            "Unexpected cached genesis"
        );
    }
    Ok(tip)
}

fn checked(
    raw: &[u8],
    height: u32,
    hash: &str,
    magic: u32,
    parent: Option<&Header>,
) -> Result<(Header, usize)> {
    ensure!(raw.len() <= 2_097_152, "Oversize N3 block");
    let (header, body) = Header::split_block(raw, height, hash)?;
    if let Some(parent) = parent {
        ensure!(header.time_ms > parent.time_ms, "Non-increasing timestamp");
        header.verify(parent, magic)?;
    }
    let count = body::verify(body, &raw[36..68])?;
    Ok((header, count))
}

fn cached_header(db: &Connection, tip: &Tip) -> Result<Header> {
    let (raw, digest): (Vec<u8>, String) = db.query_row(
        "SELECT payload,digest FROM n3_blocks WHERE magic=?1 AND height=?2",
        params![tip.magic, tip.height],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure!(
        sha256_hex(&raw) == digest,
        "Corrupt cache at height {}",
        tip.height
    );
    let (header, count) = checked(&raw, tip.height, &tip.hash, tip.magic, None)?;
    if tip.height == 0 {
        ensure!(
            tip.bytes == raw.len() as u64 && tip.transactions == count as u64,
            "创世块累计统计不符。"
        );
    }
    Ok(header)
}

fn journal(
    repo: &Repository,
    node: &NodeConfig,
    kind: EventKind,
    message: String,
) -> Option<String> {
    match repo.record_event(NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind,
        severity: EventSeverity::Info,
        message,
    }) {
        Ok(_) => None,
        Err(e) => {
            log::warn!("Unable to record block cache operation: {e}");
            Some(format!(" — the journal entry could not be recorded: {e}"))
        }
    }
}

pub(crate) fn append(repo: &Repository, node: &NodeConfig, count: u32) -> Result<Progress> {
    let guard = repo.cache_witness(network(repo, node)?)?;
    append_inner(repo, node, count, None, guard)
}

pub(crate) fn append_confirmed(
    repo: &Repository,
    node: &NodeConfig,
    count: u32,
    guard: Option<admission::Witness>,
) -> Result<Progress> {
    ensure!(
        repo.cache_witness(network(repo, node)?)? == guard,
        "区块库见证已变化，请重新确认。"
    );
    append_inner(repo, node, count, None, guard)
}

fn append_inner(
    repo: &Repository,
    node: &NodeConfig,
    count: u32,
    follow: Option<&Follow>,
    expected: Option<admission::Witness>,
) -> Result<Progress> {
    ensure!((1..=4096).contains(&count), "每轮可追加 1 至 4096 块。");
    let magic = network(repo, node)?;
    if let Some(policy) = follow {
        ensure!(
            policy.magic == magic && policy.node_id == node.id,
            "Cache source changed"
        );
    }
    repo.require_clear_cache(magic)?;
    let (id, tip, genesis) = chain_identity(node, Some(magic))?;
    if let Some(review) = repo.cache_review(&node.id, magic)? {
        review.require_clear(&genesis)?;
    }
    let source_height = u32::try_from(tip)?;
    let pair = admission::Pair::open(repo, node, magic, &genesis, expected)?;
    ensure!(id == u64::from(magic), "Wrong chain");
    let endpoint = node_rpc_endpoint(node);
    let timeout = Duration::from_secs(4);
    let rpc = ReadOnlyRpc::new(timeout);
    let hash_at = |height: u32| -> Result<String> {
        let value = rpc
            .read(
                &endpoint,
                ChainFamily::NeoN3,
                "getblockhash",
                json!([height]),
                timeout,
            )
            .map_err(|_| anyhow::anyhow!("Cannot read indexed hash at {height}"))?;
        let hash = value
            .as_str()
            .context("Missing indexed hash")?
            .trim_start_matches("0x");
        ensure!(
            hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid block hash"
        );
        Ok(format!("0x{}", hash.to_ascii_lowercase()))
    };
    let mut db = writer(repo)?;
    let mut previous = tip_at(&db, magic, u32::MAX)?;
    if let Some(last) = &previous {
        ensure!(
            last.genesis == genesis && last.height <= source_height,
            "源节点落后或缓存检查点不一致。请先核对网络、区块和同步进度。"
        );
        checkpoint::confirm_source(&db, node, last)?;
        if let Some(p) = &pair {
            ensure!(
                p.height >= last.height,
                "区块库见证高度 {} 低于已存高度 {}，暂停追加。",
                p.height,
                last.height
            );
            checkpoint::confirm_source(&db, &p.peer, last)
                .context("区块库见证无法复核现有检查点。")?;
        }
    }
    let mut parent = previous
        .as_ref()
        .map(|p| cached_header(&db, p))
        .transpose()?;
    let mut current = previous.clone().unwrap_or(Tip {
        magic,
        genesis: genesis.clone(),
        height: 0,
        hash: genesis.clone(),
        bytes: 0,
        transactions: 0,
    });
    let witness_height = pair.as_ref().map(|p| p.height);
    let common = source_height.min(witness_height.unwrap_or(source_height));
    let end = common.min(current.height.saturating_add(count));
    if end <= current.height && source_height != current.height {
        // Only a configured witness can hold `end` at the cached tip: without
        // one `common` is the source height, and an earlier check has already
        // refused a source that is behind the cache. Naming the witness and
        // both heights says which node to wait for, instead of leaving the
        // operator to guess from a refusal that named nobody.
        match pair.as_ref() {
            Some(witness) => anyhow::bail!(
                "区块库见证 {} 尚未追上新增区块：见证高度 {}，来源节点高度 {source_height}，本地区块库高度 {}。等待见证同步后重试。",
                witness.peer.name,
                witness.height,
                current.height
            ),
            None => anyhow::bail!(
                "来源节点高度 {source_height} 未超过本地区块库高度 {}，无法追加区块。",
                current.height
            ),
        }
    }
    let mut added = 0;
    let started = Instant::now();
    // Stage bounded batches before starting a write transaction. A slow RPC
    // cannot hold the database lock or publish an unpinned batch.
    while previous.is_none() || current.height < end {
        let mut batch = Vec::new();
        let mut size = 0;
        let first = if previous.is_none() {
            0
        } else {
            current.height + 1
        };
        for height in first..=end {
            let hash = hash_at(height)?;
            ensure!(height != 0 || hash == genesis, "Genesis changed");
            let raw = STANDARD.decode(
                rpc.binary_block(&endpoint, height, timeout)
                    .map_err(|_| anyhow::anyhow!("Cannot read raw block at {height}"))?,
            )?;
            if follow
                .is_some_and(|p| current.bytes.saturating_add(raw.len() as u64) > p.max_bytes())
            {
                ensure!(
                    !batch.is_empty(),
                    "已达到区块自动缓存容量限制。请增加上限或关闭自动缓存。"
                );
                break;
            }
            let (header, txs) = checked(&raw, height, &hash, magic, parent.as_ref())
                .with_context(|| format!("Invalid N3 block at height {height}"))?;
            parent = Some(header);
            current.height = height;
            current.hash = hash;
            current.transactions = current
                .transactions
                .checked_add(txs as u64)
                .context("Transaction total overflow")?;
            current.bytes = current
                .bytes
                .checked_add(raw.len() as u64)
                .context("Block total overflow")?;
            size += raw.len();
            batch.push((current.clone(), raw));
            if size >= 8 * 1024 * 1024
                || batch.len() >= 64
                || started.elapsed() >= Duration::from_secs(45)
            {
                break;
            }
        }
        let agreements = pair
            .as_ref()
            .map(|p| p.admit(repo, node, &batch))
            .transpose()?
            .unwrap_or_default();
        let single = if agreements.is_empty() {
            let (pin, root) =
                crate::core::chain_comparison::indexed_checkpoint(node, current.height)?;
            ensure!(pin == current.hash, "Chain changed during block download");
            Some(root)
        } else {
            None
        };
        ensure!(
            repo.node_by_name_or_id(&node.id)? == *node,
            "Source node changed while caching"
        );
        if let Some(policy) = follow {
            ensure!(
                repo.load_rpc_health_monitor_policy()?.enabled
                    && repo.cache_sources()?.contains(policy),
                "Automatic caching paused or source changed"
            );
        }
        if let Some(review) = repo.cache_review(&node.id, magic)? {
            review.require_clear(&genesis)?;
        }
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            tip_at(&tx, magic, u32::MAX)? == previous,
            "Another writer advanced the block cache. Retry"
        );
        {
            let mut insert=tx.prepare("INSERT INTO n3_blocks(magic,height,hash,payload,digest,total_bytes,total_transactions) VALUES(?1,?2,?3,?4,?5,?6,?7)")?;
            for (row, raw) in batch {
                insert.execute(params![
                    magic,
                    row.height,
                    row.hash,
                    raw,
                    sha256_hex(&raw),
                    row.bytes,
                    row.transactions
                ])?;
                added += u32::from(row.height > 0);
            }
        }
        {
            let mut insert=tx.prepare("INSERT INTO n3_checkpoints(magic,height,hash,root,source_id,client,version) VALUES(?1,?2,?3,?4,?5,?6,?7)")?;
            let client = node.node_type.to_string();
            if let Some(root) = single {
                insert.execute(params![
                    magic,
                    current.height,
                    current.hash,
                    root,
                    node.id,
                    client,
                    node.runtime_version
                ])?;
            } else {
                for (h, hash, root) in &agreements {
                    insert.execute(params![
                        magic,
                        h,
                        hash,
                        root,
                        node.id,
                        client,
                        node.runtime_version
                    ])?;
                }
                if let (Some(p), Some((start, _, _))) = (&pair, agreements.first()) {
                    p.record(&tx, node, &current, *start)?;
                }
            }
        }
        repo.publish_cache_batch(
            magic,
            node,
            pair.as_ref().map(|p| (&p.config, &p.peer)),
            follow,
            |workspace| {
                crate::repository::cache_conflicts::require_clear(workspace, magic)?;
                Ok(tx.commit()?)
            },
        )?;
        previous = Some(current.clone());
        if follow.is_some() || started.elapsed() >= Duration::from_secs(45) {
            break;
        }
    }
    if added > 0 && follow.is_none() {
        let _ = journal(
            repo,
            node,
            EventKind::BlockCacheAdvanced,
            format!(
                "Network {magic} cached {added} blocks through {}. {}",
                current.height, current.hash
            ),
        );
    }
    Ok(Progress {
        source_height,
        appended: added,
        paired_blocks: if pair.is_some() { added } else { 0 },
        witness_height,
        remaining: source_height - current.height,
        tip: current,
    })
}
