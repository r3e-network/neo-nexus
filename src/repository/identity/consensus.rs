use super::*;
use crate::core::consensus::monitor::Report as WitnessReport;

fn scope(db: &Connection, node: &NodeConfig) -> Result<String> {
    let identity = binding(db, node)?;
    let encoded = serde_json::to_vec(&(
        identity,
        &node.id,
        node.node_type.to_string(),
        node.network.to_string(),
        &node.runtime_version,
        node.rpc_port,
        node.pid,
        node.status.to_string(),
    ))?;
    Ok(crate::wallet::crypto::sha256_hex(&encoded))
}

impl Repository {
    pub(crate) fn consensus_binding(&self, node: &NodeConfig) -> Result<String> {
        scope(&self.connection()?, node)
    }
    pub(crate) fn consensus_report(&self, id: &str) -> Result<Option<WitnessReport>> {
        let db = self.connection()?;
        let Some((rev, data)) = db
            .query_row(
                "SELECT revision,report FROM consensus_samples WHERE node_id=?1",
                [id],
                |r| Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?
        else {
            return Ok(None);
        };
        let report: WitnessReport = serde_json::from_str(&data)?;
        ensure!(
            rev > 0 && rev == report.revision && report.node_id == id,
            "Invalid consensus sample"
        );
        Ok(Some(report))
    }
    pub(crate) fn save_consensus_report(
        &self,
        node: &NodeConfig,
        r: &WitnessReport,
        audit: Option<NewRuntimeEvent>,
    ) -> Result<()> {
        let mut db = self.connection()?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        ensure!(
            r.node_id == node.id
                && r.binding == scope(&tx, node)?
                && r.source == sources::source(&tx, &node.id)?,
            "签名巡检期间节点或身份已变化。"
        );
        let rev = tx
            .query_row(
                "SELECT revision FROM consensus_samples WHERE node_id=?1",
                [&node.id],
                |r| r.get::<_, u64>(0),
            )
            .optional()?
            .unwrap_or(0);
        ensure!(rev.checked_add(1) == Some(r.revision), "签名巡检已被更新。");
        tx.execute(
            "INSERT INTO consensus_samples(node_id,revision,report) VALUES(?1,?2,?3)
          ON CONFLICT(node_id) DO UPDATE SET revision=excluded.revision,report=excluded.report",
            params![node.id, r.revision, serde_json::to_string(r)?],
        )?;
        if let Some(e) = audit {
            event(&tx, e)?;
        }
        tx.commit()?;
        Ok(())
    }
}
