//! Comparing a workspace against one this build would create.
//!
//! Not against a list. Two declarations of one schema drift, because only one
//! of them is exercised — and this one already had: the required-table list
//! omitted `node_signer_bindings`, whose unique index is the anti-double-signing
//! constraint, along with `node_hermes_agents`, `node_runtime_quarantine` and
//! `api_tokens`.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};

use crate::workspace_integrity::{IndexSpec, RequiredIndexCheck, RequiredTableCheck};

use super::super::schema::ReferenceSchema;
use super::sqlite;

pub(in crate::workspace_integrity) fn required_table_checks(
    connection: &Connection,
    reference: &ReferenceSchema,
) -> Result<Vec<RequiredTableCheck>> {
    reference
        .tables
        .iter()
        .map(|(table, expected)| {
            let columns = table_columns(connection, table)?;
            let missing_columns = expected
                .iter()
                .filter(|column| !columns.contains(*column))
                .cloned()
                .collect::<Vec<_>>();
            Ok(RequiredTableCheck {
                table: table.clone(),
                present: !columns.is_empty(),
                column_count: columns.len(),
                expected_column_count: expected.len(),
                missing_columns,
            })
        })
        .collect()
}

pub(in crate::workspace_integrity) fn required_index_checks(
    connection: &Connection,
    reference: &ReferenceSchema,
) -> Result<Vec<RequiredIndexCheck>> {
    let mut checks = Vec::new();
    for (table, expected) in &reference.indexes {
        let present_specs = table_index_specs(connection, table)?;
        for index in expected {
            let matches_spec = match (
                present_specs.get(index),
                reference.index_specs.get(&(table.clone(), index.clone())),
            ) {
                (Some(actual), Some(expected_spec)) => actual == expected_spec,
                (Some(_), None) => true,
                (None, _) => false,
            };
            checks.push(RequiredIndexCheck {
                table: table.clone(),
                index: index.clone(),
                present: matches_spec,
            });
        }
    }
    Ok(checks)
}

fn table_columns(connection: &Connection, table: &str) -> Result<BTreeSet<String>> {
    let mut statement =
        connection.prepare(&format!("PRAGMA table_info({})", sqlite::identifier(table)))?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    let columns = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .with_context(|| format!("failed to inspect table {table}"))?;
    Ok(columns.into_iter().collect())
}

/// What defines a named index: uniqueness, ordered columns, and the stored
/// definition SQL. The SQL is part of the spec because a partial index's
/// `WHERE` predicate or an expression column decides what rows it constrains;
/// the same name and column list without the predicate is a different index.
pub(in crate::workspace_integrity) fn table_index_specs(
    connection: &Connection,
    table: &str,
) -> Result<BTreeMap<String, IndexSpec>> {
    let mut statement =
        connection.prepare(&format!("PRAGMA index_list({})", sqlite::identifier(table)))?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(1)?, row.get::<_, bool>(2)?))
    })?;
    let entries = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .with_context(|| format!("failed to inspect indexes for table {table}"))?;
    let mut specs = BTreeMap::new();
    for (name, unique) in entries {
        let mut info_stmt =
            connection.prepare(&format!("PRAGMA index_info({})", sqlite::identifier(&name)))?;
        let col_rows = info_stmt.query_map([], |row| row.get::<_, Option<String>>(2))?;
        let columns = col_rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .with_context(|| format!("failed to inspect columns for index {name}"))?
            .into_iter()
            .map(|col| col.unwrap_or_default())
            .collect::<Vec<_>>();
        let sql = connection
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='index' AND name=?1",
                [&name],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        specs.insert(name, (unique, columns, normalized_index_sql(sql)));
    }
    Ok(specs)
}

fn normalized_index_sql(sql: Option<String>) -> Option<String> {
    sql.map(|text| {
        text.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase()
    })
}
