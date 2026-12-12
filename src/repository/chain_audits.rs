//! A shared record of observed execution, separate from the clients' native
//! block stores. Scheduled and operator-requested monitoring passes advance
//! a pair's cursor. Ordinary range queries leave it unchanged.
use super::*;
use crate::core::chain_comparison::{Audit, AuditCursor, Coverage, DisputedRange, Verdict};
use serde_json::{json, Value};

#[derive(serde::Serialize)]
pub(crate) struct OpenDispute {
    pub nodes: [String; 2],
    pub network_id: u64,
    pub genesis: String,
    pub height: u64,
    pub through: u64,
    pub first_evidence: Option<Value>,
    pub execution_review: Option<crate::core::chain_comparison::ExecutionProgress>,
    pub execution_reviews_pending: usize,
    pub sampled_at: u64,
}

#[derive(serde::Serialize)]
pub(crate) struct AuditProgress {
    pub nodes: [String; 2],
    pub network_id: u64,
    pub genesis: String,
    pub sampled_at: u64,
    pub last_height: u64,
    pub high_water: u64,
    pub remaining: u64,
    pub next_range: Option<DisputedRange>,
    pub last_retried: usize,
    pub last_missing: usize,
    pub disputed: Option<DisputedRange>,
    pub execution_review: Option<crate::core::chain_comparison::ExecutionProgress>,
    pub execution_reviews_pending: usize,
}

impl OpenDispute {
    pub fn review_end(&self) -> u64 {
        self.through.min(self.height.saturating_add(63))
    }
}

fn ordered<'a>(a: &'a str, b: &'a str) -> (&'a str, &'a str) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

impl Repository {
    /// Cache admission may discover an old divergence outside the monitor's
    /// rolling window. Extend its hold without moving the monitoring cursor.
    pub(crate) fn hold_cache_dispute(&self, audit: &Audit) -> Result<bool> {
        let Some(mut span) = audit.pending_review else {
            return Ok(false);
        };
        let r = &audit.focus;
        anyhow::ensure!(
            r.divergence.is_some() && r.left.genesis == r.right.genesis,
            "Invalid cache disagreement"
        );
        let (a, b) = ordered(&r.left.node_id, &r.right.node_id);
        let net = r.network_id.to_string();
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let old:Option<(Option<String>,Option<String>)>=tx.query_row("SELECT disputed_span,coverage FROM chain_audits WHERE first_node=?1 AND second_node=?2 AND network_id=?3 AND genesis=?4",
            params![a,b,net,r.left.genesis],|row|Ok((row.get(0)?,row.get(1)?))).optional()?;
        let (old_span, raw) = old.unwrap_or_default();
        let mut coverage = raw
            .as_deref()
            .map(serde_json::from_str::<Coverage>)
            .transpose()?
            .unwrap_or_default();
        let mut duplicate = false;
        if let Some(raw) = old_span {
            let prior: DisputedRange = serde_json::from_str(&raw)?;
            duplicate = prior.from <= span.from && prior.through >= span.through;
            span.from = span.from.min(prior.from);
            span.through = span.through.max(prior.through);
        }
        if let Some(progress) = audit.coverage.review_at(r.height) {
            if coverage.save_review(progress.clone(), true) {
                duplicate = false;
            }
        }
        if duplicate {
            return Ok(false);
        }
        let evidence = json!({"height":r.height,"left":r.left,"right":r.right,"verdict":r.verdict,
            "execution":audit.execution,"witnesses":audit.witnesses,"origin":"cache_admission"})
        .to_string();
        tx.execute("INSERT INTO chain_audits(first_node,second_node,network_id,genesis,last_height,disputed_span,evidence,sampled_at,coverage,revision)
              VALUES (?1,?2,?3,?4,'0',?5,?6,?7,?8,1)
              ON CONFLICT(first_node,second_node,network_id,genesis) DO UPDATE SET
              disputed_span=excluded.disputed_span, evidence=CASE WHEN chain_audits.disputed_span IS NULL THEN excluded.evidence ELSE COALESCE(chain_audits.evidence,excluded.evidence) END,
              sampled_at=excluded.sampled_at,coverage=excluded.coverage,revision=chain_audits.revision+1",
              params![a,b,net,r.left.genesis,serde_json::to_string(&span)?,evidence,current_unix_time()?,serde_json::to_string(&coverage)?])?;
        tx.commit()?;
        Ok(true)
    }

