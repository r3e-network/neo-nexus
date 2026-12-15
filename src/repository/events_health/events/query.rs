use super::{filter::*, *};

impl Repository {
    pub fn list_recent_events(&self, limit: usize) -> Result<Vec<RuntimeEvent>> {
        self.list_events(RuntimeEventFilter::new(None, "", limit))
    }

    /// Every event in the journal, newest first.
    ///
    /// A backup carries the whole audit history. Capping it here would drop
    /// entries the workspace still holds, in a file that otherwise looks like a
    /// complete snapshot, and a restore would replace the target's history with
    /// the truncated one.
    pub fn list_all_events(&self) -> Result<Vec<RuntimeEvent>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, occurred_at_unix, node_id, node_name, kind, severity, message
             FROM runtime_events
             ORDER BY occurred_at_unix DESC, id DESC",
        )?;
        let rows = statement.query_map([], event_from_row)?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load runtime events")
    }

    pub fn list_events(&self, filter: RuntimeEventFilter) -> Result<Vec<RuntimeEvent>> {
        let connection = self.connection()?;
        let binding = EventFilterBinding::from_filter(filter);
        let sql = format!(
            "SELECT id, occurred_at_unix, node_id, node_name, kind, severity, message
             FROM runtime_events
             WHERE {EVENT_FILTER_WHERE_SQL}
             ORDER BY occurred_at_unix DESC, id DESC
             LIMIT ?7"
        );
        let mut statement = connection.prepare(&sql)?;
        let rows = statement.query_map(
            params![
                binding.severity,
                binding.query,
                binding.pattern,
                binding.kind,
                binding.node_id,
                binding.workspace_only,
                binding.limit,
            ],
            event_from_row,
        )?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load runtime events")
    }

    pub fn count_events(&self, filter: &RuntimeEventFilter) -> Result<usize> {
        let connection = self.connection()?;
        let binding = EventFilterBinding::from_filter_ref(filter);
        let sql = format!(
            "SELECT COUNT(*)
             FROM runtime_events
             WHERE {EVENT_FILTER_WHERE_SQL}"
        );
        let count = connection.query_row(
            &sql,
            params![
                binding.severity,
                binding.query,
                binding.pattern,
                binding.kind,
                binding.node_id,
                binding.workspace_only
            ],
            |row| row.get::<_, usize>(0),
        )?;
        Ok(count)
    }

    /// How many events of one kind happened after `since_unix`, for one node
    /// or (with `None`) across the whole workspace.
    ///
    /// The budgets that gate agent actions need an exact hourly count. Reading
    /// the newest rows and filtering in Rust read up to two thousand full
    /// messages per kind and silently capped the count there; this asks SQLite
    /// for the count itself through the kind and node indexes.
    pub fn count_events_since(
        &self,
        kind: crate::events::EventKind,
        node_id: Option<&str>,
        since_unix: u64,
    ) -> Result<usize> {
        let connection = self.connection()?;
        let node_id = node_id.map(str::trim).filter(|id| !id.is_empty());
        let count = match node_id {
            Some(node_id) => connection.query_row(
                "SELECT COUNT(*) FROM runtime_events
                  WHERE kind = ?1 AND node_id = ?2 AND occurred_at_unix > ?3",
                params![kind.label(), node_id, since_unix],
                |row| row.get::<_, usize>(0),
            )?,
            None => connection.query_row(
                "SELECT COUNT(*) FROM runtime_events
                  WHERE kind = ?1 AND occurred_at_unix > ?2",
                params![kind.label(), since_unix],
                |row| row.get::<_, usize>(0),
            )?,
        };
        Ok(count)
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/repository/events_filter/tests.rs"]
mod tests;
