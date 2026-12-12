use crate::repository::helpers::{optional_setting, save_setting};
use anyhow::{Context, Result};
use rusqlite::{Connection, Transaction};
use std::{collections::HashMap, str::FromStr};

type Settings = HashMap<String, String>;

/// All scheduling decisions must see a single generation of the policy.
/// A missing setting uses its documented default. Corrupt values must
/// never broaden the window or silently turn signature checks off.
pub(super) fn snapshot(db: &Connection) -> Result<Settings> {
    let mut q =
        db.prepare("SELECT key,value FROM workspace_settings WHERE key GLOB 'runtime_upgrade.*'")?;
    let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn load_bool_or(values: &Settings, key: &str, default: bool) -> Result<bool> {
    let Some(s) = values.get(key) else {
        return Ok(default);
    };
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" | "enabled" => Ok(true),
        "0" | "false" | "no" | "off" | "disabled" => Ok(false),
        _ => anyhow::bail!("Invalid boolean in {key}"),
    }
}

pub(super) fn load_optional_text(values: &Settings, key: &str) -> Option<String> {
    values.get(key).and_then(|s| optional_setting(s))
}

pub(super) fn load_number_or<T: FromStr>(values: &Settings, key: &str, default: T) -> Result<T> {
    values
        .get(key)
        .map(|s| {
            s.parse()
                .ok()
                .with_context(|| format!("Invalid number in {key}"))
        })
        .unwrap_or(Ok(default))
}

pub(super) fn load_optional_number<T: FromStr>(values: &Settings, key: &str) -> Result<Option<T>> {
    values
        .get(key)
        .filter(|s| !s.is_empty())
        .map(|s| {
            s.parse()
                .ok()
                .with_context(|| format!("Invalid timestamp in {key}"))
        })
        .transpose()
}

pub(super) fn save_bool(transaction: &Transaction<'_>, key: &str, value: bool) -> Result<()> {
    save_setting(transaction, key, if value { "true" } else { "false" })
}

pub(super) fn save_display(
    transaction: &Transaction<'_>,
    key: &str,
    value: impl ToString,
) -> Result<()> {
    save_setting(transaction, key, &value.to_string())
}

pub(super) fn save_optional_display<T>(
    transaction: &Transaction<'_>,
    key: &str,
    value: Option<T>,
) -> Result<()>
where
    T: ToString,
{
    save_setting(
        transaction,
        key,
        &value.map_or_else(String::new, |value| value.to_string()),
    )
}
