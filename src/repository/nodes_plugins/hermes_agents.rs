use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension};

use super::*;
use crate::agents::HermesAgentAssociation;

fn agent_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<HermesAgentAssociation> {
    // Keep grant decoding consistent with the heartbeat UPDATE's enabled = 1.
    let flag = |index| match row.get::<_, i64>(index)? {
        0 => Ok(false),
        1 => Ok(true),
        raw => Err(rusqlite::Error::IntegralValueOutOfRange(index, raw)),
    };
    Ok(HermesAgentAssociation {
        node_id: row.get(0)?,
        enabled: flag(1)?,
        autonomous_healing: flag(2)?,
        last_heartbeat_unix: row.get(3)?,
        agent_version: row.get(4)?,
        recorded: true,
    })
}

impl Repository {
    pub fn save_hermes_agent(&self, assoc: &HermesAgentAssociation) -> Result<()> {
        crate::types::validate_node_id(&assoc.node_id)?;
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO node_hermes_agents (node_id, enabled, autonomous_healing, last_heartbeat, agent_version)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(node_id) DO UPDATE SET
                enabled = excluded.enabled,
                autonomous_healing = excluded.autonomous_healing,
                last_heartbeat = excluded.last_heartbeat,
                agent_version = excluded.agent_version",
            params![
                assoc.node_id,
                assoc.enabled as i32,
                assoc.autonomous_healing as i32,
                assoc.last_heartbeat_unix,
                assoc.agent_version,
            ],
        )?;
        Ok(())
    }

    pub fn load_hermes_agent(&self, node_id: &str) -> Result<Option<HermesAgentAssociation>> {
        crate::types::validate_node_id(node_id)?;
        let connection = self.connection()?;
        Self::load_hermes_agent_on(&connection, node_id)
    }

    pub(in crate::repository) fn load_hermes_agent_on(
        connection: &Connection,
        node_id: &str,
    ) -> Result<Option<HermesAgentAssociation>> {
        let row = connection
            .prepare_cached(
                "SELECT node_id, enabled, autonomous_healing, last_heartbeat, agent_version
                 FROM node_hermes_agents
                 WHERE node_id = ?1",
            )?
            .query_row(params![node_id], agent_row)
            .optional()
            .with_context(|| format!("failed to load Hermes agent for node {node_id}"))?;
        Ok(row)
    }

    /// Record a liveness report from an already-enrolled guest agent.
    ///
    /// Returns whether there was an enabled association to record against. A
    /// heartbeat is a report, not an enrolment: this used to `INSERT` a fully
    /// enabled association — autonomous healing included — for any instance
    /// that sent one, so possession of a credential silently granted a machine
    /// the right to restart a node the operator had never switched on.
    ///
    /// A report that carries no version is still a liveness signal, but it says
    /// nothing about what is deployed. It used to write a made-up default over
    /// whatever an earlier heartbeat had reported, so an agent that identified
    /// itself once and then sent bare heartbeats was recorded as running
    /// something it never claimed.
    pub fn record_hermes_heartbeat(
        &self,
        node_id: &str,
        agent_version: Option<&str>,
    ) -> Result<bool> {
        crate::types::validate_node_id(node_id)?;
        Self::write_heartbeat(&self.connection()?, node_id, agent_version)
    }

    /// A browser may have logged out while this request waited for the writer.
    /// None means expired, distinct from a disabled or missing association.
    pub(crate) fn record_hermes_heartbeat_while(
        &self,
        node_id: &str,
        agent_version: Option<&str>,
        active: impl Fn() -> bool,
    ) -> Result<Option<bool>> {
        crate::types::validate_node_id(node_id)?;
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !active() {
            return Ok(None);
        }
        let recorded = Self::write_heartbeat(&tx, node_id, agent_version)?;
        if !active() {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(recorded))
    }

    fn write_heartbeat(
        connection: &Connection,
        node_id: &str,
        agent_version: Option<&str>,
    ) -> Result<bool> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        let updated = match agent_version {
            Some(version) => connection.execute(
                "UPDATE node_hermes_agents
                    SET last_heartbeat = ?2, agent_version = ?3
                  WHERE node_id = ?1 AND enabled = 1",
                params![node_id, now, version],
            )?,
            None => connection.execute(
                "UPDATE node_hermes_agents
                    SET last_heartbeat = ?2
                  WHERE node_id = ?1 AND enabled = 1",
                params![node_id, now],
            )?,
        };
        Ok(updated > 0)
    }

    pub fn list_hermes_agents(&self) -> Result<Vec<HermesAgentAssociation>> {
        let connection = self.connection()?;
        Self::list_hermes_agents_on(&connection)
    }

    pub(in crate::repository) fn list_hermes_agents_on(
        connection: &Connection,
    ) -> Result<Vec<HermesAgentAssociation>> {
        let mut stmt = connection.prepare(
            "SELECT node_id, enabled, autonomous_healing, last_heartbeat, agent_version
             FROM node_hermes_agents",
        )?;
        let rows = stmt.query_map([], agent_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
