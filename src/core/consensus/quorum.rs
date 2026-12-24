//! Local process capacity and sampled height agreement for managed labs.
//! A process count cannot establish voting power or signature availability.
use crate::{
    events::EventSeverity,
    observe::{
        latest_identity, neo_n3, stale_sample_seconds, HealthState, NodeSample, SampleClass,
    },
    repository::Repository,
    rpc_health::node_rpc_endpoint,
    types::NodeConfig,
};
use anyhow::Result;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};

#[cfg(test)]
#[path = "../../../tests/unit/core/quorum.rs"]
mod tests;

pub(super) fn threshold(n: usize) -> usize {
    n - n.saturating_sub(1) / 3
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Condition {
    Inactive,
    IncompleteRoster,
    BelowThreshold,
    AtThreshold,
    InsufficientEvidence,
    HeightsApart,
    Partial,
    Aligned,
}

#[derive(Serialize)]
pub(crate) struct Overview {
    pub magic: u32,
    pub configured: usize,
    pub required: usize,
    pub running: usize,
    pub process_margin: isize,
    pub sampled: usize,
    pub aligned: usize,
    pub condition: Condition,
    pub monitor_enabled: bool,
    pub members: Vec<Member>,
}

#[derive(Serialize)]
pub(crate) struct Member {
    pub node_id: String,
    name: String,
    height: Option<u64>,
    evidence: &'static str,
}

impl Overview {
    pub fn counts(&self) -> serde_json::Value {
        serde_json::json!({"condition":self.condition,"validators":self.configured,"required":self.required,
            "running":self.running,"sampled":self.sampled,"aligned":self.aligned,"monitor_enabled":self.monitor_enabled})
    }
    pub fn severity(&self) -> EventSeverity {
        match self.condition {
            Condition::Inactive | Condition::Aligned => EventSeverity::Info,
            Condition::BelowThreshold | Condition::IncompleteRoster => EventSeverity::Critical,
            _ => EventSeverity::Warning,
        }
    }
    pub fn summary(&self) -> String {
        let detail = match self.condition {
            Condition::Inactive => "全组已停止",
            Condition::IncompleteRoster => "验证人配置缺失或重复，请核对成员和身份",
            Condition::BelowThreshold => "进程数低于门槛，请先恢复缺失的验证人",
            Condition::AtThreshold => "已无进程余量，暂停维护并检查离线成员",
            Condition::InsufficientEvidence => "观测不足，请检查监控、RPC 和对等连接",
            Condition::HeightsApart => "高度差超过一块且未达到门槛，请核对同步进度和区块哈希",
            Condition::Partial => "部分验证人缺少有效采样或高度偏离，请逐一检查",
            Condition::Aligned if self.configured == 1 => "单验证人，无冗余",
            Condition::Aligned => "采样高度接近",
        };
        format!("私链 {} · 验证人进程 {}/{} · 门槛 {} · 进程余量 {:+} · 有效采样 {} · 高度相邻或相同 {} · {detail}{}",
            self.magic,self.running,self.configured,self.required,self.process_margin,self.sampled,self.aligned,
            if self.monitor_enabled {""} else {" · 监控已关闭"})
    }
    pub fn details(&self) -> String {
        let mut lines = vec![self.summary()];
        for m in &self.members {
            lines.push(format!(
                "{} · {}",
                m.name,
                m.height
                    .map_or_else(|| m.evidence.to_string(), |h| format!("高度 {h}"))
            ));
        }
        lines.join("\n")
    }
}

fn evidence(
    node: &NodeConfig,
    history: &[NodeSample],
    magic: u32,
    multi: bool,
    now: u64,
    period: u64,
) -> Result<u64, &'static str> {
    let latest = history.first().ok_or("尚无采样")?;
    if latest.node_id != node.id {
        return Err("采样来自其他节点");
    }
    if node.rpc_port == 0 || latest.endpoint != node_rpc_endpoint(node) {
        return Err("RPC 地址已变化或未启用");
    }
    if now
        .checked_sub(latest.sampled_at_unix)
        .is_none_or(|age| age > period.max(15).saturating_mul(3))
    {
        return Err("采样过期或时钟异常");
    }
    if !latest.head_ok {
        return Err("RPC 无响应");
    }
    if latest.headers_trail_blocks() {
        return Err("区块头计数落后于区块计数，请重新采样");
    }
    let height = neo_n3::exact_index(node.node_type, latest.block_height.value())
        .map(u64::from)
        .ok_or("无法确定区块高度")?;
    // Match reference-head identity freshness without relaxing the existing
    // two-period limit for unusually slow lab monitors.
    let cadence = SampleClass::Identity.default_period().as_secs();
    let identity_age = cadence
        .max(stale_sample_seconds(period))
        .min(cadence.max(period).saturating_mul(2));
    let (id, at) = latest_identity(history).ok_or("缺少当前节点的网络标识")?;
    if now.checked_sub(at).is_none_or(|age| age > identity_age) {
        return Err("网络标识过期或时钟异常");
    }
    if id != u64::from(magic) {
        return Err("网络编号不匹配");
    }
    if multi {
        match latest.peers_connected.value() {
            None => return Err("缺少连接数"),
            Some(0) => return Err("没有对等连接"),
            _ => {}
        }
    }
    Ok(height)
}

