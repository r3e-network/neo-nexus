use super::*;
use crate::core::block_cache::review::Review;
use crate::core::chain_comparison::{Coverage, ReadRoute, RouteAudit};
mod incidents;

// Recheck every sampled pair inside the publication transaction. Another
// monitor may have recorded a disagreement after the first RPC checks.
fn confirm_audits(db: &Connection, route: &ReadRoute, audits: &[RouteAudit]) -> Result<()> {
    anyhow::ensure!(!audits.is_empty(), "Missing route verification");
    let mut query = db.prepare(
        "SELECT revision,disputed_span IS NOT NULL,coverage
        FROM chain_audits WHERE first_node=?1 AND second_node=?2 AND network_id=?3 AND genesis=?4",
    )?;
    for audit in audits {
        let row = query
            .query_row(
                params![
                    audit.first,
                    audit.second,
                    route.network_id.to_string(),
                    route.genesis
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, bool>(1)?,
                        r.get::<_, Option<String>>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((revision, disputed, coverage)) = row else {
            anyhow::ensure!(
                audit.revision == 0,
                "Historical verification record disappeared. Retry after auditing the pair"
            );
            continue;
        };
        if revision == audit.revision {
            continue;
        }
        let latest: Coverage = coverage
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or_default();
        anyhow::ensure!(revision>audit.revision && !disputed && latest.pending.is_empty() && latest.missing==0,
            "Historical evidence changed during verification. Review audit progress before retrying");
    }
    Ok(())
}

fn clear_pair(db: &Connection, name: &str, target: &str, witness: &str) -> Result<()> {
    let pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM route_incidents WHERE route=?1 AND
        ((target=?2 AND witness=?3) OR (target=?3 AND witness=?2)))",
        params![name, target, witness],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        !pending,
        "这对节点仍有查询差异，请先查看「路由异常 {name}」并复核原请求，或选用独立副本。"
    );
    Ok(())
}

fn review_at(db: &Connection, node_id: &str, magic: u32) -> Result<Option<Review>> {
    let Some((revision, text)) = db
        .query_row(
            "SELECT revision,report FROM n3_cache_reviews WHERE node_id=?1 AND magic=?2",
            params![node_id, magic],
            |r| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let report: Review = serde_json::from_str(&text)?;
    anyhow::ensure!(
        report.node_id == node_id && report.magic == magic && report.revision == revision,
        "Invalid cache review record"
    );
    Ok(Some(report))
}

fn confirm_reviews(tx: &Connection, route: &ReadRoute, nodes: &[&NodeConfig]) -> Result<()> {
    if nodes
        .iter()
        .any(|n| n.node_type.family() == crate::types::ChainFamily::NeoN3)
    {
        crate::repository::cache_conflicts::require_clear(tx, u32::try_from(route.network_id)?)?;
    }
    for n in nodes.iter().filter(|n| {
        n.status.is_running() && n.node_type.family() == crate::types::ChainFamily::NeoN3
    }) {
        if let Some(report) = review_at(tx, &n.id, u32::try_from(route.network_id)?)? {
            report.require_clear(&route.genesis)?;
        }
    }
    Ok(())
}

fn read_checkpoint(row: &rusqlite::Row<'_>) -> rusqlite::Result<ReadRoute> {
    let data: String = row.get(2)?;
    let route: ReadRoute = serde_json::from_str(&data).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e))
    })?;
    if row.get::<_, String>(0)? != route.name
        || row.get::<_, String>(1)? != route.node_id
        || route.height == 0
    {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(route)
}

fn check_node(tx: &rusqlite::Transaction<'_>, node: &NodeConfig) -> Result<()> {
    let unchanged: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM nodes WHERE id=?1 AND network=?2 AND node_type=?3
         AND rpc_port=?4 AND status=?5 AND pid IS ?6 AND runtime_version=?7)",
        params![
            node.id,
            node.network.to_string(),
            node.node_type.to_string(),
            node.rpc_port,
            node.status.to_string(),
            node.pid,
            node.runtime_version
        ],
        |r| r.get(0),
    )?;
    anyhow::ensure!(
        unchanged,
        "Node changed during verification. Retry after checking the selected nodes"
    );
    Ok(())
}

impl Repository {
    pub(crate) fn require_clear_route_pair(
        &self,
        name: &str,
        target: &str,
        witness: &str,
    ) -> Result<()> {
        clear_pair(&self.connection()?, name, target, witness)
    }
    pub(crate) fn cache_review(&self, node_id: &str, magic: u32) -> Result<Option<Review>> {
        review_at(&self.connection()?, node_id, magic)
    }

