use super::*;

impl Repository {
    pub fn set_plugin_enabled(
        &self,
        node_id: &str,
        plugin_id: PluginId,
        enabled: bool,
    ) -> Result<()> {
        crate::types::validate_node_id(node_id)?;
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        let (status_raw, pid, node_type_raw) = transaction
            .query_row(
                "SELECT status, pid, node_type FROM nodes WHERE id = ?1",
                params![node_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<u32>>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .with_context(|| format!("node {node_id} was not found"))?;
        crate::plugins::ensure_plugin_configuration_supported(
            NodeType::from_str(&node_type_raw)?,
            plugin_id,
        )?;
        let status = NodeStatus::from_str(&status_raw)?;
        if status.is_active() || pid.is_some() {
            anyhow::bail!("stop node {node_id} before changing its plugin configuration");
        }
        transaction.execute(
            "INSERT INTO plugin_states (node_id, plugin_id, enabled)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(node_id, plugin_id)
             DO UPDATE SET enabled = excluded.enabled",
            params![node_id, plugin_id.to_string(), enabled],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn list_plugin_states(&self, node_id: &str) -> Result<Vec<PluginState>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT plugin_id, enabled
             FROM plugin_states
             WHERE node_id = ?1
             ORDER BY plugin_id ASC",
        )?;

        let rows = statement.query_map(params![node_id], |row| {
            let plugin_id_raw: String = row.get(0)?;
            Ok(PluginState {
                plugin_id: PluginId::from_str(&plugin_id_raw)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
                enabled: row.get(1)?,
            })
        })?;

        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load plugin state")
    }
}

impl Repository {
    /// Loads every node's plugin state in one query so fleet views avoid N+1 reads.
    pub fn list_all_plugin_states(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Vec<PluginState>>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT node_id, plugin_id, enabled
             FROM plugin_states
             ORDER BY node_id ASC, plugin_id ASC",
        )?;

        let mut rows = statement.query([])?;
        let mut by_node: std::collections::BTreeMap<String, Vec<PluginState>> =
            std::collections::BTreeMap::new();
        while let Some(row) = rows.next()? {
            let node_id: String = row.get(0)?;
            let plugin_id_raw: String = row.get(1)?;
            let plugin_id = PluginId::from_str(&plugin_id_raw)?;
            let enabled: bool = row.get(2)?;
            by_node
                .entry(node_id)
                .or_default()
                .push(PluginState { plugin_id, enabled });
        }
        Ok(by_node)
    }
}
