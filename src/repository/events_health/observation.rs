//! Persist an automatic round in sampling order. The supervisor publishes
//! only committed outcomes. Manual probes still read back their own row.

use std::collections::BTreeSet;

use super::*;
use crate::{observe::NodeSample, rpc_health::RpcHealthStatus};

pub(crate) struct ObservationWrite<'a> {
    pub node: &'a NodeConfig,
    pub sample: &'a NodeSample,
    pub rpc: Option<RpcHealthReport>,
    pub read_previous: bool,
}

pub(crate) enum StoredObservation {
    Rejected,
    Superseded { sample_saved: bool },
    Sample,
    WithRpc(Result<Option<RpcHealthStatus>>),
}

/// One pass owns one handle, with no transaction open while probing.
/// Consuming the writer ends its lifetime before pruning or evaluation.
pub(crate) struct ObservationWriter {
    pub(in crate::repository) db: Connection,
    pub(in crate::repository) last_event: i64,
}

impl ObservationWriter {
    pub(crate) fn record_observations(
        mut self,
        rows: &[ObservationWrite<'_>],
    ) -> Result<Vec<StoredObservation>> {
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        self.db.busy_timeout(Duration::from_millis(100))?;
        let mut rpc_available = true;
        if let Some(saved) = attempt(&mut self, |tx, changed| {
            rows.iter()
                .map(|row| {
                    if !row.insert_sample(tx, changed)? {
                        return Ok(StoredObservation::Superseded {
                            sample_saved: false,
                        });
                    }
                    row.insert_rpc(tx, &mut rpc_available)
                })
                .collect()
        })? {
            return Ok(saved);
        }

        // A rejected sample suppresses just its RPC row. A rejected RPC row
        // must not undo a usable sample. In this rare path each write needs
        // its own rollback boundary, even for a trigger that fails AFTER it.
        let mut saved = Vec::with_capacity(rows.len());
        for row in rows {
            let mut outcome = StoredObservation::Rejected;
            let result = row.insert_separately(&mut self, &mut outcome, &mut rpc_available);
            saved.push(outcome);
            if result.is_err() {
                log::warn!("neo-nexus: observation storage unavailable, stopping this round");
                break;
            }
        }
        Ok(saved)
    }
}

impl ObservationWrite<'_> {
    fn insert_separately(
        &self,
        writer: &mut ObservationWriter,
        saved: &mut StoredObservation,
        rpc_available: &mut bool,
    ) -> Result<()> {
        let Some(current) = attempt(writer, |tx, changed| self.insert_sample(tx, changed))? else {
            return Ok(());
        };
        if !current {
            *saved = StoredObservation::Superseded {
                sample_saved: false,
            };
            return Ok(());
        }
        *saved = StoredObservation::Sample;
        if *rpc_available && self.rpc.is_some() {
            // The fallback releases its first transaction between these writes.
            match attempt(writer, |tx, changed| {
                if !self.current_source(tx, changed)? {
                    return Ok(StoredObservation::Superseded { sample_saved: true });
                }
                self.insert_rpc(tx, rpc_available)
            })? {
                Some(rpc) => *saved = rpc,
                None => log::warn!(
                    "neo-nexus: failed to record RPC health for {}",
                    self.node.id
                ),
            }
        }
        Ok(())
    }

    /// The inventory snapshot was released before RPC. Recheck only the
    /// sampled instance by primary key, under the existing write lock.
    fn current_source(&self, db: &Connection, changed: &BTreeSet<String>) -> Result<bool> {
        let node = self.node;
        if changed.contains(&node.id) {
            return Ok(false);
        }
        Ok(db
            .prepare_cached(
                "SELECT 1 FROM nodes WHERE id=?1 AND status='running' AND pid IS ?2
                 AND rpc_port=?3 AND node_type=?4 AND network=?5",
            )?
            .exists(params![
                node.id,
                node.pid,
                node.rpc_port,
                node.node_type.to_string(),
                node.network.to_string()
            ])?)
    }

    fn insert_sample(&self, db: &Connection, changed: &BTreeSet<String>) -> Result<bool> {
        if !self.current_source(db, changed)? {
            return Ok(false);
        }
        ensure_inserted(Repository::insert_node_sample_on(db, self.sample)?)?;
        Ok(true)
    }