    pub(crate) fn save_cache_review(&self, node: &NodeConfig, report: &Review) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        check_node(&tx, node)?;
        anyhow::ensure!(
            node.id == report.node_id && report.revision > 0,
            "Invalid review target"
        );
        let changed=tx.execute(
            "INSERT INTO n3_cache_reviews(node_id,magic,revision,report)
                SELECT ?1,?2,?3,?4 WHERE ?3=1 OR EXISTS (
                    SELECT 1 FROM n3_cache_reviews WHERE node_id=?1 AND magic=?2 AND revision=?3-1)
                ON CONFLICT(node_id,magic) DO UPDATE SET revision=excluded.revision, report=excluded.report
                    WHERE revision=excluded.revision-1",
            params![node.id,report.magic,report.revision,serde_json::to_string(report)?])?;
        anyhow::ensure!(changed == 1, "另一次巡检已更新记录，请重新读取。");
        tx.commit()?;
        Ok(())
    }
    pub(crate) fn read_route(&self, name: &str) -> Result<Option<ReadRoute>> {
        self.connection()?
            .query_row(
                "SELECT name,node_id,checkpoint FROM read_routes WHERE name=?1",
                [name],
                read_checkpoint,
            )
            .optional()
            .context("Cannot load read route checkpoint")
    }

    pub(crate) fn read_routes(&self) -> Result<Vec<ReadRoute>> {
        let db = self.connection()?;
        let mut query =
            db.prepare("SELECT name,node_id,checkpoint FROM read_routes ORDER BY name")?;
        let data = query
            .query_map([], read_checkpoint)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("Cannot load read route checkpoints")?;
        Ok(data)
    }

    pub(crate) fn confirm_route(&self, route: &ReadRoute, nodes: &[&NodeConfig]) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        confirm_reviews(&tx, route, nodes)?;
        for node in nodes {
            check_node(&tx, node)?;
        }
        let stored = tx
            .query_row(
                "SELECT name,node_id,checkpoint FROM read_routes WHERE name=?1",
                [&route.name],
                read_checkpoint,
            )
            .optional()?;
        anyhow::ensure!(
            stored.as_ref() == Some(route),
            "Read route changed. Retry the request"
        );
        Ok(())
    }

    pub(crate) fn remove_route(&self, name: &str, expected_node: &str) -> Result<()> {
        let count = self.connection()?.execute(
            "DELETE FROM read_routes WHERE name=?1 AND node_id=?2",
            params![name, expected_node],
        )?;
        anyhow::ensure!(
            count == 1,
            "Route missing or target changed. Review current routes"
        );
        Ok(())
    }

    pub(crate) fn save_route(
        &self,
        route: &ReadRoute,
        prior: Option<&ReadRoute>,
        nodes: &[&NodeConfig],
        audits: &[RouteAudit],
    ) -> Result<()> {
        let mut db = self.connection()?;
        // Acquire the writer before checking lifecycle rows. Concurrent
        // monitor commits cannot invalidate a deferred read snapshot.
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for node in nodes {
            check_node(&tx, node)?;
        }
        // Disabling a guard must remain possible, but never authorize a
        // read, a checkpoint advance or a promotion over a new incident.
        if !(route.guard.is_none()
            && prior.is_some_and(|p| {
                p.guard.is_some() && p.node_id == route.node_id && p.height == route.height
            }))
        {
            confirm_reviews(&tx, route, nodes)?;
            confirm_audits(&tx, route, audits)?;
        }
        // A reply mismatch can arrive during live verification. Recheck the
        // prospective pair under the same write lock as the promotion.
        if let Some(guard) = &route.guard {
            if prior.is_some_and(|p| p.node_id != route.node_id) {
                clear_pair(&tx, &route.name, &route.node_id, &guard.witness_id)?;
            }
        }
        let data = serde_json::to_string(route)?;
        let count = if let Some(prior) = prior {
            tx.execute(
                "UPDATE read_routes SET node_id=?1,checkpoint=?2 WHERE name=?3 AND checkpoint=?4 AND node_id=?5",
                params![
                    route.node_id,
                    data,
                    route.name,
                    serde_json::to_string(prior)?, prior.node_id
                ],
            )?
        } else {
            tx.execute(
                "INSERT OR IGNORE INTO read_routes(name,node_id,checkpoint) VALUES(?1,?2,?3)",
                params![route.name, route.node_id, data],
            )?
        };
        anyhow::ensure!(
            count == 1,
            "Read route changed concurrently. Check its current target"
        );
        tx.commit()?;
        Ok(())
    }
}
