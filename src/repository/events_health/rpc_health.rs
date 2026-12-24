use super::*;

impl Repository {
    pub fn record_rpc_health(
        &self,
        node: &NodeConfig,
        report: &RpcHealthReport,
    ) -> Result<RpcHealthRecord> {
        self.record_rpc_health_at(node, report, current_unix_time()?)
    }

    pub fn record_rpc_health_at(
        &self,
        node: &NodeConfig,
        report: &RpcHealthReport,
        checked_at_unix: u64,
    ) -> Result<RpcHealthRecord> {
        let connection = self.connection()?;
        let mut statement = Self::prepare_rpc_insert(&connection)?;
        Self::insert_rpc_health_on(&mut statement, node, report, checked_at_unix)?;
        self.get_rpc_health_record(&connection, connection.last_insert_rowid())
    }

    pub(super) fn prepare_rpc_insert(
        connection: &Connection,
    ) -> rusqlite::Result<rusqlite::CachedStatement<'_>> {
        connection.prepare_cached(
            "INSERT INTO rpc_health_checks (
                checked_at_unix, node_id, node_name, endpoint, status,
                version, block_count, message
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
    }

    pub(super) fn insert_rpc_health_on(
        statement: &mut rusqlite::Statement<'_>,
        node: &NodeConfig,
        report: &RpcHealthReport,
        checked_at_unix: u64,
    ) -> rusqlite::Result<usize> {
        statement.execute(params![
            checked_at_unix,
            &node.id,
            &node.name,
            &report.endpoint,
            report.status.to_string(),
            report.version.as_deref(),
            report.block_count,
            report.message(),
        ])
    }

    pub fn latest_rpc_health(&self, node_id: &str) -> Result<Option<RpcHealthRecord>> {
        Self::latest_rpc_health_on(&self.connection()?, node_id)
    }

    pub(super) fn latest_rpc_health_on(
        connection: &Connection,
        node_id: &str,
    ) -> Result<Option<RpcHealthRecord>> {
        connection
            .prepare_cached(
                "SELECT id, checked_at_unix, node_id, node_name, endpoint, status,
                        version, block_count, message
                 FROM rpc_health_checks
                 WHERE node_id = ?1
                 ORDER BY checked_at_unix DESC, id DESC
                 LIMIT 1",
            )?
            .query_row(params![node_id], rpc_health_record_from_row)
            .optional()
            .context("failed to load latest RPC health record")
    }

    /// The most recent RPC health probe for every node, keyed by node id.
    ///
    /// Fleet listings asked for this one connection per node; this reads the
    /// per-node index once. The correlated subquery orders by the same keys as
    /// the single-node query, so a tie on checked time still picks the newer row.
    pub fn list_latest_rpc_health(
        &self,
    ) -> Result<std::collections::BTreeMap<String, RpcHealthRecord>> {
        let connection = self.connection()?;
        Self::list_latest_rpc_health_on(&connection)
    }

    pub(in crate::repository) fn list_latest_rpc_health_on(
        connection: &Connection,
    ) -> Result<std::collections::BTreeMap<String, RpcHealthRecord>> {
        let mut statement = connection.prepare(
            "SELECT current.id, current.checked_at_unix, current.node_id,
                    current.node_name, current.endpoint, current.status,
                    current.version, current.block_count, current.message
             FROM (SELECT DISTINCT node_id FROM rpc_health_checks) AS members
             JOIN rpc_health_checks current ON current.id = (
                 SELECT latest.id FROM rpc_health_checks latest
                 WHERE latest.node_id = members.node_id
                 ORDER BY latest.checked_at_unix DESC, latest.id DESC
                 LIMIT 1
             )",
        )?;
        let rows = statement.query_map([], rpc_health_record_from_row)?;
        let mut latest = std::collections::BTreeMap::new();
        for row in rows {
            let record = row?;
            latest.insert(record.node_id.clone(), record);
        }
        Ok(latest)
    }

    pub fn list_rpc_health(&self, node_id: &str, limit: usize) -> Result<Vec<RpcHealthRecord>> {
        let connection = self.connection()?;
        let limit = limit.clamp(1, 100) as i64;
        let mut statement = connection.prepare(
            "SELECT id, checked_at_unix, node_id, node_name, endpoint, status,
                    version, block_count, message
             FROM rpc_health_checks
             WHERE node_id = ?1
             ORDER BY checked_at_unix DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = statement.query_map(params![node_id, limit], rpc_health_record_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load RPC health records")
    }

    pub fn prune_rpc_health_keep_recent_per_node(&self, keep_recent: usize) -> Result<usize> {
        self.prune_history(History::Rpc, keep_recent)
    }
}
