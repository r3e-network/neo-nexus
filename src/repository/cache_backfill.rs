use super::*;
use crate::core::block_cache::{admission::Witness, backfill::Job};
use anyhow::ensure;

fn jobs(db: &Connection, magic: Option<u32>) -> Result<Vec<Job>> {
    let mut stmt=db.prepare("SELECT magic,source_id,generation,target,target_hash,job_id FROM n3_cache_backfills WHERE (?1 IS NULL OR magic=?1) ORDER BY magic")?;
    let rows = stmt.query_map([magic], |r| {
        Ok(Job {
            magic: r.get(0)?,
            source_id: r.get(1)?,
            generation: r.get(2)?,
            target: r.get(3)?,
            hash: r.get(4)?,
            id: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

impl Repository {
    pub(crate) fn backfill_jobs(&self) -> Result<Vec<Job>> {
        jobs(&self.connection()?, None)
    }

    pub(crate) fn backfill_job(&self, magic: u32) -> Result<Option<Job>> {
        Ok(jobs(&self.connection()?, Some(magic))?.pop())
    }

    pub(crate) fn start_backfill(
        &self,
        job: &Job,
        source: &NodeConfig,
        w: &Witness,
        peer: &NodeConfig,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        cache_sources::unchanged(&tx, source)?;
        cache_sources::unchanged(&tx, peer)?;
        ensure!(
            cache_sources::witness(&tx, job.magic)?.as_ref() == Some(w)
                && peer.id == w.node_id
                && w.generation == job.generation
                && job.source_id == source.id
                && peer.id != source.id,
            "补验来源或见证已变化。"
        );
        ensure!(
            jobs(&tx, Some(job.magic))?.is_empty(),
            "已存在区块库补验任务。"
        );
        tx.execute("INSERT INTO n3_cache_backfills(magic,source_id,generation,target,target_hash,job_id) VALUES(?1,?2,?3,?4,?5,?6)",
            params![job.magic,job.source_id,job.generation,job.target,job.hash,job.id])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn finish_backfill(&self, job: &Job) -> Result<bool> {
        Ok(self.connection()?.execute(
            "DELETE FROM n3_cache_backfills WHERE magic=?1 AND job_id=?2",
            params![job.magic, job.id],
        )? == 1)
    }

    pub(crate) fn backfill_failure(&self, job: &Job) -> Result<Option<String>> {
        Ok(self
            .connection()?
            .query_row(
                "SELECT failure FROM n3_cache_backfills WHERE magic=?1 AND job_id=?2",
                params![job.magic, job.id],
                |r| r.get(0),
            )
            .optional()?
            .flatten())
    }

    pub(crate) fn mark_backfill(&self, job: &Job, failure: Option<&str>) -> Result<bool> {
        Ok(self.connection()?.execute("UPDATE n3_cache_backfills SET failure=?3 WHERE magic=?1 AND job_id=?2 AND failure IS NOT ?3",
            params![job.magic,job.id,failure])?==1)
    }
}
