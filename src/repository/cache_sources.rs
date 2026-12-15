use super::*;
use crate::core::block_cache::{admission::Witness, Follow};
use anyhow::ensure;

pub(super) fn witness(db: &Connection, magic: u32) -> Result<Option<Witness>> {
    Ok(db
        .query_row(
            "SELECT node_id,genesis,generation FROM n3_cache_witnesses WHERE magic=?1",
            [magic],
            |r| {
                Ok(Witness {
                    node_id: r.get(0)?,
                    genesis: r.get(1)?,
                    generation: r.get(2)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn unchanged(db: &Connection, node: &NodeConfig) -> Result<()> {
    ensure!(db.query_row("SELECT EXISTS(SELECT 1 FROM nodes WHERE id=?1 AND name=?2 AND network=?3 AND node_type=?4 AND runtime_version=?5 AND rpc_port=?6 AND status=?7 AND pid IS ?8)",
        params![node.id,node.name,node.network.to_string(),node.node_type.to_string(),node.runtime_version,node.rpc_port,node.status.to_string(),node.pid],|r|r.get::<_,bool>(0))?,
        "区块库节点或进程已变化，请重试。");
    Ok(())
}

fn read_sources(db: &rusqlite::Connection) -> Result<Vec<Follow>> {
    let mut query =
        db.prepare("SELECT magic,node_id,max_mib FROM n3_cache_sources ORDER BY magic")?;
    let sources = query
        .query_map([], |r| {
            Ok(Follow {
                magic: r.get(0)?,
                node_id: r.get(1)?,
                max_mib: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(sources)
}

impl Repository {
    pub(crate) fn witnessed_cache_network(&self, id: &str) -> Result<Option<u32>> {
        Ok(self
            .connection()?
            .query_row(
                "SELECT magic FROM n3_cache_witnesses WHERE node_id=?1",
                [id],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub(crate) fn cache_witness(&self, magic: u32) -> Result<Option<Witness>> {
        witness(&self.connection()?, magic)
    }

    pub(crate) fn set_cache_witness(
        &self,
        magic: u32,
        source: &NodeConfig,
        before: Option<&Witness>,
        after: Option<(&NodeConfig, &str)>,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        unchanged(&tx, source)?;
        ensure!(
            witness(&tx, magic)?.as_ref() == before,
            "区块库见证已变化，请重新确认。"
        );
        ensure!(
            self.backfill_job(magic)?.is_none(),
            "请先停止区块库补验，再调整见证。"
        );
        if let Some((peer, genesis)) = after {
            unchanged(&tx, peer)?;
            ensure!(
                source.id != peer.id
                    && !read_sources(&tx)?
                        .iter()
                        .any(|s| s.magic == magic && s.node_id == peer.id),
                "区块库来源与见证不能是同一节点。"
            );
            tx.execute("INSERT INTO n3_cache_witnesses(magic,node_id,genesis,generation) VALUES(?1,?2,?3,?4)
              ON CONFLICT(magic) DO UPDATE SET node_id=excluded.node_id,genesis=excluded.genesis,generation=excluded.generation",
              params![magic,peer.id,genesis,uuid::Uuid::new_v4().to_string()])?;
        } else {
            tx.execute("DELETE FROM n3_cache_witnesses WHERE magic=?1", [magic])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Serialize policy changes with the short publication step only.
    /// RPC, body checks and staging must happen before entering this scope.
    pub(crate) fn publish_cache_batch(
        &self,
        magic: u32,
        source: &NodeConfig,
        expected: Option<(&Witness, &NodeConfig)>,
        follow: Option<&Follow>,
        publish: impl FnOnce(&Connection) -> Result<()>,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        unchanged(&tx, source)?;
        ensure!(
            witness(&tx, magic)?.as_ref() == expected.map(|(w, _)| w),
            "区块库见证已变化，本批未写入。"
        );
        if let Some((w, peer)) = expected {
            ensure!(
                w.node_id == peer.id && peer.id != source.id,
                "区块库见证无效。"
            );
            unchanged(&tx, peer)?;
            if let Some(report) = self.cache_review(&peer.id, magic)? {
                report.require_clear(&w.genesis)?;
            }
            if let Some(report) = self.cache_review(&source.id, magic)? {
                report.require_clear(&w.genesis)?;
            }
        }
        if let Some(p) = follow {
            ensure!(
                self.load_rpc_health_monitor_policy()?.enabled,
                "已关闭 RPC 监控，本批未写入。"
            );
            ensure!(read_sources(&tx)?.contains(p), "自动缓存策略已变化。");
        }
        publish(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn cache_sources(&self) -> Result<Vec<Follow>> {
        read_sources(&self.connection()?)
    }

    /// Apply the automatic cache sources an archive carries inside the
    /// workspace-restore transaction. Sources the archive names replace the
    /// rows for their networks as a set; networks it does not name keep theirs.
    /// Every source must name a Neo N3 node with RPC enabled that is not the
    /// witness of the same network, and a node used by a kept source is refused
    /// before anything is written.
    pub(in crate::repository) fn replace_n3_cache_sources_tx(
        transaction: &rusqlite::Transaction<'_>,
        sources: &[RestoredN3CacheSource],
    ) -> Result<()> {
        let mut magics = std::collections::BTreeSet::new();
        let mut node_ids = std::collections::BTreeSet::new();
        for source in sources {
            ensure!(
                source.magic > 0,
                "backup automatic cache source for node {} has an invalid network magic",
                source.node_id
            );
            ensure!(
                (1..=65_536).contains(&source.max_mib),
                "backup automatic cache source for node {} has a limit outside 1..=65536 MiB",
                source.node_id
            );
            ensure!(
                magics.insert(source.magic),
                "backup has duplicate automatic cache source network {}",
                source.magic
            );
            ensure!(
                node_ids.insert(source.node_id.clone()),
                "backup uses node {} as the automatic cache source for two networks",
                source.node_id
            );
            let row = transaction
                .query_row(
                    "SELECT node_type, rpc_port FROM nodes WHERE id = ?1",
                    params![source.node_id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, u16>(1)?)),
                )
                .optional()?;
            let Some((node_type, rpc_port)) = row else {
                anyhow::bail!(
                    "backup automatic cache source {} is not a node in this workspace",
                    source.node_id
                );
            };
            let node_type: crate::types::NodeType = node_type.parse()?;
            ensure!(
                node_type.family() == crate::types::ChainFamily::NeoN3,
                "backup automatic cache source {} is not a Neo N3 node",
                source.node_id
            );
            ensure!(
                rpc_port > 0,
                "backup automatic cache source {} has RPC disabled",
                source.node_id
            );
            let is_witness: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM n3_cache_witnesses WHERE magic = ?1 AND node_id = ?2)",
                params![source.magic, source.node_id],
                |row| row.get(0),
            )?;
            ensure!(
                !is_witness,
                "backup automatic cache source {} is already the cache witness for network {}",
                source.node_id,
                source.magic
            );
        }
        {
            let mut statement =
                transaction.prepare("SELECT magic, node_id FROM n3_cache_sources")?;
            let rows = statement.query_map([], |row| {
                Ok((row.get::<_, u32>(0)?, row.get::<_, String>(1)?))
            })?;
            let mut kept = Vec::new();
            for row in rows {
                kept.push(row?);
            }
            for (magic, node_id) in kept {
                if magics.contains(&magic) {
                    continue;
                }
                ensure!(
                    !node_ids.contains(&node_id),
                    "backup automatic cache source {node_id} conflicts with workspace network {magic}"
                );
            }
        }
        for magic in &magics {
            transaction.execute(
                "DELETE FROM n3_cache_sources WHERE magic = ?1",
                params![magic],
            )?;
        }
        for source in sources {
            transaction
                .execute(
                    "INSERT INTO n3_cache_sources(magic,node_id,max_mib) VALUES(?1,?2,?3)",
                    params![source.magic, source.node_id, source.max_mib],
                )
                .with_context(|| {
                    format!(
                        "failed to restore the automatic cache source for node {}",
                        source.node_id
                    )
                })?;
        }
        Ok(())
    }

    pub(crate) fn update_cache_source(
        &self,
        magic: u32,
        previous: Option<&Follow>,
        desired: Option<&Follow>,
        expected: Option<&Witness>,
    ) -> Result<()> {
        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let sources = read_sources(&tx)?;
        anyhow::ensure!(
            sources.iter().find(|s| s.magic == magic) == previous,
            "网络缓存策略已变化，请重新确认。"
        );
        ensure!(
            witness(&tx, magic)?.as_ref() == expected,
            "区块库见证已变化，请重新确认。"
        );
        if let Some(source) = desired {
            ensure!(
                expected.is_none_or(|w| w.node_id != source.node_id),
                "自动缓存来源不能同时担任区块库见证。"
            );
            tx.execute(
                "INSERT INTO n3_cache_sources(magic,node_id,max_mib) VALUES(?1,?2,?3)
                ON CONFLICT(magic) DO UPDATE SET node_id=excluded.node_id,max_mib=excluded.max_mib",
                params![magic, source.node_id, source.max_mib],
            )?;
        } else {
            tx.execute("DELETE FROM n3_cache_sources WHERE magic=?1", [magic])?;
        }
        tx.commit()?;
        Ok(())
    }
}
