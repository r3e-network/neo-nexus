use super::*;

impl Repository {
    pub fn upsert_neo_wallet_profile(&self, profile: &NeoWalletProfile) -> Result<()> {
        let connection = self.connection()?;
        Self::upsert_neo_wallet_profile_on(&connection, profile)
    }

    pub(in crate::repository) fn upsert_neo_wallet_profile_on(
        connection: &Connection,
        profile: &NeoWalletProfile,
    ) -> Result<()> {
        validate_neo_wallet_profile(profile)?;
        let changed = connection.execute(
            "INSERT INTO neo_wallet_profiles (
                id, label, source_path, wallet_version, primary_address,
                contract_public_keys, wallet_sha256, account_count, encrypted_account_count,
                default_account_count, watch_only_account_count, validated_at_unix,
                last_used_at_unix
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET
                label = excluded.label,
                source_path = excluded.source_path,
                wallet_version = excluded.wallet_version,
                primary_address = excluded.primary_address,
                contract_public_keys = excluded.contract_public_keys,
                wallet_sha256 = excluded.wallet_sha256,
                account_count = excluded.account_count,
                encrypted_account_count = excluded.encrypted_account_count,
                default_account_count = excluded.default_account_count,
                watch_only_account_count = excluded.watch_only_account_count,
                validated_at_unix = excluded.validated_at_unix,
                last_used_at_unix = excluded.last_used_at_unix
             WHERE NOT EXISTS (SELECT 1 FROM node_wallets WHERE wallet_profile_id = excluded.id)
                OR (neo_wallet_profiles.wallet_sha256 = excluded.wallet_sha256
                    AND neo_wallet_profiles.primary_address = excluded.primary_address
                    AND neo_wallet_profiles.source_path = excluded.source_path)",
            params![
                &profile.id,
                &profile.label,
                &profile.source_path,
                &profile.wallet_version,
                &profile.primary_address,
                encode_args(&profile.contract_public_keys),
                &profile.wallet_sha256,
                profile.account_count,
                profile.encrypted_account_count,
                profile.default_account_count,
                profile.watch_only_account_count,
                profile.validated_at_unix,
                profile.last_used_at_unix,
            ],
        )?;
        if changed == 0 {
            // The statement matched no row because a node still holds this
            // profile and the write would change its digest, address or path.
            // Naming the holder turns "release the bound wallet profile" from
            // an instruction into something an operator can act on, and during
            // a restore it also says which node the archive does not replace.
            let mut statement = connection.prepare(
                "SELECT COALESCE(nodes.name, node_wallets.node_id)
                   FROM node_wallets
                   LEFT JOIN nodes ON nodes.id = node_wallets.node_id
                  WHERE node_wallets.wallet_profile_id = ?1
                  ORDER BY 1",
            )?;
            let holders = statement
                .query_map(params![&profile.id], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<String>>>()?;
            let holders = if holders.is_empty() {
                "a node this workspace no longer lists".to_string()
            } else {
                holders.join(", ")
            };
            anyhow::bail!(
                "wallet profile \"{}\" ({}) is bound to {holders}, so its file or identity cannot be replaced; release that binding, or restore the node holding it",
                profile.label,
                profile.id
            );
        }
        Ok(())
    }

    pub fn list_neo_wallet_profiles(&self) -> Result<Vec<NeoWalletProfile>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT id, label, source_path, wallet_version, primary_address,
                    contract_public_keys, wallet_sha256, account_count, encrypted_account_count,
                    default_account_count, watch_only_account_count, validated_at_unix,
                    last_used_at_unix
             FROM neo_wallet_profiles
             ORDER BY label COLLATE NOCASE ASC, id ASC",
        )?;
        let rows = statement.query_map([], neo_wallet_profile_from_row)?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load Neo wallet profiles")
    }

    pub fn mark_neo_wallet_profile_used(&self, id: &str, used_at_unix: u64) -> Result<()> {
        let connection = self.connection()?;
        let changed = connection.execute(
            "UPDATE neo_wallet_profiles
             SET last_used_at_unix = ?1
             WHERE id = ?2",
            params![used_at_unix, id],
        )?;
        ensure_affected_rows(changed, "Neo wallet profile", id)?;
        Ok(())
    }

    pub fn delete_neo_wallet_profile(&self, id: &str) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        let bound: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM node_wallets WHERE wallet_profile_id = ?1)",
            params![id],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            !bound,
            "release the wallet profile from its node before deleting it"
        );
        let deleted =
            transaction.execute("DELETE FROM neo_wallet_profiles WHERE id = ?1", params![id])?;
        ensure_affected_rows(deleted, "Neo wallet profile", id)?;
        transaction.commit()?;
        Ok(())
    }
}
