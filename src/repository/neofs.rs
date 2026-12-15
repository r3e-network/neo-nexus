use super::*;
use crate::neofs::Endpoint;

impl Repository {
    pub(crate) fn neofs_monitors(&self) -> Result<Vec<Endpoint>> {
        let conn = self.connection()?;
        let mut stmt =
            conn.prepare("SELECT name,service,port FROM neofs_monitors ORDER BY name LIMIT 17")?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u16>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        anyhow::ensure!(rows.len() <= 16, "Too many NeoFS monitors");
        rows.into_iter()
            .map(|(name, kind, port)| Endpoint::new(&name, &kind, port))
            .collect()
    }

    /// Apply the NeoFS monitors an archive carries inside the workspace-restore
    /// transaction. Monitors the archive names are replaced as a set so ports
    /// can move between them; monitors it does not name stay. A port collision
    /// with a kept monitor or a merged total above sixteen is refused with the
    /// conflicting monitor named before anything is written.
    pub(in crate::repository) fn replace_neofs_monitors_tx(
        transaction: &rusqlite::Transaction<'_>,
        monitors: &[RestoredNeoFsMonitor],
    ) -> Result<()> {
        anyhow::ensure!(
            monitors.len() <= 16,
            "backup carries more than 16 NeoFS monitors"
        );
        let mut names = std::collections::BTreeSet::new();
        let mut ports = std::collections::BTreeSet::new();
        let mut endpoints = Vec::with_capacity(monitors.len());
        for monitor in monitors {
            let endpoint = Endpoint::new(&monitor.name, &monitor.service, monitor.port)?;
            anyhow::ensure!(
                names.insert(endpoint.name.to_ascii_lowercase()),
                "backup has duplicate NeoFS monitor name {}",
                endpoint.name
            );
            anyhow::ensure!(
                ports.insert(endpoint.port),
                "backup has duplicate NeoFS monitor port {}",
                endpoint.port
            );
            endpoints.push(endpoint);
        }
        let mut statement = transaction.prepare("SELECT name, port FROM neofs_monitors")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, u16>(1)?))
        })?;
        let mut kept = 0usize;
        for row in rows {
            let (name, port) = row?;
            if names.contains(&name.to_ascii_lowercase()) {
                continue;
            }
            anyhow::ensure!(
                !ports.contains(&port),
                "backup NeoFS monitor port {port} conflicts with workspace monitor {name}"
            );
            kept += 1;
        }
        anyhow::ensure!(
            kept + endpoints.len() <= 16,
            "restoring the archive would register {} NeoFS monitors, above the limit of 16",
            kept + endpoints.len()
        );
        for endpoint in &endpoints {
            transaction.execute(
                "DELETE FROM neofs_monitors WHERE lower(name) = lower(?1)",
                params![endpoint.name],
            )?;
        }
        for endpoint in &endpoints {
            transaction
                .execute(
                    "INSERT INTO neofs_monitors(name,service,port) VALUES(?1,?2,?3)",
                    params![endpoint.name, endpoint.service, endpoint.port],
                )
                .with_context(|| format!("failed to restore NeoFS monitor {}", endpoint.name))?;
        }
        Ok(())
    }

    pub(crate) fn set_neofs_monitor(&self, endpoint: &Endpoint, enabled: bool) -> Result<()> {
        let sql = if enabled {
            "INSERT OR IGNORE INTO neofs_monitors(name,service,port)
             SELECT ?1,?2,?3 WHERE (SELECT COUNT(*) FROM neofs_monitors)<16"
        } else {
            "DELETE FROM neofs_monitors WHERE name=?1 AND service=?2 AND port=?3"
        };
        let changed = self
            .connection()?
            .execute(sql, params![endpoint.name, endpoint.service, endpoint.port])?;
        anyhow::ensure!(
            changed == 1,
            "NeoFS monitor list changed, name or port already used, or 16 monitor limit reached"
        );
        Ok(())
    }
}
