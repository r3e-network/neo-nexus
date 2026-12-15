use super::*;
use crate::{
    core::chain_comparison::upgrade::{self, Baseline, Review},
    events::EventKind,
    types::NodeConfig,
};
use anyhow::{ensure, Context};
use rusqlite::OptionalExtension;

impl Repository {
    pub(crate) fn upgrade_review(&self, node: &str) -> Result<Option<Review>> {
        let raw: Option<String> = self
            .connection()?
            .query_row(
                "SELECT report FROM node_upgrade_reviews WHERE node_id=?1",
                [node],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
    }
    pub(crate) fn pending_upgrades(&self) -> Result<Vec<(String, Review)>> {
        let db = self.connection()?;
        let mut q = db.prepare(
            "SELECT node_id,report FROM node_upgrade_reviews WHERE pending=1 ORDER BY node_id",
        )?;
        let mut rows = q.query([])?;
        let mut pending = Vec::new();
        while let Some(row) = rows.next()? {
            let review: Review = serde_json::from_str(&row.get::<_, String>(1)?)?;
            ensure!(review.pending(), "Inconsistent runtime review");
            pending.push((row.get(0)?, review));
        }
        Ok(pending)
    }
    /// Every stored upgrade acceptance review, keyed by node id.
    pub(crate) fn list_upgrade_reviews(
        &self,
    ) -> Result<std::collections::BTreeMap<String, Review>> {
        let db = self.connection()?;
        let mut q =
            db.prepare("SELECT node_id,report FROM node_upgrade_reviews ORDER BY node_id")?;
        let mut rows = q.query([])?;
        let mut reviews = std::collections::BTreeMap::new();
        while let Some(row) = rows.next()? {
            let node_id: String = row.get(0)?;
            let report: String = row.get(1)?;
            let review: Review = serde_json::from_str(&report)
                .with_context(|| format!("node {node_id} has an unreadable upgrade review"))?;
            reviews.insert(node_id, review);
        }
        Ok(reviews)
    }

    pub(crate) fn allow_upgrade(&self, node: &NodeConfig) -> Result<()> {
        let scope = upgrade::scope(node, &self.lab_groups()?);
        ensure!(!self.connection()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM node_upgrade_reviews WHERE pending=1 AND (scope=?1 OR node_id=?2))",
            params![scope,node.id],|r|r.get::<_,bool>(0))?,"同网尚有运行包待验收，请查看「升级验收」。");
        Ok(())
    }
    pub(super) fn start_review(
        tx: &rusqlite::Transaction<'_>,
        node: &NodeConfig,
        seq: i64,
        baseline: &Baseline,
        now: u64,
    ) -> Result<()> {
        let review = Review::new(seq, baseline.clone(), now);
        let inserted=tx.execute("INSERT INTO node_upgrade_reviews(node_id,scope,pending,report) VALUES(?1,?2,1,?3)
            ON CONFLICT(node_id) DO UPDATE SET scope=excluded.scope,pending=1,report=excluded.report WHERE node_upgrade_reviews.pending=0",
            params![node.id,baseline.scope,serde_json::to_string(&review)?])?;
        ensure!(inserted == 1, "已有待验收版本。");
        Ok(())
    }
    pub(crate) fn commit_upgrade_witness(
        &self,
        plan: &upgrade::WitnessChange,
        message: &str,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let node = self.node_by_name_or_id(&plan.node.id)?;
        ensure!(
            upgrade::WitnessChange::prepare(self, &node, &plan.candidate.id)? == *plan,
            "验收进度或见证已变化，请重新确认。"
        );
        let mut review = self.upgrade_review(&node.id)?.context("验收记录已变化。")?;
        review.replace_witness(&plan.candidate.id)?;
        let count = tx.execute(
            "UPDATE node_upgrade_reviews SET report=?2 WHERE node_id=?1 AND pending=1",
            params![node.id, serde_json::to_string(&review)?],
        )?;
        ensure!(count == 1, "验收已结束。");
        tx.execute("INSERT INTO runtime_events(occurred_at_unix,node_id,node_name,kind,severity,message) VALUES(?1,?2,?3,?4,'info',?5)",
            params![crate::repository::current_unix_time()?,node.id,node.name,EventKind::RuntimeUpgradeReview.to_string(),message])?;
        tx.commit()?;
        Ok(())
    }

    /// Do not release a wave for a different process, version or witness.
    /// Journal a transition in the same transaction as the new evidence.
    pub(crate) fn publish_upgrade_review(
        &self,
        node: &NodeConfig,
        peer: Option<&NodeConfig>,
        before: &Review,
        after: &Review,
        revision: Option<i64>,
    ) -> Result<bool> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if self.node_by_name_or_id(&node.id)? != *node
            || self.upgrade_review(&node.id)?.as_ref() != Some(before)
            || crate::core::runtime_change::registered_revision(self, node)? != revision
        {
            return Ok(false);
        }
        if let Some(p) = peer {
            if self.node_by_name_or_id(&p.id)? != *p {
                return Ok(false);
            }
        }
        if !after.pending() {
            ensure!(
                revision.is_some() && after.checked_version == revision,
                "Unconfirmed upgrade binding"
            );
            ensure!(
                before.witness_id() == peer.map(|n| n.id.as_str()),
                "Missing upgrade witness"
            );
            for n in std::iter::once(node).chain(peer) {
                upgrade::require_clean(self, n, before.baseline.magic)?;
            }
        }
        let count = tx.execute(
            "UPDATE node_upgrade_reviews SET pending=?2,report=?3 WHERE node_id=?1 AND pending=1",
            params![node.id, after.pending(), serde_json::to_string(after)?],
        )?;
        ensure!(count == 1, "Review already closed");
        if before.status != after.status && after.status != upgrade::Status::Pending {
            tx.execute("INSERT INTO runtime_events(occurred_at_unix,node_id,node_name,kind,severity,message)
            VALUES (?1,?2,?3,?4,?5,?6)",params![after.checked_at,node.id,node.name,EventKind::RuntimeUpgradeReview.to_string(),
                after.status.severity().to_string(),after.summary()])?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// The operator's exit from an acceptance that cannot complete. The row and
    /// every piece of its evidence stay; only the hold on this network ends,
    /// and nothing here claims the new runtime was verified.
    pub(crate) fn abandon_upgrade_review(
        &self,
        node: &NodeConfig,
        before: &Review,
        after: &Review,
        message: &str,
    ) -> Result<()> {
        ensure!(
            before.pending() && !after.pending(),
            "Unconfirmed upgrade review closure"
        );
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            self.node_by_name_or_id(&node.id)? == *node
                && self.upgrade_review(&node.id)?.as_ref() == Some(before),
            "验收记录已变化，请重新确认。"
        );
        let count = tx.execute(
            "UPDATE node_upgrade_reviews SET pending=0,report=?2 WHERE node_id=?1 AND pending=1",
            params![node.id, serde_json::to_string(after)?],
        )?;
        ensure!(count == 1, "验收已结束。");
        tx.execute("INSERT INTO runtime_events(occurred_at_unix,node_id,node_name,kind,severity,message) VALUES(?1,?2,?3,?4,?5,?6)",
            params![after.checked_at,node.id,node.name,EventKind::RuntimeUpgradeReview.to_string(),
                after.status.severity().to_string(),message])?;
        tx.commit()?;
        Ok(())
    }
}
