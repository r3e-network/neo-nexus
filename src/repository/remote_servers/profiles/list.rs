use super::*;

impl Repository {
    pub fn list_remote_servers(&self) -> Result<Vec<RemoteServerProfile>> {
        Self::list_remote_servers_on(&self.connection()?)
    }

    /// Read policy and profiles consistently, releasing the transaction
    /// before the caller can probe a selected profile.
    pub(crate) fn federation_monitor_snapshot(
        &self,
    ) -> Result<(RemoteFederationMonitorPolicy, Vec<RemoteServerProfile>)> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        let policy = Self::federation_policy_on(&tx)?;
        let profiles = if policy.enabled {
            Self::list_remote_servers_on(&tx)?
        } else {
            Vec::new()
        };
        tx.commit()?;
        Ok((policy, profiles))
    }

    fn list_remote_servers_on(connection: &Connection) -> Result<Vec<RemoteServerProfile>> {
        let mut statement = connection.prepare(
            "SELECT id, name, base_url, description, enabled, created_at_unix, updated_at_unix
             FROM remote_servers
             ORDER BY enabled DESC, name COLLATE NOCASE ASC, id ASC",
        )?;
        let rows = statement.query_map([], remote_server_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to load remote server profiles")
    }
}
