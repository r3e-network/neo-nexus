//! Where the fleet's current verdict lives.
//!
//! One row per node, replaced in place, plus an append-only record of the
//! changes. Health is computed once, by the observation loop, and read by every
//! surface — a list row and a detail page that each derive it separately
//! eventually disagree, and an operator comparing them has no way to tell which
//! is wrong.

use std::collections::BTreeMap;

use rusqlite::Row;

use super::*;
use crate::observe::{HealthState, HealthTransition, NextStep, NodeHealth, NodeSample, StallScope};

/// How many transitions are kept per node.
///
/// Enough for a node detail page's timeline to cover a long incident without
/// the table growing without bound on a workspace that flaps.
pub(crate) const TRANSITIONS_KEPT_PER_NODE: usize = 100;

const HEALTH_ROWS: &str = "SELECT node_id, state, since_unix, evaluated_at_unix, reason,
        scope, cause, next_label, next_href FROM node_health_state";

pub(super) fn process_event_labels() -> [&'static str; 4] {
    use crate::events::EventKind;
    [
        EventKind::NodeStarted.label(),
        EventKind::NodeRestarted.label(),
        EventKind::NodeStopped.label(),
        EventKind::NodeExited.label(),
    ]
}

impl HealthReader<'_> {
    /// Apply the same process boundary to every consumer of this fleet window.
    /// Samples and lifecycle events have second precision, so a sample from
    /// the same second as a restart cannot establish which process answered.
    pub(crate) fn retain_current_process_samples(
        &self,
        histories: &mut BTreeMap<String, Vec<NodeSample>>,
        since: u64,
    ) -> Result<BTreeMap<String, u64>> {
        if histories.is_empty() {
            return Ok(BTreeMap::new());
        }
        let since = histories
            .values()
            .filter_map(|h| h.last())
            .map(|s| s.sampled_at_unix)
            .fold(since, u64::min);
        let boundaries = self.process_boundaries(None, since)?;
        for (id, at) in &boundaries {
            if let Some(rows) = histories.get_mut(id) {
                rows.truncate(rows.partition_point(|s| s.sampled_at_unix > *at));
            }
        }
        Ok(boundaries)
    }

    /// Last process change for one node or the whole fleet. Both lookups
    /// use the per-node time indexes. A burst of unrelated events cannot
    /// push a recent restart out of an activity panel's display limit.
    pub(crate) fn process_boundaries(
        &self,
        node: Option<&str>,
        since: u64,
    ) -> Result<BTreeMap<String, u64>> {
        let [started, restarted, stopped, exited] = process_event_labels();
        let mut query = self.0.prepare(
            "WITH targets(id) AS (
                SELECT ?1 WHERE ?1 IS NOT NULL
                UNION ALL SELECT id FROM nodes WHERE ?1 IS NULL
             )
             SELECT id,
                (SELECT e.occurred_at_unix FROM runtime_events e
                 WHERE e.node_id=targets.id AND e.occurred_at_unix>=?2
                   AND e.kind IN (?3,?4,?5,?6)
                 ORDER BY e.occurred_at_unix DESC, e.id DESC LIMIT 1),
                (SELECT t.at_unix FROM node_health_transitions t
                 WHERE t.node_id=targets.id AND t.at_unix>=?2
                   AND t.to_state IN (?7,?8)
                 ORDER BY t.at_unix DESC, t.id DESC LIMIT 1)
             FROM targets",
        )?;
        let rows = query.query_map(
            params![
                node,
                since,
                started,
                restarted,
                stopped,
                exited,
                HealthState::Starting.persist_key(),
                HealthState::Stopped.persist_key(),
            ],
            |row| {
                let event: Option<u64> = row.get(1)?;
                let transition: Option<u64> = row.get(2)?;
                Ok((row.get::<_, String>(0)?, event.max(transition)))
            },
        )?;
        let mut boundaries = BTreeMap::new();
        for result in rows {
            if let (id, Some(at)) = result? {
                boundaries.insert(id, at);
            }
        }
        Ok(boundaries)
    }

    /// Display-only projection. A damaged verdict also disqualifies that
    /// node's samples as a reference; query failures still fail the read.
    pub(crate) fn display_health(
        &self,
        histories: Option<&mut BTreeMap<String, Vec<NodeSample>>>,
    ) -> Result<Vec<NodeHealth>> {
        self.read_display_health(histories, None)
    }

    /// Only the selected row is required to decode successfully. Validate
    /// peers just as on the fleet page before using their reference heights.
    pub(crate) fn detail_health(
        &self,
        target: &str,
        histories: &mut BTreeMap<String, Vec<NodeSample>>,
    ) -> Result<Vec<NodeHealth>> {
        crate::types::validate_node_id(target)?;
        if histories.get(target).is_none_or(Vec::is_empty)
            || !histories
                .iter()
                .any(|(id, samples)| id != target && !samples.is_empty())
        {
            return Ok(self.validated_health(target)?.into_iter().collect());
        }
        self.read_display_health(Some(histories), Some(target))
    }

    fn read_display_health(
        &self,
        mut histories: Option<&mut BTreeMap<String, Vec<NodeSample>>>,
        target: Option<&str>,
    ) -> Result<Vec<NodeHealth>> {
        let mut query = self.0.prepare(HEALTH_ROWS)?;
        let mut rows = query.query([])?;
        let mut health = Vec::new();
        while let Some(row) = rows.next()? {
            let Ok(id) = row.get_ref(0)?.as_str() else {
                continue;
            };
            if target == Some(id) {
                health.push(node_health_from_row(row)??);
                continue;
            }
            if histories.as_ref().is_some_and(|rows| {
                rows.get(id)
                    .is_none_or(|samples| target.is_some() && samples.is_empty())
            }) {
                continue;
            }
            match node_health_from_row(row) {
                Ok(Ok(verdict)) => health.push(verdict),
                _ => {
                    if let Some(rows) = histories.as_mut() {
                        rows.remove(id);
                    }
                }
            }
        }
        Ok(health)
    }

    pub(crate) fn load_node_health(&self, node_id: &str) -> Result<Option<NodeHealth>> {
        crate::types::validate_node_id(node_id)?;
        self.validated_health(node_id)
    }

    fn validated_health(&self, node_id: &str) -> Result<Option<NodeHealth>> {
        self.0
            .query_row(
                "SELECT node_id, state, since_unix, evaluated_at_unix, reason,
                        scope, cause, next_label, next_href
                 FROM node_health_state
                 WHERE node_id = ?1",
                params![node_id],
                node_health_from_row,
            )
            .optional()
            .context("failed to load node health")?
            .transpose()
    }

    pub(crate) fn list_node_health(&self) -> Result<Vec<NodeHealth>> {
        Repository::list_node_health_on(self.0)
    }
}

