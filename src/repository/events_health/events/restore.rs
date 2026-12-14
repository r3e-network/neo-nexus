use super::*;

impl Repository {
    pub fn restore_runtime_events(&self, events: &[RestoredRuntimeEvent]) -> Result<usize> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        let restored = Self::restore_runtime_events_tx(&transaction, events)?;
        transaction.commit()?;
        Ok(restored)
    }

    pub(in crate::repository) fn restore_runtime_events_tx(
        transaction: &rusqlite::Transaction<'_>,
        events: &[RestoredRuntimeEvent],
    ) -> Result<usize> {
        let mut restored = 0;

        for restored_event in events {
            if restored_runtime_event_exists(transaction, restored_event)? {
                continue;
            }

            insert_restored_runtime_event(transaction, restored_event)?;
            // Imported history is never a live notification.
            transaction.execute(
                "DELETE FROM alert_outbox WHERE event_id=?1",
                [transaction.last_insert_rowid()],
            )?;
            restored += 1;
        }

        Ok(restored)
    }
}

fn restored_runtime_event_exists(
    transaction: &rusqlite::Transaction<'_>,
    restored_event: &RestoredRuntimeEvent,
) -> Result<bool> {
    // An archive carries the redacted message, so an entry whose stored text was
    // redacted on the way out never matched itself on the way back in: restoring
    // a workspace's own backup duplicated every event that mentioned a secret,
    // and the copy carried a message the workspace never held. Candidates are
    // narrowed by everything but the message, and each is compared both as
    // stored and as it would have exported.
    let mut statement = transaction.prepare(
        "SELECT message
         FROM runtime_events
         WHERE occurred_at_unix = ?1
           AND node_id IS ?2
           AND node_name IS ?3
           AND kind = ?4
           AND severity = ?5",
    )?;
    let candidates = statement
        .query_map(
            params![
                restored_event.occurred_at_unix,
                restored_event.event.node_id.as_deref(),
                restored_event.event.node_name.as_deref(),
                restored_event.event.kind.to_string(),
                restored_event.event.severity.to_string(),
            ],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok(candidates.iter().any(|stored| {
        stored == &restored_event.event.message
            || crate::redaction::redact_sensitive_text(stored) == restored_event.event.message
    }))
}

fn insert_restored_runtime_event(
    transaction: &rusqlite::Transaction<'_>,
    restored_event: &RestoredRuntimeEvent,
) -> Result<()> {
    transaction.execute(
        "INSERT INTO runtime_events (
            occurred_at_unix, node_id, node_name, kind, severity, message
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            restored_event.occurred_at_unix,
            restored_event.event.node_id.as_deref(),
            restored_event.event.node_name.as_deref(),
            restored_event.event.kind.to_string(),
            restored_event.event.severity.to_string(),
            restored_event.event.message.as_str(),
        ],
    )?;
    Ok(())
}
