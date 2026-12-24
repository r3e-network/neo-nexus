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

fn read_route_on(db: &Connection, name: &str) -> Result<Option<ReadRoute>> {
    db.query_row(
        "SELECT name,node_id,checkpoint FROM read_routes WHERE name=?1",
        [name],
        read_checkpoint,
    )
    .optional()
    .context("Cannot load read route checkpoint")
}

fn route_member(db: &Connection, id: &str) -> Result<NodeConfig> {
    crate::types::validate_node_id(id)?;
    super::query::exact_node(db, id)
        .context("保护成员配置不可用，请检查目标和见证节点。")?
        .context("保护成员缺失，请检查路由。")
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
        if node.network == crate::types::Network::Private {
            anyhow::ensure!(
                Self::member_labs(&tx, Self::private_members(&[node]))?[0] == Some(report.magic),
                "Private lab changed during checkpoint review"
            );
        }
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
        read_route_on(&self.connection()?, name)
    }

    /// Read the checkpoint and both members from one short snapshot. None
    /// means the route exists but has no guard. No lock survives into RPC.
    pub(crate) fn protected_route(
        &self,
        name: &str,
        selected: Option<&str>,
    ) -> Result<Option<(ReadRoute, [NodeConfig; 2])>> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let route = read_route_on(&tx, name)?.context("未找到只读路由。")?;
        let Some(guard) = &route.guard else {
            return Ok(None);
        };
        anyhow::ensure!(
            selected.is_none_or(|id| id == route.node_id),
            "所选节点与路由目标不同，请选择路由主节点或工作区后重试。"
        );
        let members = [
            route_member(&tx, &route.node_id)?,
            route_member(&tx, &guard.witness_id)?,
        ];
        Ok(Some((route, members)))
    }

    /// Single and guarded queries use only the selected route's members.
    pub(crate) fn query_route(
        &self,
        name: &str,
    ) -> Result<(ReadRoute, NodeConfig, Option<NodeConfig>)> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        Self::query_route_on(&tx, name, None)
    }

    fn query_route_on(
        db: &Connection,
        name: &str,
        selected: Option<&NodeConfig>,
    ) -> Result<(ReadRoute, NodeConfig, Option<NodeConfig>)> {
        let route = read_route_on(db, name)?.context("Unknown read route")?;
        anyhow::ensure!(
            selected.is_none_or(|node| node.id == route.node_id),
            "所选节点与路由目标不同，请选择路由主节点或工作区后重试。"
        );
        let current = route_member(db, &route.node_id)?;
        anyhow::ensure!(
            selected.is_none_or(|node| node == &current),
            "节点或网络已变化，请检查路由后重试。"
        );
        let witness = route
            .guard
            .as_ref()
            .map(|guard| route_member(db, &guard.witness_id))
            .transpose()?;
        Ok((route, current, witness))
    }

    pub(crate) fn bound_route(
        &self,
        name: &str,
        selected: Option<&NodeConfig>,
    ) -> Result<crate::repository::BoundRoute> {
        let db = self.connection()?;
        let tx = db.unchecked_transaction()?;
        let (route, primary, witness) = Self::query_route_on(&tx, name, selected)?;
        let mark = match &witness {
            Some(peer) => Self::receipt_mark_on(&tx, &[&primary, peer]),
            None => Self::receipt_mark_on(&tx, &[&primary]),
        }
        .context("无法核验节点进程，请重新查询。")?;
        Ok(crate::repository::BoundRoute {
            route,
            primary,
            witness,
            mark,
        })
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
        let db = self.connection()?;
        let tx = db.unchecked_transaction()?;
        Self::confirm_route_on(&tx, route, nodes)
    }

    fn confirm_route_on(
        tx: &rusqlite::Transaction<'_>,
        route: &ReadRoute,
        nodes: &[&NodeConfig],
    ) -> Result<()> {
        confirm_reviews(tx, route, nodes)?;
        for node in nodes {
            check_node(tx, node)?;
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

    /// Recheck the route and both process lifetimes after any workspace commit.
    /// Ok(true) means a fresh snapshot, Ok(false) reuses a verified revision.
    /// No transaction remains open while waiting for the node.
    pub(crate) fn route_verifier<'a>(
        &self,
        route: &'a ReadRoute,
        nodes: &'a [&'a NodeConfig],
        since: Option<crate::repository::ReceiptMark>,
    ) -> Result<impl Fn() -> Result<bool> + 'a> {
        let labs = Self::lab_guard(Self::private_members(nodes), since);
        let verify = super::query::refreshable_reader(
            self.connection()?,
            true,
            since.map(|m| m.event),
            move |tx, changed| {
                anyhow::ensure!(
                    nodes.iter().all(|node| !changed.contains(&node.id)) && labs(tx)?,
                    "Route member changed during verification"
                );
                Self::confirm_route_on(tx, route, nodes)
            },
        );
        Ok(move || verify(false).map(|((), refreshed)| refreshed))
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
        self.save_route_while(route, prior, nodes, audits, None)
    }

    pub(crate) fn save_route_while(
        &self,
        route: &ReadRoute,
        prior: Option<&ReadRoute>,
        nodes: &[&NodeConfig],
        audits: &[RouteAudit],
        active: Option<&dyn Fn() -> bool>,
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
        anyhow::ensure!(active.is_none_or(|check| check()), "Read request expired");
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
