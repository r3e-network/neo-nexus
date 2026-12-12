//! Explicitly confirmed execution of the registered runtime. Never replay
//! node arguments, include wallet material or forward raw process output.
use super::*;
use crate::{
    runtime::{RuntimePackageManager, RuntimePlatform},
    runtime_smoke::{smoke_runtime_command, RuntimeSmokeStatus},
};

pub(super) fn prepare(
    state: &WebState,
    node: &NodeConfig,
    value: &str,
) -> Result<(Operation, String)> {
    ensure!(
        value.is_empty(),
        "检查运行包使用当前节点的安装记录，无需参数。"
    );
    let mut matches = state
        .engine_state()
        .repository
        .list_runtime_installations()?
        .into_iter()
        .filter(|p| {
            p.binary_path == node.binary_path
                && p.node_type == node.node_type
                && p.version == node.runtime_version
                && p.platform == RuntimePlatform::current()
        });
    let p = matches
        .next()
        .context("没有匹配的本机安装记录，请先核对节点绑定。")?;
    ensure!(
        p.binary_path.is_absolute() && matches.all(|m| m.sha256 == p.sha256 && m.bytes == p.bytes),
        "运行包路径或摘要不明确，请重新核对绑定。"
    );
    verify(&p)?;
    let summary=format!("执行已登记运行包 {} 的版本和客户端识别探测。仅确认你信任的程序。不会使用节点启动参数或绑定的钱包。\nSHA-256 {}",p.package_id,p.sha256);
    Ok((Operation::InspectRuntime(Box::new(p)), summary))
}

fn verify(p: &RuntimeInstallation) -> Result<()> {
    RuntimePackageManager::verify_installation(p)
        .map_err(|_| anyhow::anyhow!("运行文件与登记信息不符或不可读取。已取消检测。"))
}

pub(super) fn run(state: &WebState, node: NodeConfig, p: &RuntimeInstallation) -> Result<String> {
    verify(p)?;
    let report = smoke_runtime_command(
        node.node_type,
        &p.binary_path,
        &[],
        std::time::Duration::from_secs(5),
    );
    let detail = if let Some(message) = crate::runtime_smoke::rocksdb_description(&report) {
        message
    } else {
        match report.status {
            RuntimeSmokeStatus::Passed => {
                "客户端身份探测通过。版本登记和文件摘要已核对，运行状态请另查「诊断」。"
            }
            RuntimeSmokeStatus::Review => "程序已响应，但无法确认客户端类型。请核对运行包。",
            RuntimeSmokeStatus::TimedOut => "运行包检测超时。请检查磁盘负载或程序是否需要交互。",
            RuntimeSmokeStatus::Blocked => "运行包预检未通过。请检查文件格式、平台和执行权限。",
            RuntimeSmokeStatus::Failed => "无法确认客户端身份。请检查安装包和本机依赖。",
        }
    };
    let message = format!(
        "运行包检测 · {} · {}\n{detail}",
        p.package_id,
        report.status.label()
    );
    state.commands.record_event(NewRuntimeEvent {
        node_id: Some(node.id),
        node_name: Some(node.name),
        kind: EventKind::RuntimeSmokeTested,
        severity: if report.status == RuntimeSmokeStatus::Passed {
            EventSeverity::Info
        } else {
            EventSeverity::Warning
        },
        message: message.clone(),
    })?;
    Ok(message)
}
