use super::*;
pub(super) fn append(
    state: &WebState,
    node: &NodeConfig,
    snapshot: &Snapshot,
    intent: &Intent,
    summary: &mut String,
) -> Result<()> {
    let ws = &state.workspace;
    if matches!(intent.action, Stop | Restart) {
        if let Some((id, _)) = state
            .engine_state()
            .repository
            .pending_upgrades()?
            .into_iter()
            .find(|(_, r)| r.witness_id() == Some(node.id.as_str()))
        {
            summary.push_str(&format!("\n该节点正为 {id} 的升级验收作见证。停机期间验收无法通过，同网定时升级将保持暂停。"));
        }
        if let Some(magic) = state
            .engine_state()
            .repository
            .witnessed_cache_network(&node.id)?
        {
            summary.push_str(&format!("\n本节点是网络 {magic} 的区块库见证。停机期间该网络无法追加或补验区块，已有数据仍可读取。"));
        }
        if let Some(job) = state
            .engine_state()
            .repository
            .backfill_jobs()?
            .iter()
            .find(|j| j.source_id == node.id)
        {
            summary.push_str(&format!(
                "\n停机期间将暂停网络 {} 的区块库补验，已完成进度会保留。",
                job.magic
            ));
        }
        let subjects = state
            .engine_state()
            .repository
            .inspection_dependents(&node.id)?;
        if !subjects.is_empty() {
            summary.push_str(&format!(
                "\n停机将中断 {} 台节点的链上巡检。若需持续巡检，请先为以下节点切换巡检来源或身份见证。\n{}",
                subjects.len(),
                crate::core::inspection::affected(&subjects)
            ));
        }
    }
    if matches!(intent.action, Stop | Restart) && snapshot.role == Some(NodeRole::Consensus) {
        let repo = state.engine_state().repository;
        if let Some(magic) = repo.lab_groups()?.get(&node.id) {
            let groups = crate::core::consensus::quorum::overview(
                &repo,
                &ws.list_nodes()?,
                crate::web::time::now_unix(),
            )?;
            let group = groups
                .get(magic)
                .context("私链成员已变化，请重新查看共识概览。")?;
            let after = group.running.saturating_sub(1);
            let impact = if after < group.required {
                "低于门槛，可能中断出块。建议先恢复其他验证人。"
            } else if after == group.required {
                "达到门槛但没有余量，请先核实其余验证人的签名和连接。"
            } else {
                "进程数不代表签名可用，请核对共识概览。"
            };
            summary.push_str(&format!(
                "\n私链 {magic} · 停机期间预计运行 {after}/{} 个验证人 · 门槛 {}。{impact}",
                group.configured, group.required
            ));
        }
    }
    Ok(())
}
