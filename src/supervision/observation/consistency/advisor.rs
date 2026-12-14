//! An optional local model can prioritize diagnostics after an observed change.
//! Its only output is a list of known checks. The watchdog, signature policy
//! and route guard make their own decisions from process and RPC evidence.
use super::{EngineState, EventKind, EventSeverity, JoinHandle, NodeConfig};
use crate::{agents::local::Local, events::NewRuntimeEvent, neofs::Endpoint};
use serde_json::Value;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{sync_channel, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};

const INSTRUCTION:&str = "Select the two most useful distinct next checks for the structured Neo incident. Return ONLY a JSON array of one or two identifiers from peers, rpc, inspection_source, storage, signer, committee, consensus, witness, protocol, execution, third_client, clock, audit_progress. If execution_outcome is output_mismatch prioritize execution and third_client. A transaction match on a third node is separate from its block and state result. When transaction evidence is incomplete prefer rpc and execution. For scheduled verification prefer rpc and storage on rpc_unavailable or stopped, peers and consensus on stalled, protocol and third_client on wrong_network or different_block, and execution and third_client on different_state. For a local_conflict with live_pair_agrees prefer storage and third_client. For N3 block cache admission or backfill prefer execution and protocol on state mismatches, third_client and audit_progress on different blocks, rpc and storage for incomplete evidence. For state_mismatch or state_pending prefer execution and protocol. For membership_mismatch check dispute.trace.finding. Prefer protocol and execution for different_state, committee and rpc for same_state, or committee and third_client for missing evidence. For block_mismatch prefer third_client and protocol. For witness_unavailable or height_skew prefer inspection_source and rpc. For source_mismatch prefer inspection_source and protocol. For identity history_conflict check review.finding. Prefer inspection_source and third_client for matches_anchor, execution and protocol for different_state. An independent review never clears the original alert. An independent source does not establish local node liveness. For failed N3 witness or Neo X seal verification prefer witness and third_client. An omitted signature does not imply an offline signer. Missing historical evidence or a pending catch-up interval alone does not prove a fork. Do not add prose.";

const NEOFS_INSTRUCTION: &str = "Choose one or two distinct checks for this NeoFS metrics change. Return only a JSON array of identifiers from metrics, fschain, epoch, replicas, placement, disk, membership. Missing metrics do not prove a process failure. Zero placement indicators may mean the check has not completed.";

fn recommendation(raw: &str, neofs: bool) -> Option<String> {
    let items: Vec<String> = serde_json::from_str(raw).ok()?;
    if !(1..=2).contains(&items.len()) || (items.len() == 2 && items[0] == items[1]) {
        return None;
    }
    let mut checks = Vec::new();
    for item in items {
        if neofs {
            checks.push(match item.as_str() {
                "metrics" => "核对服务类型、本机 Prometheus 端口与进程状态",
                "fschain" => "检查 FS chain 连接和启动日志中的超时记录",
                "epoch" => "用同网络独立节点核对 epoch、同步进度和网络配置",
                "replicas" => "核对容器副本策略和一致性检查进度，保留已有副本",
                "placement" => "检查网络映射、可用存储节点和对象放置情况",
                "disk" => "检查存储分片和元数据目录的剩余空间",
                "membership" => "核对节点的链上授权、角色和成员状态",
                _ => return None,
            });
            continue;
        }
        checks.push(match item.as_str() {
            "audit_progress" => "查看「核验进度」和「分歧记录」，核对状态根保留范围与补验区间",
            "peers" => "check peer counts, reachable seeds and network membership",
            "inspection_source" => {
                "查看「巡检来源」，核对来源进程、RPC 端口、网络编号和创世块，再通过同链节点复核"
            }
            "rpc" => "check RPC listener, process status and sample age",
            "storage" => "inspect disk capacity and persistence errors in local logs",
            "signer" => "verify signer availability and the assigned public key",
            "committee" => "verify election and role designation against the intended chain",
            "consensus" => "compare validator heights, primary, views and commit evidence",
            "witness" => {
                "查看「签名巡检」，用「共识签名 1 异常高度」在独立节点核对同一区块的见证与签名门槛"
            }
            "protocol" => {
                "compare network presets, hardfork activation heights and client versions"
            }
            "execution" => {
                "compare transaction receipts or application logs at the first observed divergence"
            }
            "third_client" => {
                "cross-check the same indexed block and state root on a third independent client"
            }
            "clock" => "compare local time and recent block timestamps",
            _ => return None,
        });
    }
    Some(checks.join(if neofs { "。然后" } else { ". Then " }))
}

enum Target {
    Node(Box<NodeConfig>),
    NeoFs(Endpoint, i64),
}

