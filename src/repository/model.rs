use std::path::PathBuf;

use crate::events::NewRuntimeEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreNodeOutcome {
    Created,
    Updated,
}

/// Launch material retained from a backup while the active node is deliberately
/// unbound. It can be exported again for fidelity, but it never reaches a
/// process command until an operator supplies a local replacement.
#[derive(Debug, Clone, PartialEq, Eq)]
/// The launch material a restored node arrived with, held back until an
/// operator confirms it.
///
/// A restore writes an empty binary path and stashes the real one here, so a
/// backup cannot make this host execute a path chosen on another. The operator
/// then has to retype argv the database is already holding — because nothing
/// showed it to them: this was `pub(crate)`, absent from `WorkspaceQueries`,
/// and read only by the backup exporter.
pub struct QuarantinedRuntimeSpec {
    pub binary_path: PathBuf,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceSetting {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredRuntimeEvent {
    pub occurred_at_unix: u64,
    pub event: NewRuntimeEvent,
}

/// A marker that reports whether another connection committed to the
/// workspace while it was held.
///
/// An export reads a workspace through many separate connections, so nothing
/// stops a writer from committing between two of those reads and leaving an
/// archive that contradicts itself — a node recorded with a wallet the
/// archive does not carry, an event naming a node the archive does not hold.
/// The restore is transactional, so that surfaces as a restore that refuses,
/// on the one artefact whose whole purpose is to restore.
///
/// Holding this costs nothing: it never starts a transaction, so it blocks no
/// writer and no reader. It answers the only question that matters — did
/// anything change underneath the reads?
///
/// SQLite's `PRAGMA data_version` is only comparable between two reads on the
/// *same* connection, which is why this holds one rather than comparing values
/// taken from two handles.
pub struct WorkspaceWriteFence {
    connection: rusqlite::Connection,
    version: i64,
}

impl WorkspaceWriteFence {
    /// Take a fence on an open, idle connection.
    pub(crate) fn take(connection: rusqlite::Connection) -> anyhow::Result<Self> {
        let version = read_data_version(&connection)?;
        Ok(Self {
            connection,
            version,
        })
    }

    /// Whether another connection has committed since this fence was taken.
    ///
    /// `false` means every read made while the fence was held saw the same
    /// committed state.
    pub fn has_seen_writes(&self) -> anyhow::Result<bool> {
        Ok(read_data_version(&self.connection)? != self.version)
    }

    /// Hold a read transaction so no other connection can commit until
    /// [`Self::release`] is called.
    ///
    /// The last resort for a workspace written to faster than it can be read:
    /// a writer now waits behind this read instead of racing it. Readers are
    /// unaffected — a shared lock is compatible with another shared lock — so
    /// the reads this is meant to protect keep working.
    pub fn block_writers(&self) -> anyhow::Result<()> {
        self.connection
            .execute_batch("BEGIN; SELECT COUNT(*) FROM nodes;")?;
        Ok(())
    }

    /// End the read transaction started by [`Self::block_writers`].
    pub fn release(&self) -> anyhow::Result<()> {
        self.connection.execute_batch("COMMIT;")?;
        Ok(())
    }
}

fn read_data_version(connection: &rusqlite::Connection) -> anyhow::Result<i64> {
    Ok(connection.query_row("PRAGMA data_version", [], |row| row.get(0))?)
}
