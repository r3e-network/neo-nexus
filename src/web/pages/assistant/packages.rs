use super::*;

pub(super) fn installed(state: &WebState, kind: NodeType, id: &str) -> Result<RuntimeInstallation> {
    let candidates = state
        .workspace
        .list_runtime_installations()?
        .into_iter()
        .filter(|i| {
            i.node_type == kind
                && i.platform == RuntimePlatform::current()
                && (id.is_empty() || i.package_id == id || i.version == id)
        })
        .collect::<Vec<_>>();
    ensure!(
        candidates.len() == 1,
        "请用「版本列表」确认唯一的 {kind} 安装包 ID。"
    );
    candidates.into_iter().next().context("未找到所选版本。")
}

pub(super) fn describe(i: &RuntimeInstallation) -> String {
    format!(
        "{} {} · {} · {}\nSHA-256 {}",
        i.node_type,
        i.version,
        i.package_id,
        if i.signature_verified {
            "已验签"
        } else {
            "未验签，请核实来源"
        },
        i.sha256
    )
}