struct Incident {
    target: Target,
    evidence: Value,
    kind: &'static str,
    created: Instant,
}

impl Incident {
    fn record(self, engine: &EngineState, raw: Option<&str>) {
        match self.target {
            Target::Node(node) => {
                // A list that could not be read is not a list without this
                // node: skip rather than record an incident against a
                // workspace this round never saw.
                match engine.nodes() {
                    Ok(nodes) if nodes.contains(&node) => {}
                    _ => return,
                }
                let message = match raw.and_then(|text| recommendation(text, false)) {
                    Some(checks) => {
                        format!("Local AI suggested checks for {}. {checks}.", self.kind)
                    }
                    None => format!(
                        "Local AI assessment unavailable for {}. Review the original event.",
                        self.kind
                    ),
                };
                engine.journal(
                    &node,
                    EventKind::AgentAssessment,
                    EventSeverity::Info,
                    message,
                );
            }
            Target::NeoFs(ep, id) => {
                if !engine
                    .repository
                    .neofs_monitors()
                    .is_ok_and(|registered| registered.contains(&ep))
                {
                    return;
                }
                let advice = match raw.and_then(|text| recommendation(text, true)) {
                    Some(checks) => format!("本机 AI 建议先{checks}。"),
                    None => "本机 AI 未返回有效建议。请核对原始告警。".into(),
                };
                let message = format!(
                    "NeoFS {} · 针对事件 #{id}，{advice} 使用「诊断 NeoFS {}」复查。",
                    ep.label(),
                    ep.name
                );
                if let Err(err) = engine.repository.record_event(NewRuntimeEvent {
                    node_id: None,
                    node_name: None,
                    kind: EventKind::AgentAssessment,
                    severity: EventSeverity::Info,
                    message,
                }) {
                    log::warn!("Cannot record NeoFS assessment: {err}");
                }
            }
        }
    }
}

#[derive(Default)]
pub(in crate::supervision) struct Advisor {
    sender: Option<SyncSender<Incident>>,
    thread: Option<JoinHandle<()>>,
    stopping: Arc<AtomicBool>,
}

impl Advisor {
    pub(in crate::supervision) fn enqueue(
        &mut self,
        state: &EngineState,
        node: &NodeConfig,
        kind: &'static str,
        evidence: Value,
    ) {
        self.submit(state, Target::Node(Box::new(node.clone())), kind, evidence);
    }

    pub(super) fn enqueue_neofs(&mut self, state: &EngineState, incident: crate::neofs::Incident) {
        self.submit(
            state,
            Target::NeoFs(incident.endpoint, incident.event_id),
            "NeoFS",
            incident.evidence,
        );
    }

    fn submit(&mut self, state: &EngineState, target: Target, kind: &'static str, evidence: Value) {
        if std::env::var("NEONEXUS_CHAT_OBSERVE").as_deref() != Ok("1") {
            return;
        }
        if self.sender.is_none() {
            let Ok(Some(model)) = Local::configured() else {
                return;
            };
            let engine = state.clone();
            let (sender, receiver) = sync_channel::<Incident>(16);
            let stopping = self.stopping.clone();
            let worker = std::thread::Builder::new()
                .name("neonexus-advisor".into())
                .spawn(move || {
                    while let Ok(event) = receiver.recv() {
                        if stopping.load(Ordering::Relaxed) {
                            break;
                        }
                        if event.created.elapsed() > Duration::from_secs(120) {
                            continue;
                        }
                        let instruction = match &event.target {
                            Target::Node(_) => INSTRUCTION,
                            Target::NeoFs(..) => NEOFS_INSTRUCTION,
                        };
                        let response = model.complete_within(
                            instruction,
                            &event.evidence.to_string(),
                            Duration::from_secs(8),
                        );
                        if !stopping.load(Ordering::Relaxed) {
                            event.record(&engine, response.ok().as_deref());
                        }
                    }
                });
            match worker {
                Ok(task) => {
                    self.thread = Some(task);
                    self.sender = Some(sender);
                }
                Err(err) => {
                    log::warn!("Cannot start local advisor: {err}");
                    return;
                }
            }
        }
        if let Some(sender) = &self.sender {
            if sender
                .try_send(Incident {
                    target,
                    evidence,
                    kind,
                    created: Instant::now(),
                })
                .is_err()
            {
                log::warn!("Local advisor busy. Original incident retained in the journal.");
            }
        }
    }
}

impl Drop for Advisor {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Relaxed);
        self.sender.take();
        if let Some(task) = self.thread.take() {
            let _ = task.join();
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/supervision/advisor.rs"]
mod tests;