fn classify(
    configured: usize,
    running: usize,
    inactive: bool,
    incomplete: bool,
    heights: &mut [u64],
) -> (Condition, usize) {
    use Condition::*;
    let required = threshold(configured);
    heights.sort_unstable();
    // A single outlier above the majority cannot displace the largest cluster.
    let mut start = 0;
    let mut aligned = 0;
    for (end, &height) in heights.iter().enumerate() {
        while height - heights[start] > 1 {
            start += 1;
        }
        aligned = aligned.max(end + 1 - start);
    }
    let condition = if inactive {
        Inactive
    } else if incomplete {
        IncompleteRoster
    } else if running < required {
        BelowThreshold
    } else if running == required && configured > 1 {
        AtThreshold
    } else if heights.len() < required {
        InsufficientEvidence
    } else if aligned < required {
        HeightsApart
    } else if aligned < configured {
        Partial
    } else {
        Aligned
    };
    (condition, aligned)
}

pub(crate) fn for_node(repo: &Repository, id: &str, now: u64) -> Result<Option<Overview>> {
    let labs = repo.lab_groups()?;
    let Some(magic) = labs.get(id) else {
        return Ok(None);
    };
    let nodes = repo
        .list_nodes()?
        .into_iter()
        .filter(|n| labs.get(&n.id) == Some(magic))
        .collect::<Vec<_>>();
    Ok(overview(repo, &nodes, now)?.remove(magic))
}

pub(crate) fn overview(
    repo: &Repository,
    nodes: &[NodeConfig],
    now: u64,
) -> Result<BTreeMap<u32, Overview>> {
    with_samples(repo, nodes, now, None)
}

pub(crate) fn with_samples(
    repo: &Repository,
    nodes: &[NodeConfig],
    now: u64,
    sampled: Option<&BTreeMap<String, Vec<NodeSample>>>,
) -> Result<BTreeMap<u32, Overview>> {
    assess(repo, nodes, now, sampled, None, false)
}

pub(crate) struct MemberReading {
    pub height: u64,
    pub peers: Option<u32>,
    pub sampled_at_unix: u64,
}

pub(crate) struct MemberStatus {
    pub magic: u32,
    pub health: Option<HealthState>,
    pub reading: Result<MemberReading, &'static str>,
}

/// The private-network page also lists observers. They can have a current
/// reading, but never add to the validator count or alignment threshold.
pub(crate) fn display_overview(
    repo: &Repository,
    nodes: &[NodeConfig],
    now: u64,
    readings: Option<&mut BTreeMap<String, MemberStatus>>,
) -> Result<BTreeMap<u32, Overview>> {
    assess(repo, nodes, now, None, readings, true)
}

