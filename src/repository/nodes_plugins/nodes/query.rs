use super::*;

impl Repository {
    pub fn list_nodes(&self) -> Result<Vec<NodeConfig>> {
        self.query_nodes(None)
    }

    /// A name can also be a different node's ID. Never guess which one to
    /// operate on, especially for stop, restart or configuration writes.
    pub fn node_by_name_or_id(&self, selector: &str) -> Result<NodeConfig> {
        let mut matches = self.query_nodes(Some(selector))?.into_iter();
        let node = matches
            .next()
            .with_context(|| format!("no node named {selector:?} in the workspace"))?;
        if matches.next().is_some() {
            anyhow::bail!("ambiguous node name or ID {selector:?}; use a unique name or ID");
        }
        Ok(node)
    }

    fn query_nodes(&self, selector: Option<&str>) -> Result<Vec<NodeConfig>> {
        let connection = self.connection()?;
        Self::query_nodes_on(&connection, selector)
    }

    pub(in crate::repository) fn query_nodes_on(
        connection: &Connection,
        selector: Option<&str>,
    ) -> Result<Vec<NodeConfig>> {
        let columns = "SELECT id, name, node_type, network, binary_path, args,
                    runtime_version, storage_engine, rpc_port, p2p_port, ws_port, status, pid
             FROM nodes";
        let query = match selector {
            Some(_) => format!("{columns} WHERE id = ?1 OR name COLLATE BINARY = ?1 LIMIT 2"),
            None => format!("{columns} ORDER BY name COLLATE NOCASE ASC"),
        };
        let mut statement = connection.prepare(&query)?;

        let rows = statement.query_map(rusqlite::params_from_iter(selector), |row| {
            let node_type_raw: String = row.get(2)?;
            let network_raw: String = row.get(3)?;
            let storage_engine_raw: String = row.get(7)?;
            let status_raw: String = row.get(11)?;
            let args_raw: String = row.get(5)?;

            Ok(NodeConfig {
                id: row.get(0)?,
                name: row.get(1)?,
                node_type: NodeType::from_str(&node_type_raw)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
                network: Network::from_str(&network_raw)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
                binary_path: PathBuf::from(row.get::<_, String>(4)?),
                args: decode_args(&args_raw),
                runtime_version: normalize_runtime_version(&row.get::<_, String>(6)?),
                storage_engine: StorageEngine::from_str(&storage_engine_raw)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
                rpc_port: row.get::<_, u16>(8)?,
                p2p_port: row.get::<_, u16>(9)?,
                ws_port: row.get::<_, Option<u16>>(10)?,
                status: NodeStatus::from_str(&status_raw)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
                pid: row.get::<_, Option<u32>>(12)?,
            })
        })?;

        let nodes = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load nodes")?;
        for node in &nodes {
            crate::types::validate_node_id(&node.id)
                .with_context(|| format!("workspace contains unsafe node id {:?}", node.id))?;
        }
        Ok(nodes)
    }
}