impl Repository {
    pub(crate) fn retain_current_process_samples(
        &self,
        histories: &mut BTreeMap<String, Vec<NodeSample>>,
        since: u64,
    ) -> Result<BTreeMap<String, u64>> {
        if histories.is_empty() {
            return Ok(BTreeMap::new());
        }
        HealthReader(&self.connection()?).retain_current_process_samples(histories, since)
    }

    pub(crate) fn process_boundaries(
        &self,
        node: Option<&str>,
        since: u64,
    ) -> Result<BTreeMap<String, u64>> {
        HealthReader(&self.connection()?).process_boundaries(node, since)
    }

    /// Write the current verdict for a node, replacing any previous one.
    pub fn save_node_health(&self, health: &NodeHealth) -> Result<()> {
        crate::types::validate_node_id(&health.node_id)?;
        let mut connection = self.connection()?;
        write_health_rows(&mut connection, std::iter::once(health))
    }

    /// The normal path prepares once and commits once. A constraint or value
    /// error rolls back the batch before retrying the original single-row
    /// writes. A workspace-wide outage must not wait once per node.
    pub(crate) fn refresh_node_healths<'a>(
        &self,
        rows: impl Iterator<Item = &'a NodeHealth> + Clone,
    ) -> Result<BTreeMap<String, anyhow::Error>> {
        for row in rows.clone() {
            crate::types::validate_node_id(&row.node_id)?;
        }
        let mut connection = self.connection()?;
        connection.busy_timeout(std::time::Duration::from_millis(100))?;
        let mut failures = BTreeMap::new();
        if let Err(error) = write_health_rows(&mut connection, rows.clone()) {
            if !row_failure(&error) {
                return Err(error);
            }
            // Isolate failures even when a trigger raises FAIL after changing
            // the row. Only a committed row can count as a successful refresh.
            for row in rows {
                if let Err(error) = write_health_rows(&mut connection, std::iter::once(row)) {
                    if !row_failure(&error) {
                        return Err(error);
                    }
                    failures.insert(row.node_id.clone(), error);
                }
            }
        }
        Ok(failures)
    }

    pub fn load_node_health(&self, node_id: &str) -> Result<Option<NodeHealth>> {
        crate::types::validate_node_id(node_id)?;
        HealthReader(&self.connection()?).validated_health(node_id)
    }

    /// Every node's current verdict, worst first.
    ///
    /// Ordered by the state enum's own discriminant, which is the guard chain's
    /// precedence — so "what should I look at" is answered by reading from the
    /// top rather than by a sort the caller has to get right. Within a state,
    /// the one that has been there longest comes first.
    pub fn list_node_health(&self) -> Result<Vec<NodeHealth>> {
        let connection = self.connection()?;
        Self::list_node_health_on(&connection)
    }

    pub(in crate::repository) fn list_node_health_on(
        connection: &Connection,
    ) -> Result<Vec<NodeHealth>> {
        let mut statement = connection.prepare(HEALTH_ROWS)?;
        let rows = statement.query_map([], node_health_from_row)?;
        let mut health = Vec::new();
        for row in rows {
            health.push(row??);
        }
        health.sort_by(|left, right| {
            left.state
                .cmp(&right.state)
                .then(left.since_unix.cmp(&right.since_unix))
                .then(left.node_id.cmp(&right.node_id))
        });
        Ok(health)
    }

    pub fn record_health_transition(&self, transition: &HealthTransition) -> Result<()> {
        crate::types::validate_node_id(&transition.node_id)?;
        let connection = self.connection()?;
        connection
            .execute(
                "INSERT INTO node_health_transitions (node_id, at_unix, from_state, to_state, reason)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    transition.node_id,
                    transition.at_unix,
                    transition.from.map(HealthState::persist_key),
                    transition.to.persist_key(),
                    transition.reason,
                ],
            )
            .with_context(|| {
                format!(
                    "failed to record a health transition for node {}",
                    transition.node_id
                )
            })?;
        Ok(())
    }

    /// A node's recent changes of state, newest first.
    pub fn recent_health_transitions(
        &self,
        node_id: &str,
        limit: usize,
    ) -> Result<Vec<HealthTransition>> {
        crate::types::validate_node_id(node_id)?;
        let connection = self.connection()?;
        let limit = limit.clamp(1, TRANSITIONS_KEPT_PER_NODE) as i64;
        let mut statement = connection.prepare(
            "SELECT node_id, at_unix, from_state, to_state, reason
             FROM node_health_transitions
             WHERE node_id = ?1
             ORDER BY at_unix DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![node_id, limit], health_transition_from_row)?;
        let mut transitions = Vec::new();
        for row in rows {
            transitions.push(row??);
        }
        Ok(transitions)
    }

    pub fn prune_health_transitions_keep_recent_per_node(
        &self,
        keep_recent: usize,
    ) -> Result<usize> {
        self.prune_history(History::Transitions, keep_recent)
    }
}

