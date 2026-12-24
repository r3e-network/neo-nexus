use super::*;
use crate::core::inspection::{Change, ReaderState, Source};
use crate::events::{EventKind, EventSeverity};
use std::collections::BTreeMap;

pub(in crate::repository) fn source(db: &Connection, id: &str) -> Result<Option<Source>> {
    selected(db, id, false)
}

fn table(witness: bool) -> &'static str {
    if witness {
        "identity_witnesses"
    } else {
        "inspection_sources"
    }
}

pub(in crate::repository) fn witness(db: &Connection, id: &str) -> Result<Option<Source>> {
    selected(db, id, true)
}

fn selected(db: &Connection, id: &str, is_witness: bool) -> Result<Option<Source>> {
    let table = table(is_witness);
    // A dangling reference must fail, never silently select the subject's RPC.
    let row=db.query_row(
        &format!("SELECT s.magic,s.genesis,s.generation,n.id,n.name,n.node_type,n.network,n.runtime_version,n.rpc_port,n.pid,n.status
         FROM {table} s LEFT JOIN nodes n ON s.source_id=n.id WHERE s.node_id=?1"),
        [id],
        |r| {
            let state=ReaderState{
                id:r.get(3)?, name:r.get(4)?, client:r.get(5)?, network:r.get(6)?,
                version:r.get(7)?, rpc_port:r.get(8)?, pid:r.get(9)?, status:r.get(10)?,
            };
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, state))
        }
    ).optional()?;
    let Some((magic, genesis, generation, identity)) = row else {
        return Ok(None);
    };
    let stamp = identity.stamp()?;
    Ok(Some(Source {
        id: identity.id,
        name: identity.name,
        magic,
        genesis,
        generation,
        stamp,
        running: identity.status == "running",
    }))
}

fn all_bindings(
    db: &Connection,
    is_witness: bool,
) -> Result<BTreeMap<String, (String, u32, String)>> {
    let table = table(is_witness);
    let mut query = db.prepare(&format!(
        "SELECT node_id, source_id, magic, genesis FROM {table} ORDER BY node_id"
    ))?;
    let rows = query.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            (
                row.get::<_, String>(1)?,
                row.get::<_, u32>(2)?,
                row.get::<_, String>(3)?,
            ),
        ))
    })?;
    let mut bindings = BTreeMap::new();
    for row in rows {
        let (node_id, binding) = row?;
        bindings.insert(node_id, binding);
    }
    Ok(bindings)
}

impl Repository {
    pub(crate) fn inspection_source(&self, id: &str) -> Result<Option<Source>> {
        source(&self.connection()?, id)
    }

    pub(crate) fn workspace_inspection_sources(
        &self,
    ) -> Result<BTreeMap<String, (String, u32, String)>> {
        all_bindings(&self.connection()?, false)
    }

    pub(crate) fn workspace_identity_witnesses(
        &self,
    ) -> Result<BTreeMap<String, (String, u32, String)>> {
        all_bindings(&self.connection()?, true)
    }

    pub(crate) fn workspace_identity_watches(
        &self,
    ) -> Result<BTreeMap<String, Vec<(String, String)>>> {
        let db = self.connection()?;
        let mut query = db.prepare(
            "SELECT node_id, duty, fingerprint FROM identity_watches
             ORDER BY node_id, duty, fingerprint",
        )?;
        let rows = query.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut grouped: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for row in rows {
            let (node_id, duty, fingerprint) = row?;
            let duty = crate::core::identity::Duty::parse(&duty)?;
            anyhow::ensure!(
                fingerprint.len() == 32 && fingerprint.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "Invalid identity watch record"
            );
            let watches = grouped.entry(node_id).or_default();
            anyhow::ensure!(watches.len() < 32, "每个节点最多关注 32 项。");
            watches.push((duty.slug().to_string(), fingerprint));
        }
        Ok(grouped)
    }

    pub(crate) fn identity_witness(&self, id: &str) -> Result<Option<Source>> {
        witness(&self.connection()?, id)
    }

