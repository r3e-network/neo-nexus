use super::*;
use std::{collections::HashMap, thread::JoinHandle};

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub(crate) struct Follow {
    pub magic: u32,
    pub node_id: String,
    pub max_mib: u32,
}

impl Follow {
    pub(super) fn max_bytes(&self) -> u64 {
        u64::from(self.max_mib) * 1024 * 1024
    }

    pub fn current(repo: &Repository, node: &NodeConfig) -> Result<Option<Self>> {
        let magic = network(repo, node)?;
        Ok(repo.cache_sources()?.into_iter().find(|p| p.magic == magic))
    }

    pub fn describe(repo: &Repository, node: &NodeConfig) -> Result<String> {
        let Some(policy) = Self::current(repo, node)? else {
            return Ok("自动缓存已关闭。可输入「启用自动缓存 512」，单位 MiB。".into());
        };
        let source = repo.node_by_name_or_id(&policy.node_id)?;
        let state = if !repo.load_rpc_health_monitor_policy()?.enabled {
            "RPC 监控关闭，已暂停"
        } else if !source.status.is_running() {
            "等待源节点启动"
        } else {
            "已启用，按 RPC 监控周期执行"
        };
        Ok(format!(
            "自动缓存 · {} · 原始区块上限 {} MiB · {state}。可用「关闭自动缓存」停止。",
            source.name, policy.max_mib
        ))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PolicyChange {
    witness: Option<admission::Witness>,
    before: Option<Follow>,
    after: Option<Follow>,
    magic: u32,
}

impl PolicyChange {
    pub fn prepare(repo: &Repository, node: &NodeConfig, max_mib: Option<u32>) -> Result<Self> {
        let magic = network(repo, node)?;
        let before = Follow::current(repo, node)?;
        let witness = repo.cache_witness(magic)?;
        let after = if let Some(max_mib) = max_mib {
            ensure!(
                (1..=65536).contains(&max_mib),
                "请输入 1 至 65536 MiB 的原始区块上限。"
            );
            ensure!(node.rpc_port > 0, "请先设置源节点 RPC 端口。");
            ensure!(
                witness.as_ref().is_none_or(|w| w.node_id != node.id),
                "自动缓存来源不能同时担任区块库见证。"
            );
            let policy = Follow {
                magic,
                node_id: node.id.clone(),
                max_mib,
            };
            ensure!(
                status(repo, node)?.is_none_or(|tip| tip.bytes < policy.max_bytes()),
                "已有缓存已达到所选上限。"
            );
            Some(policy)
        } else {
            None
        };
        ensure!(before != after, "当前网络已经是所选自动缓存策略。");
        Ok(Self {
            witness,
            before,
            after,
            magic,
        })
    }

    pub fn summary(&self) -> String {
        let old = self
            .before
            .as_ref()
            .map(|p| format!("原来源 {}，上限 {} MiB。", p.node_id, p.max_mib))
            .unwrap_or_default();
        let old = match &self.witness {
            Some(w) => format!(
                "{old}区块库见证 {}，每个新增高度均须双节点核验。",
                w.node_id
            ),
            None => old,
        };
        match &self.after{
            Some(p)=>format!("网络 {}。{old}使用所选节点自动缓存，每个监控轮次至多 64 块，原始区块总量上限 {} MiB。数据库索引和临时文件另占空间。源节点停止或 RPC 监控关闭时暂停。",self.magic,p.max_mib),
            None=>format!("网络 {}。{old}停止自动缓存，保留已有区块。",self.magic),
        }
    }

    pub fn apply(&self, repo: &Repository, node: &NodeConfig) -> Result<Option<Follow>> {
        ensure!(
            network(repo, node)? == self.magic && repo.node_by_name_or_id(&node.id)? == *node,
            "节点已变化，请重新确认。"
        );
        repo.update_cache_source(
            self.magic,
            self.before.as_ref(),
            self.after.as_ref(),
            self.witness.as_ref(),
        )?;
        let _ = journal(
            repo,
            node,
            EventKind::BlockCachePolicyChanged,
            self.summary(),
        );
        Ok(self.after.clone())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Health {
    Available,
    Unavailable,
    Rejected(crate::core::chain_comparison::Verdict),
}

#[derive(Default)]
pub(crate) struct Monitor {
    worker: Option<JoinHandle<(Follow, Result<Progress>)>>,
    prior: HashMap<u32, (Follow, Health)>,
    cursor: usize,
}

impl Monitor {
    pub fn tick(
        &mut self,
        repo: &Repository,
        nodes: &[NodeConfig],
        due: bool,
        mut assess: impl FnMut(&NodeConfig, serde_json::Value),
    ) {
        if self.worker.as_ref().is_some_and(|w| !w.is_finished()) || (!due && self.worker.is_none())
        {
            return;
        }
        let sources = match repo.cache_sources() {
            Ok(sources) => sources,
            Err(error) => {
                // Nothing below can run without the source list, and saying
                // nothing leaves the last journal entry claiming the cache is
                // healthy at a height nobody has checked since.
                log::warn!("Cannot read N3 cache sources: {error:#}");
                return;
            }
        };
        self.prior.retain(|_, (p, _)| sources.contains(p));
        if let Some(task) = self.worker.take() {
            match task.join() {
                Ok((p, result)) if sources.contains(&p) => {
                    if let Some(node) = nodes
                        .iter()
                        .find(|n| n.id == p.node_id && n.status.is_running())
                    {
                        let refusal = result
                            .as_ref()
                            .err()
                            .and_then(|e| e.downcast_ref::<admission::Refusal>());
                        let health = if let Some(issue) = refusal {
                            Health::Rejected(issue.verdict)
                        } else if result.is_ok() {
                            Health::Available
                        } else {
                            Health::Unavailable
                        };
                        let old = self.prior.insert(p.magic, (p, health));
                        if old.as_ref().map(|(_, prior)| *prior) != Some(health) {
                            if let Some(issue) = refusal {
                                assess(node, issue.evidence.clone());
                            }
                            let (severity, message) = match result {
                                Ok(progress) => (
                                    EventSeverity::Info,
                                    format!("自动缓存正常，高度 {}。", progress.tip.height),
                                ),
                                Err(e) => (
                                    EventSeverity::Warning,
                                    format!("自动缓存暂停，将在下轮重试。{e:#}"),
                                ),
                            };
                            if let Err(e) = repo.record_event(NewRuntimeEvent {
                                node_id: Some(node.id.clone()),
                                node_name: Some(node.name.clone()),
                                kind: EventKind::BlockCacheHealthChanged,
                                severity,
                                message,
                            }) {
                                log::warn!("Cache health event failed: {e}");
                            }
                        }
                    } else {
                        log::warn!(
                            "Automatic N3 caching result for network {} was not adopted: its source node is not running",
                            p.magic
                        );
                    }
                }
                Ok((p, _)) => {
                    // The policy changed while the worker ran, so its result
                    // describes a source set this workspace no longer has. It is
                    // not adopted — and saying nothing left the last journal
                    // entry claiming the cache was healthy.
                    log::warn!(
                        "Automatic N3 caching result for network {} was not adopted: the cache sources changed while it ran",
                        p.magic
                    );
                    if let Some(node) = nodes.iter().find(|n| n.id == p.node_id) {
                        if let Err(e) = repo.record_event(NewRuntimeEvent {
                            node_id: Some(node.id.clone()),
                            node_name: Some(node.name.clone()),
                            kind: EventKind::BlockCacheHealthChanged,
                            severity: EventSeverity::Warning,
                            message: format!(
                                "自动缓存结果未采纳：缓存来源或策略在本次运行期间已变化（网络 {}）。本轮结果已丢弃，下一轮按新配置重试。",
                                p.magic
                            ),
                        }) {
                            log::warn!("Cache health event failed: {e}");
                        }
                    }
                }
                Err(_) => log::warn!("Automatic N3 caching worker stopped unexpectedly"),
            }
        }
        if !due || sources.is_empty() {
            return;
        }
        // Round-robin across networks. No cache RPC or block validation runs
        // on the health sampling or process supervision threads.
        for _ in 0..sources.len() {
            let policy = sources[self.cursor % sources.len()].clone();
            self.cursor = (self.cursor + 1) % sources.len();
            let Some(node) = nodes
                .iter()
                .find(|n| n.id == policy.node_id && n.status.is_running())
                .cloned()
            else {
                continue;
            };
            let repo = repo.clone();
            self.worker = std::thread::Builder::new()
                .name("neonexus-n3-cache".into())
                .spawn(move || {
                    let result = repo
                        .cache_witness(policy.magic)
                        .and_then(|w| append_inner(&repo, &node, 64, Some(&policy), w));
                    (policy, result)
                })
                .map_err(|e| log::warn!("Cannot start cache worker: {e}"))
                .ok();
            break;
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/core/block_cache_follow.rs"]
mod tests;
