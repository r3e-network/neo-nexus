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
        let (kind, node) = binding.indexed_filters();
        let sql = format!(
            "SELECT id, occurred_at_unix, node_id, node_name, kind, severity, message
             FROM runtime_events
             WHERE {EVENT_FILTER_WHERE_SQL}{kind}{node}
             ORDER BY occurred_at_unix DESC, id DESC
             LIMIT ?6"
        );
        let mut statement = connection.prepare(&sql)?;
        let rows = statement.query_map(
            params![
                binding.severity,
                binding.kind,
                binding.node_id,
                binding.query,
                binding.pattern,
                binding.limit,
            ],
            event_from_row,
        )?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load runtime events")
    }

    /// Each warning has a matching recovery of the same kind. Seek directly
    /// to the most recent failure, preserving one slot per requested watch.
    pub(crate) fn latest_event_warnings(
        &self,
        kinds: impl Iterator<Item = crate::events::EventKind>,
    ) -> Result<Vec<Option<RuntimeEvent>>> {
        let mut db = self.connection()?;
        let snapshot = db.transaction()?;
        let mut statement = snapshot.prepare(
            "SELECT id, occurred_at_unix, node_id, node_name, kind, severity, message
             FROM runtime_events WHERE kind = ?1 AND severity = ?2
             ORDER BY occurred_at_unix DESC, id DESC LIMIT 1",
        )?;
        kinds
            .map(|kind| {
                statement
                    .query_row(
                        params![kind.label(), EventSeverity::Warning.label()],
                        event_from_row,
                    )
                    .optional()
            })
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load runtime events")
    }

    pub fn count_events(&self, filter: &RuntimeEventFilter) -> Result<usize> {
        let connection = self.connection()?;
        let binding = EventFilterBinding::from_filter_ref(filter);
        // Only an unfiltered count can use SQLite's direct table count.
        if binding.severity.is_none()
            && binding.query.is_empty()
            && binding.kind.is_none()
            && binding.node_id.is_none()
            && !binding.workspace_only
        {
            return Ok(connection
                .query_row("SELECT COUNT(*) FROM runtime_events", [], |row| row.get(0))?);
        }
        let (kind, node) = binding.indexed_filters();
        let sql = format!(
            "SELECT COUNT(*)
             FROM runtime_events
             WHERE {EVENT_FILTER_WHERE_SQL}{kind}{node}"
        );
        let count = connection.query_row(
            &sql,
            params![
                binding.severity,
                binding.kind,
                binding.node_id,
                binding.query,
                binding.pattern,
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
        self.count_event_kinds_since(&[kind], node_id, since_unix)
    }

    /// Read one budget from one snapshot, keeping the indexed per-kind queries.
    pub(crate) fn count_event_kinds_since(
        &self,
        kinds: &[crate::events::EventKind],
        node_id: Option<&str>,
        since_unix: u64,
    ) -> Result<usize> {
        if kinds.is_empty() {
            return Ok(0);
        }
        let connection = self.connection()?;
        let snapshot = (kinds.len() > 1)
            .then(|| connection.unchecked_transaction())
            .transpose()?;
        let db = snapshot.as_deref().unwrap_or(&connection);
        let node_id = node_id.map(str::trim).filter(|id| !id.is_empty());
        let mut statement = db.prepare(if node_id.is_some() {
            "SELECT COUNT(*) FROM runtime_events
             WHERE kind = ?1 AND node_id = ?2 AND occurred_at_unix > ?3"
        } else {
            "SELECT COUNT(*) FROM runtime_events
             WHERE kind = ?1 AND occurred_at_unix > ?2"
        })?;
        let count = |row: &rusqlite::Row<'_>| row.get::<_, usize>(0);
        let mut recent = 0;
        for kind in kinds {
            recent += match node_id {
                Some(id) => statement.query_row(params![kind.label(), id, since_unix], count)?,
                None => statement.query_row(params![kind.label(), since_unix], count)?,
            };
        }
        Ok(recent)
    }

    /// Every event kind the journal actually holds, without a row window.
    ///
    /// The journal filter used to read the newest five hundred events and
    /// derive the kinds from them, so a kind that happened earlier disappeared
    /// from the filter once enough newer entries arrived. An unknown stored
    /// kind still fails the read rather than being dropped: a filter that
    /// silently omitted rows it could not decode would look complete.
    pub fn event_kinds_present(&self) -> Result<Vec<crate::events::EventKind>> {
        let connection = self.connection()?;
        let mut statement =
            connection.prepare("SELECT DISTINCT kind FROM runtime_events ORDER BY kind")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut kinds = Vec::new();
        for row in rows {
            let raw = row?;
            let kind = raw
                .parse::<crate::events::EventKind>()
                .with_context(|| format!("failed to decode event kind {raw}"))?;
            kinds.push(kind);
        }
        Ok(kinds)
    }

    /// Node ids that have an event of `kind` with no later event in
    /// `clearing_kinds`, across the whole journal.
    ///
    /// The watchdog tile used to read the newest two hundred exhausted
    /// entries and drop any node whose marker had been pushed out, and an old
    /// exhausted marker outlived the start or stop that settled it. Asking
    /// whether a later clearing event exists is exact and does not depend on
    /// how many entries other nodes wrote.
    pub fn unresolved_event_node_ids(
        &self,
        kind: crate::events::EventKind,
        clearing_kinds: &[crate::events::EventKind],
    ) -> Result<std::collections::BTreeSet<String>> {
        let connection = self.connection()?;
        let mut values: Vec<String> = vec![kind.label().to_string()];
        let sql = if clearing_kinds.is_empty() {
            "SELECT DISTINCT node_id FROM runtime_events
              WHERE kind = ?1 AND node_id IS NOT NULL"
                .to_string()
        } else {
            values.extend(clearing_kinds.iter().map(|kind| kind.label().to_string()));
            let placeholders = (2..=values.len())
                .map(|index| format!("?{index}"))
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "SELECT DISTINCT e.node_id FROM runtime_events e
                  WHERE e.kind = ?1 AND e.node_id IS NOT NULL
                    AND NOT EXISTS (
                        SELECT 1 FROM runtime_events c
                         WHERE c.node_id = e.node_id
                           AND c.kind IN ({placeholders})
                           AND (c.occurred_at_unix > e.occurred_at_unix
                                OR (c.occurred_at_unix = e.occurred_at_unix AND c.id > e.id))
                    )"
            )
        };
        let mut statement = connection.prepare(&sql)?;
        let rows = statement.query_map(rusqlite::params_from_iter(values), |row| {
            row.get::<_, String>(0)
        })?;
        let mut ids = std::collections::BTreeSet::new();
        for row in rows {
            ids.insert(row?);
        }
        Ok(ids)
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/repository/events_filter/tests.rs"]
mod tests;
