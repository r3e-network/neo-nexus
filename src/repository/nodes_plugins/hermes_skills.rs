use std::str::FromStr;

use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension};

use super::*;
use crate::agents::hermes_skill::{
    HermesSkill, HermesSkillOrigin, HermesSkillSave, HermesSkillState, HermesSkillStep,
};

/// The columns every read of this table selects, in the order `row_to_skill`
/// reads them.
const SKILL_COLUMNS: &str = "id, node_id, name, description, steps, origin, state, rationale, created_at_unix, updated_at_unix, use_count, helped_count, last_used_at_unix";

/// A column this build cannot turn back into a skill.
///
/// A row that cannot be decoded is a broken row, not an empty one: reading it
/// as absent would tell an operator a procedure does not exist while the
/// agent's own tools keep offering it.
fn decode_failure(
    column: usize,
    error: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, error.into())
}

fn row_to_skill(row: &rusqlite::Row<'_>) -> rusqlite::Result<HermesSkill> {
    let steps: String = row.get(4)?;
    let steps: Vec<HermesSkillStep> =
        serde_json::from_str(&steps).map_err(|error| decode_failure(4, error))?;
    let origin: String = row.get(5)?;
    let origin = HermesSkillOrigin::from_str(&origin).map_err(|error| decode_failure(5, error))?;
    let state: String = row.get(6)?;
    let state = HermesSkillState::from_str(&state).map_err(|error| decode_failure(6, error))?;
    Ok(HermesSkill {
        id: row.get(0)?,
        node_id: row.get(1)?,
        name: row.get(2)?,
        description: row.get(3)?,
        steps,
        origin,
        state,
        rationale: row.get(7)?,
        created_at_unix: row.get(8)?,
        updated_at_unix: row.get(9)?,
        use_count: row.get(10)?,
        helped_count: row.get(11)?,
        last_used_at_unix: row.get(12)?,
    })
}