    fn insert_rpc(&self, db: &Connection, rpc_available: &mut bool) -> Result<StoredObservation> {
        let Some(report) = self.rpc.as_ref().filter(|_| *rpc_available) else {
            return Ok(StoredObservation::Sample);
        };
        // A missing legacy table or column rejects this fixed INSERT at
        // prepare time. Keep the live sample transaction and skip the
        // compatibility table for the rest of this round only.
        let mut statement = match Repository::prepare_rpc_insert(db) {
            Ok(statement) => statement,
            Err(
                rusqlite::Error::SqliteFailure(code, _)
                | rusqlite::Error::SqlInputError { error: code, .. },
            ) if code.code == rusqlite::ErrorCode::Unknown && !db.is_autocommit() => {
                *rpc_available = false;
                log::warn!("neo-nexus: compatibility RPC history unavailable for this round");
                return Ok(StoredObservation::Sample);
            }
            Err(error) => return Err(error.into()),
        };
        // The latest row must be read before this insert, and only when the
        // supervisor has no baseline. A malformed baseline suppresses the
        // transition, not the new reading that can repair it next time.
        let previous = if self.read_previous {
            Repository::latest_rpc_health_on(db, &self.node.id).map(|row| row.map(|r| r.status))
        } else {
            Ok(None)
        };
        // A failed read can itself roll back the transaction on an I/O
        // error. Never follow it with an accidental autocommit write.
        if previous.is_err() && db.is_autocommit() {
            anyhow::bail!("observation transaction ended during the baseline read");
        }
        ensure_inserted(Repository::insert_rpc_health_on(
            &mut statement,
            self.node,
            report,
            current_unix_time()?,
        )?)?;
        Ok(StoredObservation::WithRpc(previous))
    }
}

fn ensure_inserted(changed: usize) -> Result<()> {
    if changed != 1 {
        return Err(rusqlite::Error::StatementChangedRows(changed).into());
    }
    Ok(())
}

pub(in crate::repository) fn event_mark(db: &Connection) -> Result<i64> {
    Ok(db.query_row(
        "SELECT COALESCE(MAX(id),0) FROM runtime_events",
        [],
        |row| row.get(0),
    )?)
}

/// A PID may be missing or reused. Inspect only lifecycle events committed
/// since the snapshot, once per transaction. NOT INDEXED makes this a rowid
/// range lookup even with the historical kind and time indexes present.
pub(in crate::repository) fn process_changes(
    db: &Connection,
    after: i64,
) -> Result<BTreeSet<String>> {
    let [started, restarted, stopped, exited] = node_health::process_event_labels();
    let mut statement = db.prepare_cached(
        "SELECT node_id FROM runtime_events NOT INDEXED
         WHERE id>?1 AND node_id IS NOT NULL AND kind IN (?2, ?3, ?4, ?5)",
    )?;
    let ids = statement.query_map(params![after, started, restarted, stopped, exited], |row| {
        row.get(0)
    })?;
    Ok(ids.collect::<rusqlite::Result<_>>()?)
}

/// One bounded-by-history query for the receipt turns retained in a chat.
/// A new form may postdate a restart that invalidated an older turn.
pub(in crate::repository) fn process_ids_since(
    db: &Connection,
    after: i64,
) -> Result<std::collections::BTreeMap<String, i64>> {
    let [started, restarted, stopped, exited] = node_health::process_event_labels();
    let mut statement = db.prepare(
        "SELECT node_id,MAX(id) FROM runtime_events NOT INDEXED
         WHERE id>?1 AND node_id IS NOT NULL AND kind IN (?2, ?3, ?4, ?5) GROUP BY node_id",
    )?;
    let rows = statement.query_map(params![after, started, restarted, stopped, exited], |row| {
        Ok((row.get(0)?, row.get(1)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Only a rejected statement with a confirmed rollback may be retried.
/// Busy, I/O, transaction start and commit errors stop the round.
fn attempt<T>(
    writer: &mut ObservationWriter,
    write: impl FnOnce(&Connection, &BTreeSet<String>) -> Result<T>,
) -> Result<Option<T>> {
    // Reserve the writer before checking the source. A deferred read
    // followed by a lock upgrade could lose the whole batch to a race.
    let tx = writer
        .db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let changed = process_changes(&tx, writer.last_event)?;
    match write(&tx, &changed) {
        Ok(value) => {
            tx.commit()?;
            Ok(Some(value))
        }
        Err(error) if node_health::row_failure(&error) => {
            if !tx.is_autocommit() {
                tx.rollback()?;
            }
            Ok(None)
        }
        Err(error) => Err(error),
    }
}
