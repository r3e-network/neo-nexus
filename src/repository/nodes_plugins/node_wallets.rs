use anyhow::Result;
use rusqlite::OptionalExtension;

use super::*;

impl Repository {
    /// Records which imported wallet profile a node signs with.
    ///
    /// Only the profile reference is stored. The wallet's password is never
    /// persisted: both clients read it in plaintext from their config file, and
    /// this application fails validation on any wallet that carries a plaintext
    /// secret — keeping one in the workspace database would contradict the
    /// boundary it enforces on everyone else.
    /// A wallet profile is leased to at most one node, for the same reason a
    /// signer key is: the profile names a NEP-6 wallet, and two nodes rendering
    /// the same wallet into their configs are two nodes able to sign with one
    /// key. This lane had no exclusivity check at all while the signer-key lane
    /// beside it refused exactly that, so a restored backup could reintroduce
    /// the state the other lane exists to prevent.
    pub fn set_node_wallet(&self, node_id: &str, profile_id: Option<&str>) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        Self::set_node_wallet_tx(&transaction, node_id, profile_id)?;
        // Binding a profile to a node is the one moment this workspace puts a
        // wallet to work, so it is what `last_used_at_unix` records. The stamp
        // rides the same transaction: a lease committed without it would leave
        // the column claiming a wallet that signs has never been used. A restore
        // writes its rows through `set_node_wallet_tx` and is left alone.
        if let Some(profile_id) = profile_id {
            transaction.execute(
                "UPDATE neo_wallet_profiles SET last_used_at_unix = ?1 WHERE id = ?2",
                rusqlite::params![current_unix_time()?, profile_id],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub(in crate::repository) fn set_node_wallet_tx(
        transaction: &rusqlite::Transaction<'_>,
        node_id: &str,
        profile_id: Option<&str>,
    ) -> Result<()> {
        crate::types::validate_node_id(node_id)?;
        let (status_raw, pid) = transaction
            .query_row(
                "SELECT status, pid FROM nodes WHERE id = ?1",
                rusqlite::params![node_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<u32>>(1)?)),
            )
            .with_context(|| format!("node {node_id} was not found"))?;
        let status = NodeStatus::from_str(&status_raw)?;
        if status.is_active() || pid.is_some() {
            anyhow::bail!("stop node {node_id} before changing its wallet binding");
        }
        match profile_id {
            Some(profile_id) => {
                let existing_owner: Option<String> = transaction
                    .query_row(
                        "SELECT w.node_id FROM node_wallets w
                         LEFT JOIN neo_wallet_profiles owner ON owner.id = w.wallet_profile_id
                         LEFT JOIN neo_wallet_profiles candidate ON candidate.id = ?1
                         WHERE w.node_id <> ?2 AND (w.wallet_profile_id = ?1
                           OR owner.wallet_sha256 = candidate.wallet_sha256 COLLATE NOCASE
                           OR owner.primary_address = candidate.primary_address)
                         LIMIT 1",
                        rusqlite::params![profile_id, node_id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(owner) = existing_owner {
                    anyhow::bail!(
                            "wallet profile '{profile_id}' is already leased to instance '{owner}'. One wallet signs for one node; release it there first."
                        );
                }
                transaction.execute(
                    "INSERT INTO node_wallets (node_id, wallet_profile_id) VALUES (?1, ?2)
                 ON CONFLICT(node_id) DO UPDATE SET wallet_profile_id = excluded.wallet_profile_id",
                    rusqlite::params![node_id, profile_id],
                )?
            }
            None => transaction.execute(
                "DELETE FROM node_wallets WHERE node_id = ?1",
                rusqlite::params![node_id],
            )?,
        };
        Ok(())
    }

    /// The wallet profile assigned to a node, or `None` when it signs with
    /// nothing.
    pub fn load_node_wallet(&self, node_id: &str) -> Result<Option<String>> {
        Self::load_node_wallet_on(&self.connection()?, node_id)
    }

    pub(in crate::repository) fn load_node_wallet_on(
        connection: &Connection,
        node_id: &str,
    ) -> Result<Option<String>> {
        let mut statement =
            connection.prepare("SELECT wallet_profile_id FROM node_wallets WHERE node_id = ?1")?;
        let mut rows = statement.query(rusqlite::params![node_id])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        Ok(Some(row.get(0)?))
    }

    /// Every `(node_id, wallet_profile_id)` lease in the workspace.
    pub fn list_all_node_wallets(&self) -> Result<Vec<(String, String)>> {
        let connection = self.connection()?;
        Self::list_all_node_wallets_on(&connection)
    }

    pub(in crate::repository) fn list_all_node_wallets_on(
        connection: &Connection,
    ) -> Result<Vec<(String, String)>> {
        let mut statement = connection
            .prepare("SELECT node_id, wallet_profile_id FROM node_wallets ORDER BY node_id ASC")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load wallet leases")
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/repository/node_wallets/tests.rs"]
mod tests;