impl Repository {
    /// Write a skill, or report that this node already holds one by that name.
    ///
    /// The name check is not a courtesy. Two procedures called "Restart when
    /// stuck" are two different things to an operator reading the list and to
    /// an agent choosing one by name, so the second one is refused rather than
    /// silently shadowing the first. The unique index behind it is the
    /// backstop for a write that slips past the check.
    pub fn save_hermes_skill(&self, skill: &HermesSkill) -> Result<HermesSkillSave> {
        crate::types::validate_node_id(&skill.node_id)?;
        skill.check_shape()?;
        let steps =
            serde_json::to_string(&skill.steps).context("failed to encode a skill's steps")?;
        let connection = self.connection()?;
        let existing: Option<String> = connection
            .query_row(
                "SELECT name FROM hermes_skills
                  WHERE node_id = ?1 AND name = ?2 COLLATE NOCASE AND id <> ?3",
                params![skill.node_id, skill.name.trim(), skill.id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            return Ok(HermesSkillSave::NameTaken { existing });
        }
        connection.execute(
            "INSERT INTO hermes_skills (id, node_id, name, description, steps, origin, state, rationale, created_at_unix, updated_at_unix, use_count, helped_count, last_used_at_unix)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                steps = excluded.steps,
                state = excluded.state,
                rationale = excluded.rationale,
                updated_at_unix = excluded.updated_at_unix",
            params![
                skill.id,
                skill.node_id,
                skill.name.trim(),
                skill.description.trim(),
                steps,
                skill.origin.as_str(),
                skill.state.as_str(),
                skill.rationale,
                skill.created_at_unix,
                skill.updated_at_unix,
                skill.use_count,
                skill.helped_count,
                skill.last_used_at_unix,
            ],
        )?;
        Ok(HermesSkillSave::Saved)
    }

    /// Every stored skill across the workspace, grouped by node and ordered
    /// by name within each node, for workspace inventories that need them
    /// without one connection per node.
    pub fn list_all_hermes_skills(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Vec<HermesSkill>>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(&format!(
            "SELECT {SKILL_COLUMNS} FROM hermes_skills
              ORDER BY node_id ASC, name COLLATE NOCASE ASC"
        ))?;
        let rows = statement.query_map([], row_to_skill)?;
        let mut skills: std::collections::BTreeMap<String, Vec<HermesSkill>> =
            std::collections::BTreeMap::new();
        for row in rows {
            let skill = row?;
            skills.entry(skill.node_id.clone()).or_default().push(skill);
        }
        Ok(skills)
    }

    pub fn list_hermes_skills(&self, node_id: &str) -> Result<Vec<HermesSkill>> {
        crate::types::validate_node_id(node_id)?;
        let connection = self.connection()?;
        let mut statement = connection.prepare(&format!(
            "SELECT {SKILL_COLUMNS} FROM hermes_skills
              WHERE node_id = ?1 ORDER BY name COLLATE NOCASE ASC"
        ))?;
        let rows = statement.query_map(params![node_id], row_to_skill)?;
        let mut skills = Vec::new();
        for row in rows {
            skills.push(row?);
        }
        Ok(skills)
    }

    pub fn load_hermes_skill(&self, node_id: &str, skill_id: &str) -> Result<Option<HermesSkill>> {
        crate::types::validate_node_id(node_id)?;
        let connection = self.connection()?;
        let skill = connection
            .query_row(
                &format!(
                    "SELECT {SKILL_COLUMNS} FROM hermes_skills WHERE node_id = ?1 AND id = ?2"
                ),
                params![node_id, skill_id],
                row_to_skill,
            )
            .optional()
            .with_context(|| format!("failed to load skill {skill_id} for node {node_id}"))?;
        Ok(skill)
    }

    /// Remove one stored skill from this node. `false` means the node held no
    /// skill by that id, which is not the same as having deleted nothing.
    pub fn delete_hermes_skill(&self, node_id: &str, skill_id: &str) -> Result<bool> {
        crate::types::validate_node_id(node_id)?;
        let connection = self.connection()?;
        let deleted = connection.execute(
            "DELETE FROM hermes_skills WHERE node_id = ?1 AND id = ?2",
            params![node_id, skill_id],
        )?;
        Ok(deleted > 0)
    }

    /// Move a skill to a new review state. `false` means this node holds no
    /// skill by that id, which is not the same as having changed nothing.
    pub fn set_hermes_skill_state(
        &self,
        node_id: &str,
        skill_id: &str,
        state: HermesSkillState,
        at_unix: i64,
    ) -> Result<bool> {
        crate::types::validate_node_id(node_id)?;
        let connection = self.connection()?;
        let updated = connection.execute(
            "UPDATE hermes_skills
                SET state = ?3, updated_at_unix = ?4
              WHERE node_id = ?1 AND id = ?2",
            params![node_id, skill_id, state.as_str(), at_unix],
        )?;
        Ok(updated > 0)
    }

    /// Count one use of a skill and whether it helped, as the agent reports it.
    ///
    /// Only an enabled skill is counted. A proposal nobody approved is not in
    /// use, and a rejected one is not evidence; letting an agent inflate the
    /// counters of either would make a skill look adopted before an operator
    /// had seen it. Returns the new counters, or `None` when this node holds
    /// no enabled skill by that id.
    pub fn record_hermes_skill_outcome(
        &self,
        node_id: &str,
        skill_id: &str,
        helped: bool,
        at_unix: i64,
    ) -> Result<Option<(i64, i64)>> {
        crate::types::validate_node_id(node_id)?;
        let connection = self.connection()?;
        let updated = connection.execute(
            "UPDATE hermes_skills
                SET use_count = use_count + 1,
                    helped_count = helped_count + ?3,
                    last_used_at_unix = ?4,
                    updated_at_unix = ?4
              WHERE node_id = ?1 AND id = ?2 AND state = 'enabled'",
            params![node_id, skill_id, i32::from(helped), at_unix],
        )?;
        if updated == 0 {
            return Ok(None);
        }
        let counts = connection.query_row(
            "SELECT use_count, helped_count FROM hermes_skills WHERE node_id = ?1 AND id = ?2",
            params![node_id, skill_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )?;
        Ok(Some(counts))
    }
}
