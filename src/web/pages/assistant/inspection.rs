use super::*;

pub(super) fn prepare(
    state: &WebState,
    node: &NodeConfig,
    intent: &Intent,
) -> Result<(Operation, String)> {
    let v = intent.value.trim();
    let result = match intent.action {
        SetInspectionSource | ClearInspectionSource | SetIdentityWitness | ClearIdentityWitness => {
            let repo = &state.engine_state().repository;
            let set = matches!(intent.action, SetInspectionSource | SetIdentityWitness);
            ensure!(set || v.is_empty(), "解除操作无需参数。");
            let change = crate::core::inspection::Change::select(
                repo,
                node,
                set.then_some(v),
                matches!(intent.action, SetIdentityWitness | ClearIdentityWitness),
            )?;
            let summary = change.summary(node);
            (Operation::InspectionSource(Box::new(change)), summary)
        }
        CheckIdentity => {
            let source = state
                .engine_state()
                .repository
                .inspection_source(&node.id)?;
            ensure!(
                v.is_empty()
                    && node.node_type.family() == crate::types::ChainFamily::NeoN3
                    && node.status.is_running()
                    && source.as_ref().map_or(node.rpc_port != 0, |s| s.running),
                "巡检身份无需参数。请先启动 N3 节点，并确保巡检来源或本机 RPC 可用。"
            );
            let list = state.engine_state().repository.identity_watches(&node.id)?;
            let summary = format!(
                "核对节点绑定身份和 {} 项关注，更新身份巡检记录。不会签名。",
                list.len()
            );
            let summary = source.as_ref().map_or_else(
                || summary.clone(),
                |s| format!("{summary}\n{}", s.describe()),
            );
            let witness = state.engine_state().repository.identity_witness(&node.id)?;
            let summary = if let Some(w) = &witness {
                format!(
                    "{summary}\n身份见证 {}。两端在同高同块返回完整且一致的成员名单后才更新记录。若两端提供状态根，也必须一致。",
                    w.name
                )
            } else {
                summary
            };
            (
                Operation::CheckIdentity(list, source.map(Box::new), witness.map(Box::new)),
                summary,
            )
        }

        _ => bail!("不支持的巡检操作。"),
    };
    Ok(result)
}
