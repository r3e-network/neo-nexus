use super::*;
use crate::core::runtime_change::{Entry, Pin, PinChange, Plan};
use anyhow::{ensure, Context};

impl Repository {
    pub(crate) fn pinned_runtime_ids(&self) -> Result<std::collections::HashSet<String>> {
        let db = self.connection()?;
        let mut q = db.prepare("SELECT node_id FROM node_runtime_pins")?;
        let ids = q
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(ids)
    }
    /// Every pinned node with its reason and time, for fleet listings that
    /// need them without one query per node.
    pub(in crate::repository) fn list_runtime_pins_on(
        connection: &Connection,
    ) -> Result<std::collections::BTreeMap<String, (String, u64)>> {
        let mut q = connection.prepare("SELECT node_id, reason, at_unix FROM node_runtime_pins")?;
        let rows = q.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (r.get::<_, String>(1)?, r.get::<_, u64>(2)?),
            ))
        })?;
        let mut pins = std::collections::BTreeMap::new();
        for row in rows {
            let (node_id, pin) = row?;
            pins.insert(node_id, pin);
        }
        Ok(pins)
    }

    pub(crate) fn runtime_pin(&self, node_id: &str) -> Result<Option<Pin>> {
        Self::runtime_pin_on(&self.connection()?, node_id)
    }

    pub(in crate::repository) fn runtime_pin_on(
        connection: &Connection,
        node_id: &str,
    ) -> Result<Option<Pin>> {
        use rusqlite::OptionalExtension;
        Ok(connection
            .query_row(
                "SELECT reason,at_unix,revision FROM node_runtime_pins WHERE node_id=?1",
                [node_id],
                |r| {
                    Ok(Pin {
                        reason: r.get(0)?,
                        at_unix: r.get(1)?,
                        revision: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }
    fn pin_on(tx: &rusqlite::Transaction<'_>, id: &str, reason: &str, at: u64) -> Result<()> {
        tx.execute(
            "INSERT INTO node_runtime_pins(node_id,reason,at_unix,revision) VALUES(?1,?2,?3,?4)
            ON CONFLICT(node_id) DO NOTHING",
            params![id, reason, at, uuid::Uuid::new_v4().to_string()],
        )?;
        Ok(())
    }
    /// Apply a restored node's runtime pin inside the workspace-restore
    /// transaction, clearing any pin the overwritten node carried when the
    /// archive recorded none.
    pub(in crate::repository) fn replace_runtime_pin_tx(
        transaction: &rusqlite::Transaction<'_>,
        node_id: &str,
        pin: Option<&(String, u64)>,
    ) -> Result<()> {
        crate::types::validate_node_id(node_id)?;
        match pin {
            Some((reason, at_unix)) => {
                transaction
                    .execute(
                        "INSERT INTO node_runtime_pins(node_id,reason,at_unix,revision) VALUES(?1,?2,?3,?4)
                         ON CONFLICT(node_id) DO UPDATE SET
                            reason=excluded.reason,at_unix=excluded.at_unix,revision=excluded.revision",
                        params![node_id, reason, at_unix, uuid::Uuid::new_v4().to_string()],
                    )
                    .with_context(|| format!("failed to restore the runtime pin for node {node_id}"))?;
            }
            None => {
                transaction
                    .execute("DELETE FROM node_runtime_pins WHERE node_id=?1", [node_id])
                    .with_context(|| {
                        format!("failed to clear the runtime pin for node {node_id}")
                    })?;
            }
        }
        Ok(())
    }

    pub(crate) fn commit_runtime_pin(&self, change: &PinChange) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let id = &change.node.id;
        let node = self.node_by_name_or_id(id)?;
        ensure!(
            PinChange::prepare(self, &node, change.previous.is_none())? == *change,
            "版本、节点或定时策略已变化，请重新确认。"
        );
        if change.previous.is_none() {
            Self::pin_on(
                &tx,
                id,
                "operator",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)?
                    .as_secs(),
            )?;
        } else {
            tx.execute("DELETE FROM node_runtime_pins WHERE node_id=?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn runtime_changes(&self, id: &str) -> Result<Vec<Entry>> {
        let db = self.connection()?;
        let mut q=db.prepare("SELECT sequence,current,record FROM node_runtime_changes WHERE node_id=?1 ORDER BY sequence DESC LIMIT 32")?;
        let mut rows = q.query([id])?;
        let mut out = vec![];
        while let Some(row) = rows.next()? {
            out.push(Entry {
                sequence: row.get(0)?,
                current: row.get(1)?,
                record: serde_json::from_str(&row.get::<_, String>(2)?)?,
            });
        }
        Ok(out)
    }

    /// Reserve the writer before comparing the package, role, node and
    /// latest entry. Hashing is finished before the transaction begins.
    pub(crate) fn commit_runtime_change(
        &self,
        plan: &Plan,
        authorize: impl FnOnce() -> Result<()>,
        baseline: Option<&crate::core::chain_comparison::upgrade::Baseline>,
    ) -> Result<i64> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        authorize()?;
        let node = &plan.node;
        if plan.operation == "scheduled" {
            self.allow_upgrade(node)?;
            if let Some(b) = baseline {
                crate::core::chain_comparison::upgrade::require_clean(self, node, b.magic)?;
                ensure!(
                    b.scope
                        == crate::core::chain_comparison::upgrade::scope(node, &self.lab_groups()?),
                    "升级前网络已变化。"
                );
            }
        }
        ensure!(
            !node.status.is_active()
                && node.pid.is_none()
                && self.node_by_name_or_id(&node.id)? == *node
                && Plan::for_operation(self, node, &plan.target, plan.operation)? == *plan,
            "节点、安装包或版本记录已变化，请重新确认。"
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        let changed=tx.execute("UPDATE nodes SET binary_path=?1,runtime_version=?2 WHERE id=?3 AND status=?4 AND pid IS NULL",
            params![plan.target.binary_path.to_string_lossy(),plan.target.version,node.id,node.status.to_string()])?;
        ensure!(changed == 1, "节点状态已变化，未更换运行包。");
        tx.execute(
            "DELETE FROM node_runtime_quarantine WHERE node_id=?1",
            [&node.id],
        )?;
        tx.execute(
            "INSERT INTO node_runtime_changes(node_id,current,record) VALUES(?1,1,?2)",
            params![node.id, serde_json::to_string(&plan.record(now))?],
        )?;
        let revision = tx.last_insert_rowid();
        if let Some(b) = baseline {
            ensure!(plan.operation == "scheduled", "Invalid scheduled change");
            Self::start_review(&tx, node, revision, b, now)?;
        }
        if plan.auto_pin() {
            let reason = if plan.operation == "switch" {
                "downgrade"
            } else {
                plan.operation
            };
            Self::pin_on(&tx, &node.id, reason, now)?;
        }
        tx.execute("DELETE FROM node_runtime_changes WHERE node_id=?1 AND sequence IN
            (SELECT sequence FROM node_runtime_changes WHERE node_id=?1 ORDER BY sequence DESC LIMIT -1 OFFSET 32)",[&node.id])?;
        tx.commit()?;
        Ok(revision)
    }
}