const UPSERT_HEALTH: &str = "INSERT INTO node_health_state (
        node_id, state, since_unix, evaluated_at_unix, reason,
        scope, cause, next_label, next_href
     )
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
     ON CONFLICT(node_id) DO UPDATE SET
        state = excluded.state,
        since_unix = excluded.since_unix,
        evaluated_at_unix = excluded.evaluated_at_unix,
        reason = excluded.reason,
        scope = excluded.scope,
        cause = excluded.cause,
        next_label = excluded.next_label,
        next_href = excluded.next_href";

fn write_health_rows<'a>(
    connection: &mut Connection,
    mut rows: impl Iterator<Item = &'a NodeHealth>,
) -> Result<()> {
    let tx = connection.transaction()?;
    let result = {
        let mut statement = tx.prepare_cached(UPSERT_HEALTH)?;
        rows.try_for_each(|row| write_health(&mut statement, row))
    };
    if let Err(error) = result {
        // RAISE(ROLLBACK) already ended the transaction.
        if !tx.is_autocommit() {
            tx.rollback()?;
        }
        return Err(error);
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn row_failure(error: &anyhow::Error) -> bool {
    match error.downcast_ref::<rusqlite::Error>() {
        Some(rusqlite::Error::SqliteFailure(code, _)) => {
            code.code == rusqlite::ErrorCode::ConstraintViolation
        }
        Some(
            rusqlite::Error::ToSqlConversionFailure(_) | rusqlite::Error::StatementChangedRows(_),
        ) => true,
        _ => false,
    }
}

fn write_health(statement: &mut rusqlite::Statement<'_>, health: &NodeHealth) -> Result<()> {
    let (next_label, next_href) = match &health.next {
        NextStep::Here { label, href } => (label, Some(href)),
        // External advice is text, not a link to a nonexistent page.
        NextStep::External { text } => (text, None),
    };
    statement
        .execute(params![
            health.node_id,
            health.state.persist_key(),
            health.since_unix,
            health.evaluated_at_unix,
            health.reason,
            health.scope.map(StallScope::persist_key),
            health.cause,
            next_label,
            next_href,
        ])
        .and_then(|rows| match rows {
            1 => Ok(()),
            n => Err(rusqlite::Error::StatementChangedRows(n)),
        })
        .with_context(|| format!("failed to save health for node {}", health.node_id))?;
    Ok(())
}

/// A stored state whose string does not name a state this build knows.
///
/// Refused rather than defaulted. A workspace written by a newer build could
/// carry a state this one has never heard of, and mapping it to `Healthy` would
/// turn an unrecognised incident into a pass — while mapping it to `Unknown`
/// would silently discard a real verdict. Neither is something to do quietly.
fn state_from_key(key: &str) -> Result<HealthState> {
    HealthState::from_persist_key(key)
        .ok_or_else(|| anyhow::anyhow!("stored health state is not recognized by this build"))
}

fn node_health_from_row(row: &Row<'_>) -> rusqlite::Result<Result<NodeHealth>> {
    let state: String = row.get(1)?;
    let scope: Option<String> = row.get(5)?;
    let next_label: String = row.get(7)?;
    let next_href: Option<String> = row.get(8)?;
    let node_id: String = row.get(0)?;
    let since_unix: u64 = row.get(2)?;
    let evaluated_at_unix: u64 = row.get(3)?;
    let reason: String = row.get(4)?;
    let cause: Option<String> = row.get(6)?;
    Ok(state_from_key(&state).map(|state| NodeHealth {
        node_id,
        state,
        since_unix,
        evaluated_at_unix,
        reason,
        // An unreadable scope is dropped rather than refused: it qualifies a
        // stall, and losing the qualifier is better than losing the stall.
        scope: scope.as_deref().and_then(StallScope::from_persist_key),
        cause,
        next: match next_href {
            Some(href) => NextStep::here(next_label, href),
            None => NextStep::external(next_label),
        },
    }))
}

fn health_transition_from_row(row: &Row<'_>) -> rusqlite::Result<Result<HealthTransition>> {
    let node_id: String = row.get(0)?;
    let at_unix: u64 = row.get(1)?;
    let from: Option<String> = row.get(2)?;
    let to: String = row.get(3)?;
    let reason: String = row.get(4)?;
    Ok(state_from_key(&to).and_then(|to| {
        Ok(HealthTransition {
            node_id,
            at_unix,
            from: from.as_deref().map(state_from_key).transpose()?,
            to,
            reason,
        })
    }))
}

#[cfg(test)]
#[path = "../../../tests/unit/repository/node_health/tests.rs"]
mod tests;
