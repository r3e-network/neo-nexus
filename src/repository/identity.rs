use super::*;
mod consensus;
mod sources;
use crate::core::identity::{Check, Duty, Failure, Report, Snapshot, Watch};
use anyhow::ensure;
pub(super) use sources::{source, witness};
use std::collections::HashSet;

pub(super) fn watches(db: &Connection, id: &str) -> Result<Vec<Watch>> {
    let mut query=db.prepare("SELECT duty,fingerprint FROM identity_watches WHERE node_id=?1 ORDER BY duty,fingerprint LIMIT 33")?;
    let mut rows = query.query([id])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let duty = Duty::parse(&row.get::<_, String>(0)?)?;
        let fingerprint: String = row.get(1)?;
        ensure!(
            out.len() < 32
                && fingerprint.len() == 32
                && fingerprint.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid identity watch record"
        );
        out.push(Watch { duty, fingerprint });
    }
    Ok(out)
}

fn binding(db: &Connection, node: &NodeConfig) -> Result<String> {
    Ok(binding_and_target(db, node)?.0)
}

fn binding_and_target(db: &Connection, node: &NodeConfig) -> Result<(String, bool)> {
    let key = db
        .query_row(
            "SELECT r.role,b.backend_id,b.key_id,l.profile,l.position,l.wallet_digest IS NOT NULL
          FROM nodes n LEFT JOIN node_roles r ON r.node_id=n.id
          LEFT JOIN node_signer_bindings b ON b.node_id=n.id
          LEFT JOIN lab_members l ON l.node_id=n.id
          WHERE n.id=?1 AND n.network=?2 AND n.node_type=?3 AND n.rpc_port=?4
          AND n.status=?5 AND n.pid IS ?6 AND n.runtime_version=?7",
            params![
                node.id,
                node.network.to_string(),
                node.node_type.to_string(),
                node.rpc_port,
                node.status.to_string(),
                node.pid,
                node.runtime_version
            ],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, bool>(5)?,
                ))
            },
        )
        .context("节点配置已变化，请重新查询。")?;
    let target = key.1.is_some()
        || key.5
        || matches!(
            key.0.as_deref(),
            Some("validator" | "oracle" | "notary" | "state-validator")
        );
    Ok((
        crate::wallet::crypto::sha256_hex(&serde_json::to_vec(&key)?)[..32].to_string(),
        target,
    ))
}

fn event(tx: &Connection, e: NewRuntimeEvent) -> Result<()> {
    tx.execute("INSERT INTO runtime_events(occurred_at_unix,node_id,node_name,kind,severity,message) VALUES(?1,?2,?3,?4,?5,?6)",
        params![current_unix_time()?,e.node_id,e.node_name,e.kind.to_string(),e.severity.to_string(),e.message])?;
    Ok(())
}

