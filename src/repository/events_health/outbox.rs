//! The journal and queue are written together. Reserve before HTTP so a
//! second manager cannot post the same event. A lost reply is ambiguous.
//! Never automatically repeat an attempt with an unknown outcome.
use super::*;
use crate::alerts::{alert_target_label, should_route_alert, AlertDeliveryStatus};

const RETAIN: i64 = 50;
const MAX_ATTEMPTS: u64 = 3;

pub(crate) struct Origin {
    pub name: Option<String>,
    pub kind: String,
    pub severity: String,
}

#[derive(Default)]
pub(crate) struct History {
    pub attempts: Vec<AlertDelivery>,
    pub origins: std::collections::HashMap<i64, Origin>,
}

pub(crate) struct Claim {
    pub event: RuntimeEvent,
    pub policy: AlertRoutingPolicy,
    lease: String,
    attempt: u64,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Summary {
    pub pending: u64,
    pub in_flight: u64,
    pub delayed: u64,
    pub next_retry: Option<u64>,
    pub cooldown_until: Option<u64>,
}

fn retain(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute("DELETE FROM alert_deliveries WHERE id NOT IN (SELECT id FROM alert_deliveries ORDER BY attempted_at_unix DESC,id DESC LIMIT ?1)",[RETAIN])?;
    Ok(())
}

impl Repository {
    pub(crate) fn alert_evidence(
        &self,
        node: Option<&str>,
        limit: usize,
    ) -> Result<(AlertRoutingPolicy, Summary, History)> {
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        Ok((
            Self::alert_policy_on(&tx)?,
            Self::queue_on(&tx, node)?,
            Self::history_on(&tx, node, limit)?,
        ))
    }

