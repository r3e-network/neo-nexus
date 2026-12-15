use super::*;
use crate::{
    events::EventKind,
    health_events::{
        remote_probe_event_severity, remote_probe_notice, should_record_remote_probe_event,
    },
};

impl Repository {
    pub fn record_remote_server_probe(
        &self,
        report: &RemoteServerProbeReport,
    ) -> Result<RemoteServerProbeRecord> {
        let connection = self.connection()?;
        Self::insert_remote_reading(&connection, report)?;
        self.get_remote_server_probe_record(&connection, connection.last_insert_rowid())
    }

    /// No network I/O while the writer is reserved. Reject a late reply
    /// from a removed, changed or disabled profile. Persist the transition
    /// and the reading together so that the next scan cannot hide an alert.
    pub(crate) fn finish_remote_probe(
        &self,
        profile: &RemoteServerProfile,
        report: &RemoteServerProbeReport,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if !profile.enabled
            || profile.id != report.profile_id
            || profile.base_url != report.base_url
            || !Self::federation_policy_on(&tx)?.enabled
            || self.get_remote_server(&tx, &profile.id)? != *profile
        {
            return Ok(());
        }
        let previous =
            Self::latest_probe_on(&tx, &profile.id)?.filter(|p| p.base_url == report.base_url);
        if previous
            .as_ref()
            .is_some_and(|p| p.checked_at_unix > report.checked_at_unix)
        {
            return Ok(());
        }
        Self::insert_remote_reading(&tx, report)?;
        if should_record_remote_probe_event(previous.map(|p| p.status), report.status) {
            tx.execute("INSERT INTO runtime_events(occurred_at_unix,kind,severity,message) VALUES(?1,?2,?3,?4)",
                params![current_unix_time()?,EventKind::RemoteServerProbed.label(),remote_probe_event_severity(report.status).label(),remote_probe_notice(&profile.name,report.status,&report.message)])?;
        }
        tx.execute("DELETE FROM remote_server_probe_records WHERE remote_server_id=?1 AND id NOT IN
            (SELECT id FROM remote_server_probe_records WHERE remote_server_id=?1 ORDER BY checked_at_unix DESC,id DESC LIMIT 100)",[&profile.id])?;
        tx.commit()?;
        Ok(())
    }

    fn insert_remote_reading(
        connection: &Connection,
        report: &RemoteServerProbeReport,
    ) -> Result<()> {
        connection.execute(
            "INSERT INTO remote_server_probe_records (
                checked_at_unix, remote_server_id, remote_server_name, base_url, status,
                total_nodes, running_nodes, syncing_nodes, error_nodes, total_blocks,
                total_peers, public_node_count, message
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                report.checked_at_unix,
                &report.profile_id,
                &report.profile_name,
                &report.base_url,
                report.status.to_string(),
                report.total_nodes,
                report.running_nodes,
                report.syncing_nodes,
                report.error_nodes,
                report.total_blocks,
                report.total_peers,
                report.public_node_count,
                &report.message,
            ],
        )?;
        Ok(())
    }

    pub fn latest_remote_server_probe(
        &self,
        remote_server_id: &str,
    ) -> Result<Option<RemoteServerProbeRecord>> {
        Self::latest_probe_on(&self.connection()?, remote_server_id)
    }

    /// The most recent probe for every remote server, keyed by server id.
    ///
    /// The federation page and the copilot tool asked for one server at a time,
    /// paying a connection per peer; this reads the latest row per server in one
    /// indexed pass, ordered like the single-server query so a time tie picks
    /// the newer row.
    pub fn list_latest_remote_server_probes(
        &self,
    ) -> Result<std::collections::BTreeMap<String, RemoteServerProbeRecord>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT current.id, current.checked_at_unix, current.remote_server_id,
                    current.remote_server_name, current.base_url, current.status,
                    current.total_nodes, current.running_nodes, current.syncing_nodes,
                    current.error_nodes, current.total_blocks, current.total_peers,
                    current.public_node_count, current.message
             FROM remote_server_probe_records current
             WHERE current.id = (
                 SELECT latest.id FROM remote_server_probe_records latest
                 WHERE latest.remote_server_id = current.remote_server_id
                 ORDER BY latest.checked_at_unix DESC, latest.id DESC
                 LIMIT 1
             )",
        )?;
        let rows = statement.query_map([], remote_server_probe_record_from_row)?;
        let mut latest = std::collections::BTreeMap::new();
        for row in rows {
            let record = row?;
            latest.insert(record.remote_server_id.clone(), record);
        }
        Ok(latest)
    }

    fn latest_probe_on(
        connection: &Connection,
        remote_server_id: &str,
    ) -> Result<Option<RemoteServerProbeRecord>> {
        connection
            .query_row(
                "SELECT id, checked_at_unix, remote_server_id, remote_server_name, base_url,
                        status, total_nodes, running_nodes, syncing_nodes, error_nodes,
                        total_blocks, total_peers, public_node_count, message
                 FROM remote_server_probe_records
                 WHERE remote_server_id = ?1
                 ORDER BY checked_at_unix DESC, id DESC
                 LIMIT 1",
                params![remote_server_id],
                remote_server_probe_record_from_row,
            )
            .optional()
            .context("failed to load latest remote server probe")
    }

    pub fn list_remote_server_probes(
        &self,
        remote_server_id: &str,
        limit: usize,
    ) -> Result<Vec<RemoteServerProbeRecord>> {
        let connection = self.connection()?;
        let limit = limit.clamp(1, 100) as i64;
        let mut statement = connection.prepare(
            "SELECT id, checked_at_unix, remote_server_id, remote_server_name, base_url,
                    status, total_nodes, running_nodes, syncing_nodes, error_nodes,
                    total_blocks, total_peers, public_node_count, message
             FROM remote_server_probe_records
             WHERE remote_server_id = ?1
             ORDER BY checked_at_unix DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = statement.query_map(
            params![remote_server_id, limit],
            remote_server_probe_record_from_row,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load remote server probe records")
    }

    pub fn prune_remote_server_probes_keep_recent_per_profile(
        &self,
        keep_recent: usize,
    ) -> Result<usize> {
        let mut connection = self.connection()?;
        let remote_server_ids = {
            let mut statement = connection
                .prepare("SELECT DISTINCT remote_server_id FROM remote_server_probe_records")?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .context("failed to load remote server probe profile ids")?
        };

        let transaction = connection.transaction()?;
        let mut deleted = 0;
        for remote_server_id in remote_server_ids {
            deleted += transaction.execute(
                "DELETE FROM remote_server_probe_records
                 WHERE remote_server_id = ?1
                   AND id NOT IN (
                       SELECT id FROM remote_server_probe_records
                       WHERE remote_server_id = ?1
                       ORDER BY checked_at_unix DESC, id DESC
                       LIMIT ?2
                   )",
                params![remote_server_id, keep_recent as i64],
            )?;
        }
        transaction.commit()?;
        Ok(deleted)
    }
}
