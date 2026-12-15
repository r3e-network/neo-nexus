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
        // How many rows already here each archived event occurrence is accounted
        // for by. Counting them before any insert keeps an archive's own
        // duplicate occurrences: the first matching ones are the entries this
        // workspace already had, later ones are history the archive really
        // carried twice and must be restored too.
        let mut remaining = std::collections::HashMap::new();
        for restored_event in events {
            let key = restored_event_key(restored_event);
            if let std::collections::hash_map::Entry::Vacant(slot) = remaining.entry(key) {
                slot.insert(restored_runtime_event_matches(transaction, restored_event)?);
            }
        }

        let mut restored = 0;
        for restored_event in events {
            let key = restored_event_key(restored_event);
            let slots = remaining.entry(key).or_insert(0);
            if *slots > 0 {
                *slots -= 1;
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

type RestoredEventKey = (u64, Option<String>, Option<String>, String, String, String);

fn restored_event_key(event: &RestoredRuntimeEvent) -> RestoredEventKey {
    (
        event.occurred_at_unix,
        event.event.node_id.clone(),
        event.event.node_name.clone(),
        event.event.kind.to_string(),
        event.event.severity.to_string(),
        event.event.message.clone(),
    )
}

fn restored_runtime_event_matches(
    transaction: &rusqlite::Transaction<'_>,
    restored_event: &RestoredRuntimeEvent,
) -> Result<usize> {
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
    Ok(candidates
        .iter()
        .filter(|stored| {
            stored.as_str() == restored_event.event.message
                || crate::redaction::redact_sensitive_text(stored) == restored_event.event.message
        })
        .count())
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