    fn history_on(db: &Connection, node: Option<&str>, limit: usize) -> Result<History> {
        let mut q=db.prepare("SELECT d.id,d.event_id,d.attempted_at_unix,d.route_label,d.target,d.status,d.http_status,d.message,
            e.node_name,e.kind,e.severity FROM alert_deliveries d JOIN runtime_events e ON e.id=d.event_id
            WHERE ?1 IS NULL OR e.node_id=?1 ORDER BY d.attempted_at_unix DESC,d.id DESC LIMIT ?2")?;
        let mut history = History::default();
        let mut rows = q.query(params![node, limit.clamp(1, 500)])?;
        while let Some(r) = rows.next()? {
            let d = alert_delivery_from_row(r)?;
            history.origins.insert(
                d.event_id,
                Origin {
                    name: r.get(8)?,
                    kind: r.get(9)?,
                    severity: r.get(10)?,
                },
            );
            history.attempts.push(d);
        }
        Ok(history)
    }
    #[cfg(test)]
    pub(crate) fn alert_summary(&self, node: Option<&str>) -> Result<Summary> {
        Self::queue_on(&self.connection()?, node)
    }

    fn queue_on(db: &Connection, node: Option<&str>) -> Result<Summary> {
        let cooldown: Option<u64> = db
            .query_row(
                "SELECT until_unix FROM alert_cooldown WHERE route=1",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let now = current_unix_time()?;
        Ok(db.query_row(
            "SELECT COUNT(*),COUNT(q.lease),
            COUNT(CASE WHEN q.lease IS NULL AND q.attempts>0 THEN 1 END),
            MIN(CASE WHEN q.lease IS NULL AND q.attempts>0 THEN q.ready_at END)
            FROM alert_outbox q JOIN runtime_events e ON e.id=q.event_id
            WHERE ?1 IS NULL OR e.node_id=?1",
            [node],
            |r| {
                let pending = r.get(0)?;
                Ok(Summary {
                    pending,
                    in_flight: r.get(1)?,
                    delayed: r.get(2)?,
                    next_retry: r
                        .get::<_, Option<u64>>(3)?
                        .map(|t| t.max(cooldown.unwrap_or(0))),
                    cooldown_until: cooldown.filter(|t| *t > now && pending > 0),
                })
            },
        )?)
    }

    pub(in crate::repository) fn cancel_pending_alerts(
        tx: &rusqlite::Transaction<'_>,
        old: &AlertRoutingPolicy,
        drop_all: bool,
    ) -> Result<()> {
        if drop_all {
            tx.execute("DELETE FROM alert_cooldown", [])?;
        }
        tx.execute(
            "UPDATE alert_outbox SET cancelled=1 WHERE ?1 OR NOT EXISTS (
            SELECT 1 FROM eligible_alert_events WHERE id=alert_outbox.event_id)",
            [drop_all],
        )?;
        let label = old
            .webhook_url
            .as_deref()
            .map(alert_target_label)
            .unwrap_or_default();
        let changed=tx.execute("INSERT INTO alert_deliveries(event_id,attempted_at_unix,route_label,target,status,message)
            SELECT event_id,?1,?2,?3,'skipped','Route or scope changed before delivery'
            FROM alert_outbox WHERE cancelled=1 AND lease IS NULL ORDER BY event_id DESC LIMIT ?4",
            params![current_unix_time()?,old.provider.to_string(),label,RETAIN])?;
        tx.execute(
            "DELETE FROM alert_outbox WHERE cancelled=1 AND lease IS NULL",
            [],
        )?;

        if changed > 0 {
            retain(tx)?;
        }
        Ok(())
    }

    pub(crate) fn claim_alert(&self, now: u64) -> Result<Option<Claim>> {
        let mut db = self.connection()?;
        // No write reservation on an idle tick.
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM alert_outbox WHERE ready_at<=?1
             AND (lease IS NOT NULL OR NOT EXISTS(SELECT 1 FROM alert_cooldown WHERE until_unix>?1)))",
            [now],
            |r| r.get::<_, bool>(0),
        )? {
            return Ok(None);
        }
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some((id, attempts, leased)) = tx
            .query_row(
                "SELECT event_id,attempts,lease IS NOT NULL FROM alert_outbox WHERE ready_at<=?1
             AND (lease IS NOT NULL OR NOT EXISTS(SELECT 1 FROM alert_cooldown WHERE until_unix>?1))
             ORDER BY priority DESC,event_id LIMIT 1",
                [now],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, u64>(1)?,
                        r.get::<_, bool>(2)?,
                    ))
                },
            )
            .optional()?
        else {
            return Ok(None);
        };
        let event = self.get_event(&tx, id)?;
        let policy = Self::alert_policy_on(&tx)?;
        if leased || attempts >= MAX_ATTEMPTS || !should_route_alert(&policy, &event) {
            let (status, msg) = if leased {
                ("failed","Prior delivery outcome unknown after interruption. Check the receiver before resending.")
            } else {
                ("skipped", "Delivery is no longer eligible.")
            };
            tx.execute("INSERT INTO alert_deliveries(event_id,attempted_at_unix,route_label,target,status,message)
                VALUES(?1,?2,'workbench','',?3,?4)",params![id,now,status,msg])?;
            tx.execute("DELETE FROM alert_outbox WHERE event_id=?1", [id])?;
            retain(&tx)?;
            tx.commit()?;
            return Ok(None);
        }
        let lease = Uuid::new_v4().to_string();
        let until = now.saturating_add(policy.timeout_seconds + 60);
        tx.execute(
            "UPDATE alert_outbox SET lease=?1,attempts=attempts+1,ready_at=?2 WHERE event_id=?3",
            params![lease, until, id],
        )?;
        tx.commit()?;
        Ok(Some(Claim {
            event,
            policy,
            lease,
            attempt: attempts + 1,
        }))
    }

    pub(crate) fn finish_alert(
        &self,
        claim: &Claim,
        mut report: AlertDeliveryReport,
        retry_after: Option<u64>,
        now: u64,
    ) -> Result<()> {
        let id = claim.event.id;
        anyhow::ensure!(report.event_id == id, "Delivery does not match its claim");
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let cancelled = tx
            .query_row(
                "SELECT cancelled FROM alert_outbox WHERE event_id=?1 AND lease=?2",
                params![id, claim.lease],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
            .context("Alert is no longer reserved")?;
        // Back off the destination, including events arriving after the response.
        // A cancelled request may belong to an obsolete destination.
        if !cancelled && matches!(report.http_status, Some(429 | 503)) {
            if let Some(seconds) = retry_after {
                let wait = seconds.max(if claim.attempt == 1 { 5 } else { 30 });
                tx.execute("INSERT INTO alert_cooldown(route,until_unix) VALUES (1,?1)
                    ON CONFLICT(route) DO UPDATE SET until_unix=MAX(until_unix,excluded.until_unix)",
                    [now.saturating_add(wait)])?;
            }
        }
        let delay = retry_after.filter(|_| {
            !cancelled
                && claim.attempt < MAX_ATTEMPTS
                && report.status == AlertDeliveryStatus::Failed
        });
        if let Some(seconds) = delay {
            let wait = seconds.max(if claim.attempt == 1 { 5 } else { 30 });
            let at = now.saturating_add(wait);
            tx.execute(
                "UPDATE alert_outbox SET lease=NULL,ready_at=?2 WHERE event_id=?1",
                params![id, at],
            )?;
            report.message.push_str(&format!(
                ". Attempt {}/{}. Retry in {wait}s.",
                claim.attempt, MAX_ATTEMPTS
            ));
        } else {
            tx.execute("DELETE FROM alert_outbox WHERE event_id=?1", [id])?;
            if claim.attempt > 1 {
                report
                    .message
                    .push_str(&format!(". Attempt {}/{}.", claim.attempt, MAX_ATTEMPTS));
            }
        }
        tx.execute("INSERT INTO alert_deliveries(event_id,attempted_at_unix,route_label,target,status,http_status,message)
            VALUES(?1,?2,?3,?4,?5,?6,?7)",params![id,now,report.route_label,report.target,report.status.to_string(),report.http_status,report.message])?;
        retain(&tx)?;
        tx.commit()?;
        Ok(())
    }
}
