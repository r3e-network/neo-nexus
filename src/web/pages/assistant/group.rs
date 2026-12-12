use super::*;

pub(super) fn prepare_group(state: &WebState, node: &NodeConfig, intent: &Intent) -> Result<Plan> {
    let repo = state.engine_state().repository;
    let groups = repo.lab_groups()?;
    let magic = *groups
        .get(&node.id)
        .context("请选择「私链状态」中的一名托管私链成员。")?;
    let mut members = repo
        .list_nodes()?
        .into_iter()
        .filter(|n| groups.get(&n.id) == Some(&magic))
        .map(|n| snapshot(state, &n))
        .collect::<Result<Vec<_>>>()?;
    members.sort_by(|a, b| a.node.id.cmp(&b.node.id));
    ensure!(
        members.iter().any(|s| &s.node == node),
        "私链成员已变化，请重新选择。"
    );
    let value = intent.value.trim();
    ensure!(
        intent.action == AddReplica || value.is_empty(),
        "请通过选择成员指定私链。"
    );
    let (action, mut summary, package) = match intent.action {
        AddReplica => {
            let package = installed(state, NodeType::NeoGo, value)?;
            ("replica",format!("为私链 {magic} 新建并启动只读副本。将使用独立数据库从头同步，不复制验证人密钥。\n{}",describe(&package)), Some(Box::new(package)))
        }
        StartLab => (
            "start",
            format!("启动私链 {magic} 中未运行的成员。验证人将恢复签名职责。"),
            None,
        ),
        StopLab => (
            "stop",
            format!("停止私链 {magic} 的全部成员。出块和本地 RPC 服务将中断，保留链数据。"),
            None,
        ),
        _ => unreachable!(),
    };
    for s in &members {
        summary.push_str(&format!(
            "\n{} · {} · {} · {}",
            s.node.name,
            s.role.map_or("unknown", |r| r.slug()),
            s.node.runtime_version,
            s.node.status
        ));
    }
    Ok(Plan {
        target: None,
        operation: Operation::LabGroup(magic, action, members, package),
        summary,
    })
}
