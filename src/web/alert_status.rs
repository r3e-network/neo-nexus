//! Node-scoped delivery evidence never includes a destination, remote
//! response body, raw journal message or any other node's configuration.
use crate::{
    alerts::{AlertDeliveryStatus, AlertRoutingPolicy},
    events::{EventKind, EventSeverity},
    repository::{outbox::History, Repository},
};
use anyhow::Result;
use serde_json::{json, Value};

fn selected(p: &AlertRoutingPolicy, id: Option<&str>) -> bool {
    p.enabled
        && p.webhook_url.is_some()
        && (p.node_ids.is_empty() || id.is_some_and(|n| p.node_ids.iter().any(|v| v == n)))
}
fn coverage(p: &AlertRoutingPolicy, id: Option<&str>, kind: EventKind) -> bool {
    selected(p, id) && (p.kinds.is_empty() || p.kinds.contains(&kind))
}
fn hint(code: Option<u16>) -> &'static str {
    match code {
        Some(401 | 403) => "检查接收端授权和投递配置。请勿在聊天中粘贴凭据。",
        Some(429) => "接收端限流。检查下次重试时间和告警频率。",
        Some(503) => "接收端暂时不可用。检查服务状态及重试队列。",
        Some(300..=399) => "接收端返回重定向。请检查已登记的最终地址。",
        Some(400..=499) => "请核对接收端格式、投递渠道和目标设置。",
        Some(_) => "请检查接收端服务及其日志。",
        None => "没有确认收到 HTTP 响应。请核对网络、证书和接收端记录。",
    }
}

pub(crate) fn report(repo: &Repository, node: Option<&str>) -> Result<Value> {
    let (p, queue, History { attempts, origins }) = repo.alert_evidence(node, 50)?;
    let enabled = selected(&p, node);
    let scope = if !p.enabled {
        "未启用外部投递，仍可查本地事件"
    } else if p.webhook_url.is_none() {
        "缺少有效接收端"
    } else if node.is_none() && !p.node_ids.is_empty() {
        "仅投递指定节点，工作区级事件不投递"
    } else if !enabled {
        "当前节点不在投递范围内"
    } else {
        "已启用"
    };
    let mut lines = vec![format!(
        "告警投递 · {scope} · 最低级别 {}\n排队及处理中 {} 项 · 发送中 {} · 等待重试 {}",
        p.min_severity, queue.pending, queue.in_flight, queue.delayed
    )];
    if let Some(at) = queue.cooldown_until {
        lines.push(format!(
            "接收端暂缓所有投递，最早恢复时间 {}",
            crate::web::time::utc_label(at)
        ));
    }
    if let Some(at) = queue.next_retry {
        lines.push(format!("最早重试 {}", crate::web::time::utc_label(at)));
    }
    let focus = [
        (EventKind::NodeHealthChanged, "节点健康"),
        (EventKind::NodeExited, "进程退出"),
        (EventKind::WatchdogExhausted, "重启耗尽"),
        (EventKind::ConsensusHealthChanged, "共识健康"),
        (EventKind::ConsensusWitnessChanged, "共识签名"),
        (EventKind::ChainComparisonChanged, "执行分歧"),
        (EventKind::RuntimeUpgradeReview, "升级验收"),
    ];
    let mut kinds = json!({});
    let mut missing = vec![];
    for (k, label) in focus {
        let ok = coverage(&p, node, k);
        kinds[k.label()] = json!(ok);
        if !ok {
            missing.push(label);
        }
    }
    if enabled {
        lines.push(if missing.is_empty() {
            "节点、共识、执行和升级的重点事件类型均已纳入，仍受最低级别限制。".to_owned()
        } else {
            format!("未覆盖的重点事件类型包括{}。", missing.join("、"))
        });
        if p.min_severity == EventSeverity::Critical {
            lines.push("仅投递严重事件，警告级别和普通恢复事件不会发送。".into());
        }
    }
    let mut recent = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut failed = 0;
    let mut delivered = 0;
    let mut skipped = 0;
    let mut advice = None;
    for a in &attempts {
        if !seen.insert(a.event_id) {
            continue;
        }
        let o = &origins[&a.event_id];
        match a.status {
            AlertDeliveryStatus::Delivered => delivered += 1,
            AlertDeliveryStatus::Skipped => skipped += 1,
            AlertDeliveryStatus::Failed => {
                failed += 1;
                advice.get_or_insert(hint(a.http_status));
            }
        }
        if recent.len() < 8 {
            recent.push(json!({"event_id":a.event_id,"kind":o.kind,"severity":o.severity,"status":a.status.label(),"http":a.http_status,"at":a.attempted_at_unix}));
            lines.push(format!(
                "#{} · {} · {} · {} · {}{}",
                a.event_id,
                crate::web::time::utc_label(a.attempted_at_unix),
                o.kind,
                o.severity,
                match a.status {
                    AlertDeliveryStatus::Delivered => "已接受",
                    AlertDeliveryStatus::Failed => "未成功",
                    AlertDeliveryStatus::Skipped => "已跳过",
                },
                a.http_status
                    .map(|code| format!(" HTTP {code}"))
                    .unwrap_or_default()
            ));
        }
    }
    if attempts.is_empty() {
        lines.push(
            "暂无投递记录。没有投递记录不能证明节点正常。可用「事件记录」检查本地事件。".into(),
        );
    } else {
        lines.push(format!(
            "最近 {} 次尝试按事件取最新结果 · 接受 {delivered} · 未成功 {failed} · 跳过 {skipped}",
            attempts.len()
        ));
    }
    if let Some(advice) = advice {
        lines.push(advice.into());
    }
    Ok(
        json!({"enabled":enabled,"minimum_severity":p.min_severity.label(),"kind_scope":kinds,
        "pending":queue.pending,"in_flight":queue.in_flight,"retrying":queue.delayed,"next_retry":queue.next_retry,"cooldown_until":queue.cooldown_until,
        "failed":failed,"delivered":delivered,"skipped":skipped,"recent":recent,"summary":lines.join("\n")}),
    )
}
