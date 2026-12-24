//! Finish a checked read in one transaction. A changed route or process
//! invalidates both the answer and the attribution of an incident.
use super::*;
use crate::{core::chain_comparison::RouteIncident, events::EventKind};
use anyhow::ensure;

impl Repository {
    pub(crate) fn node_route_differences(&self, id: &str) -> Result<Option<NodeDifferences>> {
        let db = self.connection()?;
        let row=db.query_row("SELECT count(*) OVER (),count_for_route,route,method,height,field,observed FROM
            (SELECT *,count(*) OVER (PARTITION BY route) AS count_for_route FROM route_incidents WHERE target=?1 OR witness=?1)
            ORDER BY observed DESC LIMIT 1",[id],|r|Ok(NodeDifferences{
                total:r.get(0)?,on_route:r.get(1)?,route:r.get(2)?,method:r.get(3)?,height:r.get(4)?,field:r.get(5)?,observed:r.get(6)?
            })).optional()?;
        Ok(row)
    }
    pub(crate) fn route_incident_counts(&self) -> Result<std::collections::HashMap<String, usize>> {
        let db = self.connection()?;
        let mut stmt = db.prepare("SELECT route,count(*) FROM route_incidents GROUP BY route")?;
        let counts = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(counts)
    }
    pub(crate) fn route_incidents(&self, name: &str) -> Result<Vec<RouteIncident>> {
        self.read_route(name)?.context("Unknown read route")?;
        let db = self.connection()?;
        let mut stmt=db.prepare("SELECT target,witness,method,height,field,observed FROM route_incidents WHERE route=?1 ORDER BY observed DESC,rowid DESC LIMIT 128")?;
        let items = stmt
            .query_map([name], |r| {
                Ok(RouteIncident {
                    target: r.get(0)?,
                    witness: r.get(1)?,
                    method: r.get(2)?,
                    height: r.get(3)?,
                    field: r.get(4)?,
                    observed: r.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(items)
    }

    pub(crate) fn finish_route_read(
        &self,
        prior: &ReadRoute,
        checked: &ReadRoute,
        nodes: [&NodeConfig; 2],
        audits: &[RouteAudit],
        (method, request_id, difference): (&str, &[u8], Option<&str>),
        active: Option<&dyn Fn() -> bool>,
    ) -> Result<()> {
        let [target, witness] = nodes;
        let mut db = self.connection()?;
        let tx = if difference.is_some() || prior != checked {
            db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?
        } else {
            db.transaction()?
        };
        let saved = tx
            .query_row(
                "SELECT name,node_id,checkpoint FROM read_routes WHERE name=?1",
                [&prior.name],
                read_checkpoint,
            )
            .optional()?;
        ensure!(
            saved.as_ref() == Some(prior),
            "Read route changed. Retry the request"
        );
        for n in nodes {
            check_node(&tx, n)?;
        }
        confirm_reviews(&tx, checked, &nodes)?;
        confirm_audits(&tx, checked, audits)?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT field FROM route_incidents WHERE route=?1 AND request_id=?2",
                params![prior.name, request_id],
                |row| row.get(0),
            )
            .optional()?;
        // The request may expire while SQLite is waiting for the writer.
        ensure!(active.is_none_or(|check| check()), "Read request expired");
        let now = current_unix_time()?;
        let event = if let Some(field) = difference {
            tx.execute("INSERT INTO route_incidents(route,request_id,target,witness,method,height,field,observed)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(route,request_id) DO UPDATE SET
                height=excluded.height,field=excluded.field,observed=excluded.observed",
                params![prior.name,request_id,target.id,witness.id,method,checked.height,field,now])?;
            tx.execute("DELETE FROM route_incidents WHERE rowid IN (SELECT rowid FROM route_incidents WHERE route=?1 ORDER BY observed DESC,rowid DESC LIMIT -1 OFFSET 128)",[&prior.name])?;
            (existing.as_deref()!=Some(field)).then(||(EventKind::RouteResponseMismatch,EventSeverity::Critical,format!("Response mismatch at {field}. Result withheld. Compare execution and client versions before relying on this request.")))
        } else {
            if prior != checked {
                ensure!(
                    tx.execute(
                        "UPDATE read_routes SET checkpoint=?1 WHERE name=?2 AND checkpoint=?3",
                        params![
                            serde_json::to_string(checked)?,
                            prior.name,
                            serde_json::to_string(prior)?
                        ]
                    )? == 1,
                    "Route changed during request"
                );
            }
            if existing.is_some() {
                tx.execute(
                    "DELETE FROM route_incidents WHERE route=?1 AND request_id=?2",
                    params![prior.name, request_id],
                )?;
                Some((EventKind::RouteResponseMatched,EventSeverity::Info,"The same request now agrees. Historical differences may still require investigation.".to_string()))
            } else {
                None
            }
        };
        if let Some((kind, severity, message)) = event {
            let summary = format!(
                "Route {} · {} · {} vs {} · checkpoint {}. {message}",
                prior.name, method, target.id, witness.id, checked.height
            );
            tx.execute("INSERT INTO runtime_events(occurred_at_unix,node_id,node_name,kind,severity,message)
                VALUES(?1,?2,?3,?4,?5,?6)",params![now,target.id,target.name,kind.to_string(),severity.to_string(),summary])?;
        }
        tx.commit()?;
        Ok(())
    }
}

pub(crate) struct NodeDifferences {
    pub total: u64,
    pub on_route: u64,
    pub route: String,
    pub method: String,
    pub height: u64,
    pub field: String,
    pub observed: u64,
}