    // A new replica can change the normal anchor and its neighbors. Keep
    // unresolved pairs scheduled independently of changes to that topology.
    pub(crate) fn unfinished_chain_pairs(&self) -> Result<Vec<(String, String)>> {
        let db = self.connection()?;
        let mut query = db.prepare(
            "SELECT DISTINCT first_node,second_node FROM chain_audits
            WHERE disputed_span IS NOT NULL OR json_array_length(coverage,'$.pending')>0
            ORDER BY first_node,second_node",
        )?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub(crate) fn chain_progress(&self, selected: Option<&str>) -> Result<Vec<AuditProgress>> {
        let db = self.connection()?;
        let mut query=db.prepare("SELECT first_node,second_node,network_id,genesis,last_height,coverage,disputed_span,sampled_at
            FROM chain_audits WHERE (?1 IS NULL OR first_node=?1 OR second_node=?1)
            ORDER BY disputed_span IS NOT NULL DESC, json_array_length(coverage,'$.pending')>0 DESC, sampled_at DESC,first_node,second_node LIMIT 100")?;
        let mut rows = query.query([selected])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            let last_height = row.get::<_, String>(4)?.parse()?;
            let coverage: Coverage = row
                .get::<_, Option<String>>(5)?
                .map(|s| serde_json::from_str(&s))
                .transpose()?
                .unwrap_or_default();
            records.push(AuditProgress {
                nodes: [row.get(0)?, row.get(1)?],
                network_id: row.get::<_, String>(2)?.parse()?,
                genesis: row.get(3)?,
                sampled_at: row.get(7)?,
                last_height,
                high_water: coverage.high_water.max(last_height),
                remaining: coverage.remaining(),
                next_range: coverage.pending.first().copied(),
                last_retried: coverage.retried,
                last_missing: coverage.missing,
                execution_reviews_pending: coverage.execution_reviews.len(),
                execution_review: coverage.execution_reviews.into_iter().next(),
                disputed: row
                    .get::<_, Option<String>>(6)?
                    .map(|s| serde_json::from_str(&s))
                    .transpose()?,
            });
        }
        Ok(records)
    }

    pub(crate) fn chain_cursor(
        &self,
        a: &str,
        b: &str,
        network: u64,
        genesis: &str,
    ) -> Result<AuditCursor> {
        let (a, b) = ordered(a, b);
        let row: Option<(String, Option<String>, Option<String>, i64)> = self
            .connection()?
            .query_row(
                "SELECT last_height,disputed_span,coverage,revision FROM chain_audits
             WHERE first_node=?1 AND second_node=?2 AND network_id=?3 AND genesis=?4",
                params![a, b, network.to_string(), genesis],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        match row {
            Some((last, disputed, coverage, revision)) => Ok(AuditCursor {
                last: Some(last.parse()?),
                disputed: disputed.map(|s| serde_json::from_str(&s)).transpose()?,
                coverage: coverage
                    .map(|s| serde_json::from_str(&s))
                    .transpose()?
                    .unwrap_or_default(),
                revision,
            }),
            None => Ok(AuditCursor::default()),
        }
    }

    pub(crate) fn record_chain_audit(&self, audit: &Audit) -> Result<()> {
        let r = &audit.focus;
        if r.verdict == Verdict::DifferentGenesis {
            return Ok(());
        }
        let (a, b) = ordered(&r.left.node_id, &r.right.node_id);
        let incident = audit.pending_review;
        let evidence = incident.filter(|_| r.divergence.is_some()).map(|_| {
            json!({
                "height":r.height,"left":r.left, "right":r.right, "verdict":r.verdict,
                "execution":audit.execution, "witnesses":audit.witnesses
            })
            .to_string()
        });
        let affected = self.connection()?.execute(
            "INSERT INTO chain_audits(first_node,second_node,network_id,genesis,last_height,disputed_span,evidence,sampled_at,coverage,revision)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10+1)
             ON CONFLICT(first_node,second_node,network_id,genesis) DO UPDATE SET
             last_height=excluded.last_height, disputed_span=excluded.disputed_span,
             evidence=CASE WHEN excluded.disputed_span IS NOT NULL AND chain_audits.disputed_span IS NOT NULL AND ?11
                            THEN COALESCE(chain_audits.evidence,excluded.evidence)
                            ELSE excluded.evidence END,
             sampled_at=excluded.sampled_at,coverage=excluded.coverage,revision=excluded.revision
             WHERE chain_audits.revision=?10",
             params![a,b,r.network_id.to_string(),r.left.genesis,audit.through.to_string(),incident.map(|h|serde_json::to_string(&h)).transpose()?,evidence,current_unix_time()?,serde_json::to_string(&audit.coverage)?,audit.revision,audit.unresolved_at.is_some()]
        )?;
        anyhow::ensure!(
            affected == 1,
            "A newer chain comparison was already saved. Retrying on the next pass"
        );
        Ok(())
    }

    pub(crate) fn open_chain_disputes(&self, selected: Option<&str>) -> Result<Vec<OpenDispute>> {
        let db = self.connection()?;
        let mut query=db.prepare("SELECT first_node,second_node,network_id,genesis,disputed_span,evidence,sampled_at,coverage
            FROM chain_audits WHERE disputed_span IS NOT NULL AND (?1 IS NULL OR first_node=?1 OR second_node=?1)
            ORDER BY sampled_at DESC,first_node,second_node LIMIT 20")?;
        let mut rows = query.query([selected])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            let evidence = row
                .get::<_, Option<String>>(5)?
                .map(|s| serde_json::from_str::<Value>(&s))
                .transpose()?;
            let span: DisputedRange = serde_json::from_str(&row.get::<_, String>(4)?)?;
            let reviews = row
                .get::<_, Option<String>>(7)?
                .map(|s| serde_json::from_str::<Coverage>(&s))
                .transpose()?
                .unwrap_or_default()
                .execution_reviews;
            records.push(OpenDispute {
                nodes: [row.get(0)?, row.get(1)?],
                network_id: row.get::<_, String>(2)?.parse()?,
                genesis: row.get(3)?,
                height: span.from,
                through: span.through,
                first_evidence: evidence,
                execution_reviews_pending: reviews.len(),
                execution_review: reviews
                    .into_iter()
                    .next()
                    .filter(|p| (span.from..=span.through).contains(&p.height)),
                sampled_at: row.get(6)?,
            });
        }
        Ok(records)
    }
}
