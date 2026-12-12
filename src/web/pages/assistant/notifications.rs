//! Proposals hold a fingerprint of the registered destination, never its URL.
use super::intent::{Action, Intent};
use crate::{
    alerts::AlertRoutingPolicy as Policy,
    events::{EventKind, EventSeverity},
    repository::Repository,
    snapshots::sha256_bytes,
};
use anyhow::{bail, ensure, Context, Result};

#[derive(PartialEq, Eq)]
pub(super) struct Change {
    before: Policy,
    after: Policy,
    fingerprint: Option<String>,
}

fn split(value: &str) -> Result<Vec<&str>> {
    ensure!(!value.is_empty(), "请明确列出范围，或单独指定「全部」。");
    if value == "全部" || value.eq_ignore_ascii_case("all") {
        return Ok(vec![]);
    }
    let items: Vec<_> = value.split_whitespace().collect();
    ensure!(
        !items
            .iter()
            .any(|v| *v == "全部" || v.eq_ignore_ascii_case("all")),
        "「全部」不能和其他条件混用。"
    );
    Ok(items)
}

fn kinds(value: &str) -> Result<Vec<EventKind>> {
    use EventKind::*;
    let mut out = Vec::new();
    for item in split(value)? {
        match item {
            "共识" => out.extend([ConsensusHealthChanged, ConsensusWitnessChanged]),
            "升级" => out.extend([
                RuntimeUpgradeReview,
                RuntimeUpgradePolicyRun,
                RuntimeApplied,
                RuntimeRecovered,
            ]),
            "共识健康" => out.push(ConsensusHealthChanged),
            "共识签名" => out.push(ConsensusWitnessChanged),
            "升级验收" => out.push(RuntimeUpgradeReview),
            "节点健康" => out.push(NodeHealthChanged),
            "执行分歧" => out.push(ChainComparisonChanged),
            "进程退出" => out.push(NodeExited),
            "重启耗尽" => out.push(WatchdogExhausted),
            label => out.push(label.parse().map_err(|_| {
                anyhow::anyhow!("未知告警类型。请使用共识、升级、节点健康或事件记录中的类型 ID。")
            })?),
        }
    }
    Ok(out)
}

fn describe(p: &Policy) -> String {
    let kinds = if p.kinds.is_empty() {
        "全部事件类型".into()
    } else {
        p.kinds
            .iter()
            .map(|v| v.label())
            .collect::<Vec<_>>()
            .join("、")
    };
    let nodes = if p.node_ids.is_empty() {
        "全部节点及工作区事件".into()
    } else {
        format!("仅节点 {}，排除工作区级事件", p.node_ids.join("、"))
    };
    format!(
        "{} · {} · 最低级别 {} · {nodes} · {kinds}",
        if p.enabled { "已启用" } else { "已暂停" },
        p.provider,
        p.min_severity
    )
}

impl Change {
    pub fn prepare(repo: &Repository, intent: &Intent) -> Result<Self> {
        let mut before = repo.load_alert_routing_policy()?;
        let mut after = before.clone();
        let value = intent.value.trim();
        match intent.action {
            Action::PauseAlerts | Action::ResumeAlerts => {
                ensure!(value.is_empty(), "暂停或恢复只使用已有设置，无需参数。");
                after.enabled = intent.action == Action::ResumeAlerts;
            }
            Action::SetAlertSeverity => {
                after.min_severity = match value {
                    "信息" => EventSeverity::Info,
                    "警告" => EventSeverity::Warning,
                    "严重" => EventSeverity::Critical,
                    _ => value
                        .parse()
                        .map_err(|_| anyhow::anyhow!("请选择 info、warning 或 critical。"))?,
                }
            }
            Action::SetAlertKinds => after.kinds = kinds(value)?,
            Action::SetAlertNodes => {
                let nodes = repo.list_nodes()?;
                after.node_ids.clear();
                for name in split(value)? {
                    let mut matches = nodes.iter().filter(|n| n.id == name || n.name == name);
                    let node = matches
                        .next()
                        .context("找不到指定的告警节点，请使用节点列表中的 ID。")?;
                    ensure!(matches.next().is_none(), "节点名称不唯一，请指定节点 ID。");
                    after.node_ids.push(node.id.clone());
                }
            }
            _ => bail!("未知告警设置。"),
        }
        ensure!(
            after.validation_message().is_none(),
            "请先在告警页配置有效的接收端，切勿在聊天中输入地址或凭据。"
        );
        let mut after = after.normalized();
        ensure!(before != after, "告警设置没有变化。");
        let fingerprint = before
            .webhook_url
            .take()
            .map(|v| sha256_bytes(v.as_bytes()));
        after.webhook_url = None;
        Ok(Self {
            before,
            after,
            fingerprint,
        })
    }
    pub fn summary(&self) -> String {
        format!("更改整个工作区的外部告警投递\n当前  {}\n改为  {}\n暂停会取消排队中的投递。缩小范围只取消不再匹配的任务。已发出的请求可能完成。保留本地监控和事件记录，恢复时不补发历史事件。",describe(&self.before),describe(&self.after))
    }
    pub fn apply(mut self, repo: &Repository) -> Result<String> {
        let current = repo.load_alert_routing_policy()?;
        ensure!(
            self.fingerprint
                == current
                    .webhook_url
                    .as_ref()
                    .map(|v| sha256_bytes(v.as_bytes())),
            "接收端已变化，请重新预览。"
        );
        self.before.webhook_url = current.webhook_url.clone();
        self.after.webhook_url = current.webhook_url;
        let response = format!("已更新工作区告警投递。{}", describe(&self.after));
        repo.save_alert_routing_checked(self.after, Some(&self.before))?;
        Ok(response)
    }
}