fn assess(
    repo: &Repository,
    nodes: &[NodeConfig],
    now: u64,
    sampled: Option<&BTreeMap<String, Vec<NodeSample>>>,
    mut readings: Option<&mut BTreeMap<String, MemberStatus>>,
    display_only: bool,
) -> Result<BTreeMap<u32, Overview>> {
    let roster = repo.lab_roster()?;
    let mut reports = BTreeMap::new();
    if roster.is_empty() {
        return Ok(reports);
    }
    let mut groups = BTreeMap::<u32, Vec<_>>::new();
    let mut requested = Vec::new();
    for node in nodes {
        if let Some((magic, count, key)) = roster.get(&node.id) {
            groups.entry(*magic).or_default().push((node, *count, key));
            if sampled.is_none()
                && (key.is_some() || readings.is_some())
                && node.status.is_running()
            {
                requested.push(node);
            }
        }
    }
    let (policy, loaded, health, boundaries, fresh_since) = repo.with_health_snapshot(|view| {
        let policy = view.monitor()?.normalized();
        let mut rows =
            view.fleet_sample_histories(&requested, crate::core::node_health::CHAIN_VIEW_WINDOW)?;
        // An outage can be current even before a usable block count arrives.
        // Include lifecycle changes across the verdict window in this same read.
        let fresh_since = now.saturating_sub(stale_sample_seconds(policy.interval_seconds));
        let since = if readings.is_some() { fresh_since } else { now };
        let boundaries = view.retain_current_process_samples(&mut rows, since)?;
        let health = if display_only {
            view.display_health(Some(&mut rows))?
        } else {
            view.list_node_health()?
        };
        Ok((policy, rows, health, boundaries, fresh_since))
    })?;
    // The evaluator has already removed samples from previous runs.
    let histories = sampled.unwrap_or(&loaded);
    let health = health
        .into_iter()
        .map(|h| (h.node_id.clone(), h))
        .collect::<BTreeMap<_, _>>();
    for (magic, group) in groups {
        let inactive = group.iter().all(|(node, _, _)| node.status.is_stopped());
        let configured = group
            .iter()
            .map(|(_, count, _)| *count)
            .max()
            .unwrap_or_default();
        let mut incomplete = group.iter().any(|(_, count, _)| *count != configured);
        let mut keys = HashSet::new();
        let mut members = Vec::new();
        let mut heights = Vec::new();
        let mut running = 0;
        for (node, _, key) in group {
            if key.is_none() && readings.is_none() {
                continue;
            }
            let history = histories
                .get(&node.id)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let verdict = health.get(&node.id);
            // A process verdict can survive without its transition row. Cut the
            // whole history here so identity cannot be carried over that boundary.
            let history = if let Some(boundary) =
                verdict.and_then(crate::core::node_health::process_verdict_boundary)
            {
                &history[..history.partition_point(|s| s.sampled_at_unix > boundary)]
            } else {
                history
            };
            let result = if key.as_ref().is_some_and(|key| !keys.insert(key)) {
                incomplete = true;
                Err("重复验证人身份")
            } else if node.status.is_running() {
                if key.is_some() {
                    running += 1;
                }
                evidence(
                    node,
                    history,
                    magic,
                    key.is_some() && configured > 1,
                    now,
                    policy.interval_seconds,
                )
                .and_then(|height| {
                    if verdict.is_some_and(|h| {
                        h.state == HealthState::Stalled
                            && h.since_unix <= h.evaluated_at_unix
                            && h.evaluated_at_unix >= history[0].sampled_at_unix
                            && h.evaluated_at_unix <= now
                    }) {
                        Err("出块停滞")
                    } else {
                        Ok(height)
                    }
                })
            } else if node.status.is_stopped() {
                Err("已停止")
            } else if node.status.is_starting() {
                Err("启动中")
            } else {
                Err("进程异常")
            };
            if let Some(rows) = readings.as_deref_mut() {
                let reading = result.map(|height| MemberReading {
                    height,
                    peers: history[0].peers_connected.value().copied(),
                    sampled_at_unix: history[0].sampled_at_unix,
                });
                let current = verdict.filter(|h| {
                    let at = h.evaluated_at_unix;
                    if !policy.enabled
                        || h.since_unix > at
                        || !(fresh_since..=now).contains(&at)
                        || boundaries.get(&node.id).is_some_and(|&t| at <= t)
                    {
                        return false;
                    }
                    if matches!(h.state, HealthState::Healthy | HealthState::Syncing) {
                        return reading
                            .as_ref()
                            .is_ok_and(|sample| sample.sampled_at_unix <= at)
                            && !neo_n3::saturated_count(
                                node.node_type,
                                history[0].header_height.value(),
                            );
                    }
                    let latest = history.first();
                    if latest.is_some_and(|s| {
                        s.sampled_at_unix > at
                            || s.node_id != node.id
                            || s.endpoint != node_rpc_endpoint(node)
                            || s.observed_magic
                                .value()
                                .is_some_and(|&id| id != u64::from(magic))
                    }) {
                        return false;
                    }
                    match h.state {
                        HealthState::Unreachable | HealthState::Unknown => true,
                        HealthState::Stopped | HealthState::Starting => false,
                        // A stalled or isolated member can lack quorum evidence.
                        _ => latest.is_some_and(|s| {
                            s.head_ok
                                && s.sampled_at_unix >= fresh_since
                                && neo_n3::exact_index(node.node_type, s.block_height.value())
                                    .is_some()
                        }),
                    }
                });
                rows.insert(
                    node.id.clone(),
                    MemberStatus {
                        magic,
                        health: current.map(|h| h.state),
                        reading,
                    },
                );
            }
            if key.is_none() {
                continue;
            }
            if let Ok(height) = result {
                heights.push(height)
            }
            members.push(Member {
                node_id: node.id.clone(),
                name: node.name.clone(),
                height: result.ok(),
                evidence: result.err().unwrap_or("有效"),
            });
        }
        let required = threshold(configured);
        let (condition, aligned) = classify(
            configured,
            running,
            inactive,
            incomplete || keys.len() != configured,
            &mut heights,
        );
        reports.insert(
            magic,
            Overview {
                magic,
                configured,
                required,
                running,
                process_margin: running as isize - required as isize,
                sampled: heights.len(),
                aligned,
                condition,
                monitor_enabled: policy.enabled,
                members,
            },
        );
    }
    Ok(reports)
}
