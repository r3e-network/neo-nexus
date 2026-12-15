use super::*;

impl Repository {
    pub fn upsert_runtime_installation(&self, installation: &RuntimeInstallation) -> Result<()> {
        Self::write_installation(&self.connection()?, installation)
    }

    /// Upsert a restored runtime installation record inside the workspace-restore
    /// transaction. The binary it names is not touched.
    pub(in crate::repository) fn upsert_runtime_installation_tx(
        transaction: &rusqlite::Transaction<'_>,
        installation: &RuntimeInstallation,
    ) -> Result<()> {
        Self::write_installation(transaction, installation)
    }

    pub(crate) fn register_scheduled_package(
        &self,
        installation: &RuntimeInstallation,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        anyhow::ensure!(
            !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM runtime_installations WHERE package_id=?1)",
                [&installation.package_id],
                |r| r.get::<_, bool>(0)
            )?,
            "安装包 ID 已登记，请重新检查版本目录。"
        );
        Self::write_installation(&tx, installation)?;
        tx.commit()?;
        Ok(())
    }

    fn write_installation(
        connection: &Connection,
        installation: &RuntimeInstallation,
    ) -> Result<()> {
        connection.execute(
            "INSERT INTO runtime_installations (
                package_id, label, node_type, version, os, arch, binary_path,
                sha256, signature_verified, signer_public_key, bytes, installed_at_unix
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(package_id) DO UPDATE SET
                label = excluded.label,
                node_type = excluded.node_type,
                version = excluded.version,
                os = excluded.os,
                arch = excluded.arch,
                binary_path = excluded.binary_path,
                sha256 = excluded.sha256,
                signature_verified = excluded.signature_verified,
                signer_public_key = excluded.signer_public_key,
                bytes = excluded.bytes,
                installed_at_unix = excluded.installed_at_unix",
            params![
                &installation.package_id,
                &installation.label,
                installation.node_type.to_string(),
                &installation.version,
                &installation.platform.os,
                &installation.platform.arch,
                installation.binary_path.to_string_lossy(),
                &installation.sha256,
                installation.signature_verified,
                &installation.signer_public_key,
                installation.bytes,
                installation.installed_at_unix,
            ],
        )?;
        Ok(())
    }

    pub fn list_runtime_installations(&self) -> Result<Vec<RuntimeInstallation>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT package_id, label, node_type, version, os, arch, binary_path,
                    sha256, signature_verified, signer_public_key, bytes, installed_at_unix
             FROM runtime_installations
             ORDER BY node_type ASC, version DESC, label COLLATE NOCASE ASC",
        )?;
        let rows = statement.query_map([], runtime_installation_from_row)?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load runtime installations")
    }

    /// Forget one installation record. The files it points at are not touched:
    /// the caller decides what it says about them, and nothing here deletes a
    /// binary a running node may still be executing.
    ///
    /// Returns the number of rows removed so a caller can tell a record that
    /// was never there from a delete that failed.
    pub fn delete_runtime_installation(&self, package_id: &str) -> Result<usize> {
        let connection = self.connection()?;
        let deleted = connection.execute(
            "DELETE FROM runtime_installations WHERE package_id = ?1",
            params![package_id],
        )?;
        Ok(deleted)
    }
}
