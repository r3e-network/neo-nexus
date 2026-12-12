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
