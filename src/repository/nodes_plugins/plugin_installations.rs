use super::*;

impl Repository {
    pub fn upsert_plugin_installation(&self, installation: &PluginInstallation) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO plugin_installations (
                node_id, plugin_id, installed_path, manifest_path, source_path,
                sha256, package_bytes, installed_files, expanded_bytes, installed_at_unix
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(node_id, plugin_id) DO UPDATE SET
                installed_path = excluded.installed_path,
                manifest_path = excluded.manifest_path,
                source_path = excluded.source_path,
                sha256 = excluded.sha256,
                package_bytes = excluded.package_bytes,
                installed_files = excluded.installed_files,
                expanded_bytes = excluded.expanded_bytes,
                installed_at_unix = excluded.installed_at_unix",
            params![
                &installation.node_id,
                installation.plugin_id.to_string(),
                installation.installed_path.to_string_lossy(),
                installation.manifest_path.to_string_lossy(),
                installation.source_path.to_string_lossy(),
                installation.sha256,
                installation.package_bytes,
                installation.installed_files as u64,
                installation.expanded_bytes,
                installation.installed_at_unix,
            ],
        )?;
        Ok(())
    }

    pub fn list_plugin_installations(&self, node_id: &str) -> Result<Vec<PluginInstallation>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT node_id, plugin_id, installed_path, manifest_path, source_path,
                    sha256, package_bytes, installed_files, expanded_bytes, installed_at_unix
             FROM plugin_installations
             WHERE node_id = ?1
             ORDER BY plugin_id ASC",
        )?;
        let rows = statement.query_map(params![node_id], plugin_installation_from_row)?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load plugin installations")
    }

    /// Every plugin installation record, grouped by node id and ordered by
    /// plugin id within a node. One read serves a whole inventory instead of
    /// two connections per node.
    pub fn list_all_plugin_installations(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Vec<PluginInstallation>>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT node_id, plugin_id, installed_path, manifest_path, source_path,
                    sha256, package_bytes, installed_files, expanded_bytes, installed_at_unix
             FROM plugin_installations
             ORDER BY node_id ASC, plugin_id ASC",
        )?;
        let rows = statement.query_map([], plugin_installation_from_row)?;
        let mut grouped: std::collections::BTreeMap<String, Vec<PluginInstallation>> =
            std::collections::BTreeMap::new();
        for row in rows {
            let installation = row?;
            grouped
                .entry(installation.node_id.clone())
                .or_default()
                .push(installation);
        }
        Ok(grouped)
    }

    /// Forget one installation record. The files it names are not touched: the
    /// caller decides what it says about them, and nothing here deletes a
    /// directory a running client may still hold.
    ///
    /// Returns the number of rows removed so a caller can tell a record that
    /// was never there from a delete that failed.
    pub fn delete_plugin_installation(&self, node_id: &str, plugin_id: &str) -> Result<usize> {
        let connection = self.connection()?;
        let deleted = connection.execute(
            "DELETE FROM plugin_installations WHERE node_id = ?1 AND plugin_id = ?2",
            params![node_id, plugin_id],
        )?;
        Ok(deleted)
    }

    pub(in crate::repository) fn replace_plugin_installations_tx(
        transaction: &rusqlite::Transaction<'_>,
        node_id: &str,
        installations: &[PluginInstallation],
    ) -> Result<()> {
        transaction.execute(
            "DELETE FROM plugin_installations WHERE node_id = ?1",
            params![node_id],
        )?;
        for installation in installations {
            transaction.execute(
                "INSERT INTO plugin_installations (
                    node_id, plugin_id, installed_path, manifest_path, source_path,
                    sha256, package_bytes, installed_files, expanded_bytes, installed_at_unix
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    node_id,
                    installation.plugin_id.to_string(),
                    installation.installed_path.to_string_lossy(),
                    installation.manifest_path.to_string_lossy(),
                    installation.source_path.to_string_lossy(),
                    installation.sha256,
                    installation.package_bytes,
                    installation.installed_files as u64,
                    installation.expanded_bytes,
                    installation.installed_at_unix,
                ],
            )?;
        }
        Ok(())
    }
}