    /// Remove any identity binding a restored node owned before its row is
    /// rewritten, so the source triggers do not refuse a legitimate network or
    /// runtime change the archive is about to apply.
    pub(in crate::repository) fn clear_node_identity_bindings_tx(
        transaction: &rusqlite::Transaction<'_>,
        node_id: &str,
    ) -> Result<()> {
        for table in ["inspection_sources", "identity_witnesses"] {
            transaction.execute(
                &format!("DELETE FROM {table} WHERE node_id = ?1"),
                params![node_id],
            )?;
        }
        Ok(())
    }

    /// Write a restored node's inspection source and identity witness. Each
    /// binding is optional and `None` clears the row the overwritten node
    /// carried.
    pub(in crate::repository) fn replace_node_identity_bindings_tx(
        transaction: &rusqlite::Transaction<'_>,
        node_id: &str,
        inspection_source: Option<&RestoredIdentityBinding>,
        identity_witness: Option<&RestoredIdentityBinding>,
    ) -> Result<()> {
        for (table, binding) in [
            ("inspection_sources", inspection_source),
            ("identity_witnesses", identity_witness),
        ] {
            transaction.execute(
                &format!("DELETE FROM {table} WHERE node_id = ?1"),
                params![node_id],
            )?;
            if let Some(binding) = binding {
                transaction
                    .execute(
                        &format!(
                            "INSERT INTO {table}(node_id,source_id,magic,genesis,generation)
                             VALUES(?1,?2,?3,?4,?5)"
                        ),
                        params![
                            node_id,
                            binding.source_id,
                            binding.magic,
                            binding.genesis,
                            binding.generation
                        ],
                    )
                    .with_context(|| {
                        format!("failed to restore the {table} binding for node {node_id}")
                    })?;
            }
        }
        Ok(())
    }

    pub(crate) fn inspection_dependents(&self, reader_id: &str) -> Result<Vec<(String, String)>> {
        let db = self.connection()?;
        let mut query = db.prepare(
            "SELECT n.id,n.name FROM nodes n WHERE n.id IN
            (SELECT node_id FROM inspection_sources WHERE source_id=?1
             UNION SELECT node_id FROM identity_witnesses WHERE source_id=?1)
             ORDER BY n.name COLLATE NOCASE,n.id",
        )?;
        let rows = query.query_map([reader_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn inspection_targets(&self) -> Result<HashSet<String>> {
        let db = self.connection()?;
        let mut query = db.prepare("SELECT node_id FROM inspection_sources")?;
        let rows = query.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn change_inspection_source(
        &self,
        node: &NodeConfig,
        change: &Change,
        message: &str,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        binding(&tx, node)?;
        ensure!(
            selected(&tx, &node.id, change.witness)? == change.before
                && selected(&tx, &node.id, !change.witness)? == change.other,
            "巡检来源已变化，请重新确认。"
        );
        let table = table(change.witness);
        if let Some((peer, magic, genesis)) = &change.after {
            ensure!(
                change
                    .other
                    .as_ref()
                    .is_none_or(|s| s.id != peer.id && s.magic == *magic && s.genesis == *genesis),
                "巡检来源与身份见证必须为同链的不同节点。"
            );
            binding(&tx, peer)?;
            tx.execute(&format!("INSERT INTO {table}(node_id,source_id,magic,genesis,generation)
            VALUES(?1,?2,?3,?4,?5) ON CONFLICT(node_id) DO UPDATE SET
            source_id=excluded.source_id,magic=excluded.magic,genesis=excluded.genesis,generation=excluded.generation"),
            params![node.id,peer.id,magic,genesis,uuid::Uuid::new_v4().to_string()])?;
            let expected = Source::stamp(peer)?;
            ensure!(
                selected(&tx, &node.id, change.witness)?.is_some_and(|s| s.stamp == expected),
                "巡检来源状态已变化。"
            );
        } else {
            tx.execute(&format!("DELETE FROM {table} WHERE node_id=?1"), [&node.id])?;
        }
        event(
            &tx,
            NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::InspectionSourceChanged,
                severity: EventSeverity::Info,
                message: message.to_owned(),
            },
        )?;
        tx.commit()?;
        Ok(())
    }
}
