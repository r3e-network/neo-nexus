use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};

pub(in crate::workspace_integrity) fn open_read_only(path: &Path) -> Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )
    .with_context(|| format!("failed to open database {} read-only", path.display()))?;
    connection
        .execute_batch("PRAGMA busy_timeout = 5000;")
        .context("failed to configure SQLite busy timeout")?;
    Ok(connection)
}
