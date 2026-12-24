use super::*;

mod alert_deliveries;
mod events;
mod node_health;
mod node_samples;
pub(crate) mod observation;
pub(crate) mod outbox;
mod rpc_health;

/// Health evidence must describe a single committed version of the workspace.
/// Only expose the relevant reads. Release the transaction before deriving
/// the view, reading logs or waiting on another system.
pub(crate) struct HealthReader<'a>(&'a Connection);

impl HealthReader<'_> {
    pub(crate) fn lab_magic(&self, node: &crate::types::NodeConfig) -> Result<Option<u32>> {
        Ok(Repository::member_labs(self.0, Repository::private_members(&[node]))?[0])
    }

    pub(crate) fn lab_groups(&self) -> Result<std::collections::HashMap<String, u32>> {
        Repository::lab_groups_on(self.0)
    }

    pub(crate) fn monitor(&self) -> Result<RpcHealthMonitorPolicy> {
        Repository::rpc_monitor_on(self.0)
    }
}

enum History {
    Samples,
    Rpc,
    Transitions,
}

impl Repository {
    pub(crate) fn with_health_snapshot<T>(
        &self,
        read: impl FnOnce(HealthReader<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let evidence = read(HealthReader(&tx))?;
        tx.commit()?;
        Ok(evidence)
    }

    /// Delete from the first row outside each node's retention window, using
    /// the same time/id ordering as the reader. The table and time column
    /// are fixed here. No identifier comes from workspace data.
    fn prune_history(&self, history: History, keep_recent: usize) -> Result<usize> {
        let Ok(offset) = i64::try_from(keep_recent) else {
            // SQLite treats negative OFFSET as zero, which would delete everything.
            return Ok(0);
        };
        let (table, time) = match history {
            History::Samples => ("node_samples", "sampled_at_unix"),
            History::Rpc => ("rpc_health_checks", "checked_at_unix"),
            History::Transitions => ("node_health_transitions", "at_unix"),
        };
        let mut connection = self.connection()?;
        let node_ids = {
            let mut statement =
                connection.prepare(&format!("SELECT DISTINCT node_id FROM {table}"))?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .with_context(|| format!("failed to load node IDs from {table}"))?
        };
        if node_ids.is_empty() {
            return Ok(0);
        }

        let tx = connection.transaction()?;
        let mut deleted = 0;
        {
            let mut prune = tx.prepare(&format!(
                "DELETE FROM {table}
                 WHERE node_id = ?1 AND ({time}, id) <= (
                     SELECT {time}, id FROM {table}
                     WHERE node_id = ?1
                     ORDER BY {time} DESC, id DESC LIMIT 1 OFFSET ?2
                 )"
            ))?;
            for id in node_ids {
                deleted += prune.execute(params![id, offset])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }
}

pub(crate) use self::node_health::TRANSITIONS_KEPT_PER_NODE;
pub(crate) use self::node_samples::SAMPLES_KEPT_PER_NODE;
