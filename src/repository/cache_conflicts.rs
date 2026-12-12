//! Historical cache conflicts belong to a network, not the reader that
//! happened to find them. Stopping a job or replacing a node cannot clear one.
use super::*;
use anyhow::ensure;
use serde::Serialize;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(crate) struct Conflict {
    pub magic: u32,
    pub genesis: String,
    pub height: u32,
    pub local_hash: String,
    pub local_root: Option<String>,
    pub live_hash: String,
    pub live_root: String,
    pub baseline: u8,
}

impl Conflict {
    pub fn problem(&self) -> &'static str {
        if self.local_hash != self.live_hash {
            "block_hash"
        } else {
            "state_root"
        }
    }
    pub fn summary(&self) -> String {
        let field = if self.local_hash != self.live_hash {
            "区块哈希"
        } else {
            "状态根"
        };
        format!("网络 {} 高度 {} 的本地{field}与两台在线节点冲突。已暂停路由读取与切换、双节点交易复核、缓存追加和验证副本创建。保留数据并核查「区块库补验进度」，修复后重新补验到该高度。",self.magic,self.height)
    }

    pub fn retain(&self, db: &Connection) -> Result<()> {
        ensure!(
            self.local_hash != self.live_hash
                || self
                    .local_root
                    .as_ref()
                    .is_some_and(|r| r != &self.live_root),
            "没有可记录的历史冲突。"
        );
        // Keep the original observation, including its required evidence.
        db.execute("INSERT INTO n3_cache_conflicts(magic,height,genesis,local_hash,local_root,live_hash,live_root,baseline)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
            ON CONFLICT(magic,height) DO UPDATE SET baseline=MAX(baseline,excluded.baseline)",
            params![self.magic,self.height,self.genesis,self.local_hash,self.local_root,self.live_hash,self.live_root,self.baseline])?;
        Ok(())
    }
}

fn first(db: &Connection, magic: u32) -> Result<Option<Conflict>> {
    Ok(db.query_row("SELECT height,genesis,local_hash,local_root,live_hash,live_root,baseline FROM n3_cache_conflicts
       WHERE magic=?1 ORDER BY height LIMIT 1",[magic],|r|Ok(Conflict{
        magic,height:r.get(0)?,genesis:r.get(1)?,local_hash:r.get(2)?,local_root:r.get(3)?,
        live_hash:r.get(4)?,live_root:r.get(5)?,baseline:r.get(6)?
    })).optional()?)
}
pub(crate) fn require_clear(db: &Connection, magic: u32) -> Result<()> {
    if let Some(held) = first(db, magic)? {
        anyhow::bail!("{}", held.summary())
    }
    Ok(())
}

/// Called under the workspace publication lock, only after revalidating
/// the entire batch against both clients and the unchanged local bytes.
pub(crate) fn release(
    db: &Connection,
    magic: u32,
    genesis: &str,
    from: u32,
    baselines: &[u8],
) -> Result<usize> {
    let end = from
        .checked_add(
            u32::try_from(baselines.len())?
                .checked_sub(1)
                .context("Empty batch")?,
        )
        .context("Range overflow")?;
    let mut q = db.prepare(
        "SELECT height,genesis,baseline FROM n3_cache_conflicts WHERE magic=?1 AND height<=?2",
    )?;
    let mut rows = q.query(params![magic, end])?;
    while let Some(row) = rows.next()? {
        let h: u32 = row.get(0)?;
        ensure!(
            h >= from
                && row.get::<_, String>(1)? == genesis
                && baselines[(h - from) as usize] >= row.get::<_, u8>(2)?,
            "高度 {h} 的历史冲突尚未复核。不能删除原检查点或状态根来解除限制。"
        );
    }
    Ok(db.execute(
        "DELETE FROM n3_cache_conflicts WHERE magic=?1 AND height BETWEEN ?2 AND ?3",
        params![magic, from, end],
    )?)
}

impl Repository {
    pub(crate) fn cache_conflict(&self, magic: u32) -> Result<Option<Conflict>> {
        first(&self.connection()?, magic)
    }
    pub(crate) fn cache_conflict_window(&self, magic: u32) -> Result<(Option<Conflict>, Vec<u32>)> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let pin = first(&tx, magic)?;
        let mut heights = vec![];
        if pin.is_some() {
            let mut q = tx.prepare(
                "SELECT height FROM n3_cache_conflicts WHERE magic=?1 ORDER BY height LIMIT 64",
            )?;
            heights = q
                .query_map([magic], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok((pin, heights))
    }

    pub(crate) fn require_clear_cache(&self, magic: u32) -> Result<()> {
        require_clear(&self.connection()?, magic)
    }
}