impl Repository {
    pub(crate) fn identity_targets(&self) -> Result<HashSet<String>> {
        let db = self.connection()?;
        let mut q=db.prepare("SELECT node_id FROM identity_watches UNION SELECT node_id FROM node_signer_bindings
         UNION SELECT node_id FROM node_roles WHERE role IN ('validator','oracle','notary','state-validator')
         UNION SELECT node_id FROM lab_members WHERE wallet_digest IS NOT NULL")?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub(crate) fn identity_binding(&self, node: &NodeConfig) -> Result<String> {
        binding(&self.connection()?, node)
    }
    pub(crate) fn identity_watches(&self, id: &str) -> Result<Vec<Watch>> {
        watches(&self.connection()?, id)
    }
    /// Replace a restored node's identity watches inside the workspace-restore
    /// transaction. An empty list clears the watches the overwritten node had.
    pub(in crate::repository) fn replace_node_identity_watches_tx(
        transaction: &rusqlite::Transaction<'_>,
        node_id: &str,
        watches: &[RestoredIdentityWatch],
    ) -> Result<()> {
        transaction.execute(
            "DELETE FROM identity_watches WHERE node_id = ?1",
            params![node_id],
        )?;
        for watch in watches {
            transaction
                .execute(
                    "INSERT INTO identity_watches(node_id,duty,fingerprint) VALUES(?1,?2,?3)",
                    params![node_id, &watch.duty, &watch.fingerprint],
                )
                .with_context(|| {
                    format!("failed to restore an identity watch for node {node_id}")
                })?;
        }
        Ok(())
    }
    pub(crate) fn change_watch(
        &self,
        node: &NodeConfig,
        watch: &Watch,
        add: bool,
        expected: &[Watch],
        audit: NewRuntimeEvent,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        binding(&tx, node)?;
        ensure!(
            watches(&tx, &node.id)? == expected,
            "关注列表已变化，请重新确认。"
        );
        let sql = if add {
            ensure!(expected.len() < 32, "每个节点最多关注 32 项。");
            "INSERT INTO identity_watches(node_id,duty,fingerprint) VALUES(?1,?2,?3)"
        } else {
            "DELETE FROM identity_watches WHERE node_id=?1 AND duty=?2 AND fingerprint=?3"
        };
        ensure!(
            tx.execute(sql, params![node.id, watch.duty.slug(), watch.fingerprint])? == 1,
            "身份关注已变化。"
        );
        if !add {
            if let Some(mut report) = Self::read_identity(&tx, &node.id)? {
                report.forget(watch);
                tx.execute(
                    "UPDATE identity_reports SET report=?1,revision=?2 WHERE node_id=?3",
                    params![serde_json::to_string(&report)?, report.revision, node.id],
                )?;
            }
        }
        event(&tx, audit)?;
        tx.commit()?;
        Ok(())
    }
    fn read_identity(db: &Connection, id: &str) -> Result<Option<Report>> {
        let Some((revision, data)) = db
            .query_row(
                "SELECT revision,report FROM identity_reports WHERE node_id=?1",
                [id],
                |r| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let r: Report = serde_json::from_str(&data)?;
        ensure!(
            r.node_id == id && r.revision == revision && revision > 0,
            "Invalid identity report"
        );
        Ok(Some(r))
    }
    #[cfg(test)]
    pub(crate) fn identity_report(&self, id: &str) -> Result<Option<Report>> {
        Self::read_identity(&self.connection()?, id)
    }
    fn read_failure(db: &Connection, id: &str) -> Result<Option<Failure>> {
        let raw = db
            .query_row(
                "SELECT failure FROM identity_failures WHERE node_id=?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s))
            .transpose()
            .context("Invalid identity failure")
    }

    pub(crate) fn identity_snapshot(&self, node: &NodeConfig) -> Result<Snapshot> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let (binding, bound) = binding_and_target(&tx, node)?;
        let watches = watches(&tx, &node.id)?;
        let result = Snapshot {
            binding,
            target: bound || !watches.is_empty(),
            watches,
            source: sources::source(&tx, &node.id)?,
            witness: sources::witness(&tx, &node.id)?,
            report: Self::read_identity(&tx, &node.id)?,
            failure: Self::read_failure(&tx, &node.id)?,
        };
        tx.commit()?;
        Ok(result)
    }

    /// Guard interactive observations only. An event is significant even
    /// when a replacement reader has the same PID and endpoint.
    pub(crate) fn identity_verifier<'a>(
        &self,
        node: &'a NodeConfig,
        before: &'a Snapshot,
    ) -> Result<impl Fn() -> Result<bool> + 'a> {
        let readers = [&before.source, &before.witness].map(|reader| {
            reader
                .as_ref()
                .filter(|_| node.network == crate::types::Network::Private)
                .map(|r| r.id.as_str())
        });
        let labs = Self::lab_guard(readers, None);
        self.source_verifier(node, None, move |db, changed| {
            ensure!(
                [&before.source, &before.witness]
                    .into_iter()
                    .flatten()
                    .all(|reader| !changed.contains(&reader.id))
                    && sources::source(db, &node.id)? == before.source
                    && sources::witness(db, &node.id)? == before.witness
                    && binding(db, node)? == before.binding
                    && labs(db)?,
                "Identity source changed"
            );
            Ok(())
        })
    }

    pub(crate) fn save_identity_check(
        &self,
        node: &NodeConfig,
        before: &Snapshot,
        result: &Check,
        audit: Option<NewRuntimeEvent>,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            binding(&tx, node)? == before.binding
                && watches(&tx, &node.id)? == before.watches
                && sources::source(&tx, &node.id)? == before.source
                && sources::witness(&tx, &node.id)? == before.witness,
            "巡检期间身份设置已变更。"
        );
        let revision = Self::read_identity(&tx, &node.id)?.map_or(0, |r| r.revision);
        ensure!(
            revision == before.report.as_ref().map_or(0, |r| r.revision)
                && Self::read_failure(&tx, &node.id)? == before.failure,
            "已有其他巡检写入，请刷新。"
        );
        match result {
            Check::Sample(r) => {
                ensure!(
                    r.node_id == node.id
                        && r.binding == before.binding
                        && r.source == before.source
                        && r.witness == before.witness
                        && revision.checked_add(1) == Some(r.revision),
                    "身份采样不匹配。"
                );
                tx.execute(
                    "INSERT INTO identity_reports(node_id,revision,report) VALUES(?1,?2,?3)
                    ON CONFLICT(node_id) DO UPDATE SET revision=excluded.revision,report=excluded.report",
                    params![node.id,r.revision,serde_json::to_string(r)?],
                )?;
                if before.failure.is_some() {
                    tx.execute("DELETE FROM identity_failures WHERE node_id=?1", [&node.id])?;
                }
            }
            Check::Failed(f) => {
                tx.execute(
                    "INSERT INTO identity_failures(node_id,failure) VALUES(?1,?2)
                    ON CONFLICT(node_id) DO UPDATE SET failure=excluded.failure",
                    params![node.id, serde_json::to_string(f)?],
                )?;
            }
        }
        if let Some(e) = audit {
            event(&tx, e)?;
        }
        tx.commit()?;
        Ok(())
    }
}
