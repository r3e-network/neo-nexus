//! Recurring local checks of N3 and Neo X consensus evidence. Keep the last verified
//! window if RPC fails or returns a conflicting history. No signing requests.
use super::*;
use crate::{
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    repository::Repository,
    roles::NodeRole,
    signing::SignerRegistry,
};
use serde::Deserialize;

const WINDOW: u32 = 8;

#[derive(Debug)]
pub(super) struct InvalidWitness(pub u32);
#[derive(Debug)]
pub(crate) struct WaitingForBlock;
impl std::fmt::Display for WaitingForBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Neo X 目前只有创世块，等待同步首个带签名的区块。")
    }
}

#[derive(Debug)]
struct HistoryConflict(u32);
impl std::fmt::Display for HistoryConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Consensus history changed at block {}", self.0)
    }
}
impl std::fmt::Display for InvalidWitness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cannot verify consensus witness at block {}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Finding {
    WaitingForBlock,
    SealsVerified,
    RepeatedOutOfTurn,
    Included,
    ShortSample,
    NotIncluded,
    NotEligible,
    NoPublicKey,
    Unavailable,
    InvalidWitness,
    HistoryConflict,
    SourceMismatch,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SealStats {
    ecdsa: u32,
    bls_threshold: u32,
    consecutive_out_of_turn: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Evidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seals: Option<SealStats>,
    network_id: u32,
    genesis: String,
    from: u32,
    through: u32,
    block_hash: String,
    observed: u64,
    key: Option<String>,
    eligible: u32,
    included: u32,
    last_included: Option<u32>,
    longest_interval_ms: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Report {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    pub node_id: String,
    pub revision: u64,
    pub binding: String,
    #[serde(default)]
    neox: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    issue: Option<neox::Issue>,
    checked: u64,
    finding: Finding,
    failed_height: Option<u32>,
    #[serde(default)]
    retry_pending: bool,
    last_verified: Option<Evidence>,
}

impl Report {
    pub fn severity(&self) -> EventSeverity {
        match self.finding {
            Finding::SealsVerified
            | Finding::WaitingForBlock
            | Finding::Included
            | Finding::ShortSample => EventSeverity::Info,
            Finding::InvalidWitness | Finding::HistoryConflict | Finding::SourceMismatch => {
                EventSeverity::Critical
            }
            _ => EventSeverity::Warning,
        }
    }

    fn recommendation(&self) -> &'static str {
        match self.finding {
            Finding::WaitingForBlock=>"目前只有创世块，等待同步首个带签名的区块。",
            Finding::SealsVerified=>"dBFT 区块签名核验通过。无法据此判定本机参与签名。",
            Finding::RepeatedOutOfTurn=>"最近连续至少 3 块非按序出块，签名核验通过。请对照独立节点、出块间隔和视图切换日志，不能据此判定验证人离线。",
            Finding::Included=>"绑定公钥的签名已收录。无法据此识别具体签名机器。",
            Finding::NotIncluded=>"连续 8 块均有资格但签名未被收录。请核对 dBFT 角色、Commit 日志、对等连接和签名器。区块只需达到门槛，未收录不能判定离线。",
            Finding::NotEligible=>"绑定公钥未出现在采样区块的验证集合中。请核对历史选举、网络和签名绑定。",
            Finding::ShortSample=>"绑定公钥在样本内的可签区块不足 8 块，且未观察到签名收录。请等待后续区块。",
            Finding::NoPublicKey=>"区块见证通过，但无法获取绑定公钥。请核对验证人身份和签名器配置。",
            Finding::Unavailable=>"本次未获得完整证据。请检查 RPC、链头、网络配置和区块头留存。此前结果不能说明当前状态。",
            Finding::InvalidWitness=>"本次区块见证核验未通过。请用独立客户端核对该高度的区块头、前一区块和网络编号，检查客户端协议版本。",
            Finding::SourceMismatch=>"巡检来源的网络编号或创世块与预期不一致。已拒绝该来源的数据，请检查来源配置、数据目录和 RPC 端口。",
            Finding::HistoryConflict=>"网络身份、历史区块或高度与上次核验冲突。请检查是否换链、回滚或切换了 RPC，先用独立节点复核。",
        }
    }

    pub fn summary(&self) -> String {
        self.summary_with_names(true)
    }

    fn summary_with_names(&self, show_names: bool) -> String {
        let mut text = String::from(if self.neox {
            "Neo X 签名巡检"
        } else {
            "N3 签名巡检"
        });
        if let Some(h) = self.failed_height {
            text.push_str(&format!(" · 异常高度 {h}"));
        }
        if let Some(issue) = self.issue {
            text.push_str(&format!(" · {issue}"));
        }
        text.push_str(&format!(" · {}", self.recommendation()));
        if let Some(s) = &self.source {
            if show_names {
                text.push_str(&format!(" 采样来源 {}。", s.name));
            } else {
                text.push_str(" 已使用独立巡检来源。");
            }
        }
        if self.retry_pending {
            text.push_str(" 本轮未完成原异常高度复核，告警保留。");
        }
        if let Some(e) = &self.last_verified {
            if e.source_name.as_ref() != self.source.as_ref().map(|s| &s.name) {
                if show_names {
                    text.push_str(&format!(
                        " 上次核验来源为{}。",
                        e.source_name.as_deref().unwrap_or("本节点")
                    ));
                } else {
                    text.push_str(" 上次核验与本次采样的来源不同。");
                }
            }
            text.push_str(&format!(" 最近通过核验的区间 {}–{}。", e.from, e.through));
            if let Some(interval) = e.longest_interval_ms {
                text.push_str(&format!("最长出块间隔 {interval} ms。"));
            }
            if let Some(stats) = &e.seals {
                text.push_str(&format!(
                    "ECDSA {} 块，BLS 门限签名 {} 块，末尾连续非按序 {} 块。",
                    stats.ecdsa, stats.bls_threshold, stats.consecutive_out_of_turn
                ));
            }
            if e.key.is_some() {
                text.push_str(&format!(
                    "绑定公钥可签 {} 块，收录 {} 块。",
                    e.eligible, e.included
                ));
                if let Some(h) = e.last_included {
                    text.push_str(&format!("最近收录于 {h}。"));
                }
            }
        }
        text
    }

    pub fn incident(&self) -> Value {
        let last_verified = self.last_verified.as_ref().map(|e| {
            let mut last = json!({"from":e.from,"through":e.through,"observed":e.observed,
                "longest_interval_ms":e.longest_interval_ms});
            if let Some(stats) = &e.seals {
                last["seals"] = json!(stats);
            } else {
                last["eligible"] = json!(e.eligible);
                last["included"] = json!(e.included);
                last["last_included"] = json!(e.last_included);
            }
            last
        });
        json!({
            "family":if self.neox{"neo_x"}else{"neo_n3"},
            "independent_source":self.source.is_some(),
            "finding":self.finding,"issue":self.issue,
            "failed_height":self.failed_height,"retry_pending":self.retry_pending,
            "last_verified":last_verified
        })
    }

    pub(super) fn check_chain(&self, id: u64, genesis: &str, tip: u32) -> Result<()> {
        if let Some(old) = &self.last_verified {
            if u64::from(old.network_id) != id || old.genesis != genesis || old.through > tip {
                return Err(anyhow::Error::msg(HistoryConflict(old.through)));
            }
        }
        if let Some(height) = self.failed_height {
            ensure!(height <= tip, "Waiting for the original height");
        }
        Ok(())
    }

    // Use the same RPC deadline as the new window. A later successful window
    // alone cannot clear a failure that has aged out of that window.
    pub(super) fn recheck(
        &self,
        sample: &Participation,
        rpc: &dyn Fn(&str, Value) -> Result<Value>,
    ) -> Result<()> {
        if let Some(old) = self
            .last_verified
            .as_ref()
            .filter(|e| e.through < sample.from)
        {
            let hash = if sample.neox_validators.is_some() {
                neox::pin(rpc, old.through)?
            } else {
                rpc("getblockhash", json!([old.through]))?
                    .as_str()
                    .context("Missing prior block hash")?
                    .to_owned()
            };
            if !hash
                .trim_start_matches("0x")
                .eq_ignore_ascii_case(old.block_hash.trim_start_matches("0x"))
            {
                return Err(anyhow::Error::msg(HistoryConflict(old.through)));
            }
        }
        if let Some(h) = self.failed_height.filter(|h| *h < sample.from) {
            let mut retry = Participation {
                source: sample.source.clone(),
                network_id: sample.network_id,
                neox_validators: sample.neox_validators,
                genesis: sample.genesis.clone(),
                from: h,
                through: h,
                sampled_tip: sample.sampled_tip,
                blocks: Vec::new(),
                validators: Vec::new(),
                selected_key: None,
                scope: sample.scope,
            };
            retry.collect(rpc)?;
        }
        Ok(())
    }

    fn evaluate(&mut self, result: Result<Participation>) {
        let sample = match result {
            Ok(s) => s,
            Err(err) => {
                self.issue = err.downcast_ref::<neox::Issue>().copied();
                if err.is::<crate::core::chain_comparison::ChainMismatch>() {
                    self.finding = Finding::SourceMismatch;
                } else if err.is::<WaitingForBlock>() {
                    self.finding = Finding::WaitingForBlock;
                } else if let Some(invalid) = err.downcast_ref::<InvalidWitness>() {
                    self.finding = Finding::InvalidWitness;
                    self.failed_height = Some(invalid.0);
                } else if let Some(conflict) = err.downcast_ref::<HistoryConflict>() {
                    self.finding = Finding::HistoryConflict;
                    self.failed_height = Some(conflict.0);
                }
                return;
            }
        };
        let Some(end) = sample.blocks.last() else {
            return;
        };
        if let Some(old) = &self.last_verified {
            if old.network_id != sample.network_id
                || old.genesis != sample.genesis
                || old.through > sample.through
                || sample
                    .blocks
                    .iter()
                    .any(|b| b.height == old.through && b.hash != old.block_hash)
            {
                self.finding = Finding::HistoryConflict;
                self.failed_height = Some(old.through);
                return;
            }
        }
        let selected = sample
            .selected_key
            .as_ref()
            .and_then(|key| sample.validators.iter().find(|v| v.fingerprint == *key));
        let seals = sample.neox_validators.map(|_| {
            let mut stats = SealStats {
                ecdsa: 0,
                bls_threshold: 0,
                consecutive_out_of_turn: 0,
            };
            for seal in sample.blocks.iter().filter_map(|b| b.seal.as_ref()) {
                match seal.scheme {
                    neox::Scheme::Ecdsa => stats.ecdsa += 1,
                    neox::Scheme::BlsThreshold => stats.bls_threshold += 1,
                }
                stats.consecutive_out_of_turn = if seal.in_turn {
                    0
                } else {
                    stats.consecutive_out_of_turn + 1
                };
            }
            stats
        });
        self.finding = if let Some(stats) = &seals {
            if stats.consecutive_out_of_turn >= 3 {
                Finding::RepeatedOutOfTurn
            } else {
                Finding::SealsVerified
            }
        } else {
            match selected {
                None if sample.selected_key.is_none() => Finding::NoPublicKey,
                None => Finding::NotEligible,
                Some(v) if v.included_blocks > 0 => Finding::Included,
                Some(v) if v.eligible_blocks >= WINDOW => Finding::NotIncluded,
                Some(_) => Finding::ShortSample,
            }
        };
        self.last_verified = Some(Evidence {
            source_name: sample.source.map(|s| s.name),
            seals,
            network_id: sample.network_id,
            genesis: sample.genesis,
            from: sample.from,
            through: sample.through,
            block_hash: end.hash.clone(),
            observed: self.checked,
            key: sample.selected_key,
            eligible: selected.map_or(0, |s| s.eligible_blocks),
            included: selected.map_or(0, |s| s.included_blocks),
            last_included: selected.and_then(|s| s.last_included),
            longest_interval_ms: sample.blocks.iter().filter_map(|b| b.interval_ms).max(),
        });
    }
}

pub(crate) fn eligible(node: &NodeConfig, role: Option<NodeRole>) -> bool {
    match node.node_type.family() {
        ChainFamily::NeoN3 => role == Some(NodeRole::Consensus),
        ChainFamily::NeoX => node.network != crate::types::Network::Private,
    }
}

pub(crate) fn run(
    repo: &Repository,
    registry: &SignerRegistry,
    node: &NodeConfig,
) -> Result<(Report, bool)> {
    let binding = repo.consensus_binding(node)?;
    let source = repo.inspection_source(&node.id)?;
    ensure!(
        node.status.is_running()
            && (node.rpc_port != 0 || source.is_some())
            && eligible(node, repo.load_node_role(&node.id)?),
        "请启动 N3 共识节点或 Neo X 公网节点，并配置可读 RPC。N3 也可设置独立巡检来源。"
    );
    let prior = repo.consensus_report(&node.id)?;
    let old = prior.as_ref().filter(|r| r.binding == binding);
    let result = inspect_with_history(node, repo, registry, WINDOW, None, old, source.as_ref());
    record_sample(repo, node, binding, prior.as_ref(), result, source)
}

fn record_sample(
    repo: &Repository,
    node: &NodeConfig,
    binding: String,
    prior: Option<&Report>,
    result: Result<Participation>,
    source: Option<Source>,
) -> Result<(Report, bool)> {
    let old = prior.filter(|r| r.binding == binding);
    let mut report = Report {
        source,
        node_id: node.id.clone(),
        binding,
        revision: prior
            .as_ref()
            .map_or(0, |r| r.revision)
            .checked_add(1)
            .context("Sample revision overflow")?,
        neox: node.node_type.family() == ChainFamily::NeoX,
        issue: None,
        checked: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
        finding: Finding::Unavailable,
        failed_height: None,
        retry_pending: false,
        last_verified: old.and_then(|r| r.last_verified.clone()),
    };
    report.evaluate(result);
    if let Some(unresolved) =
        old.filter(|r| r.failed_height.is_some() || r.finding == Finding::SourceMismatch)
    {
        if report.finding == Finding::Unavailable {
            report.finding = unresolved.finding;
            report.issue = unresolved.issue;
            report.failed_height = unresolved.failed_height;
            report.retry_pending = report.failed_height.is_some();
        } else if report.finding == Finding::SourceMismatch {
            report.failed_height = unresolved.failed_height;
            report.retry_pending = report.failed_height.is_some();
        }
    }
    let changed = old.is_none_or(|r| {
        r.finding != report.finding
            || r.failed_height != report.failed_height
            || r.issue != report.issue
    });
    let event = (changed
        && (report.severity() != EventSeverity::Info
            || old.is_some_and(|r| r.severity() != EventSeverity::Info)))
    .then(|| NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::ConsensusWitnessChanged,
        severity: report.severity(),
        message: report.summary(),
    });
    repo.save_consensus_report(node, &report, event)?;
    Ok((report, changed))
}

pub(crate) fn status(repo: &Repository, node: &NodeConfig, now: u64) -> Result<Value> {
    status_for(repo, node, now, true)
}

pub(crate) fn status_for(
    repo: &Repository,
    node: &NodeConfig,
    now: u64,
    show_names: bool,
) -> Result<Value> {
    let policy = repo.load_rpc_health_monitor_policy()?.normalized();
    let mut output =
        json!({"monitor_enabled":policy.enabled,"current":false,"verified_current":false});
    let source = repo.inspection_source(&node.id)?;
    let summary = if node.rpc_port == 0 && source.is_none() {
        let hint = if node.node_type.family() == ChainFamily::NeoN3 {
            "可用「设置巡检来源 节点名」绑定同网只读节点。"
        } else {
            ""
        };
        format!("节点未配置 HTTP RPC，已跳过签名巡检。{hint}")
    } else if node.node_type.family() == ChainFamily::NeoX
        && node.network == crate::types::Network::Private
    {
        "Neo X 私链缺少已确认的 dBFT 验证人配置，暂不支持签名巡检。".into()
    } else if !eligible(node, repo.load_node_role(&node.id)?) {
        "仅自动巡检配置为验证人的节点。可用「共识签名 8」手动核验。".into()
    } else if let Some(r) = repo.consensus_report(&node.id)? {
        if r.binding != repo.consensus_binding(node)? {
            "节点进程或身份配置已变更，等待新一轮签名巡检。".into()
        } else {
            let age = now.checked_sub(r.checked);
            let fresh = policy.enabled
                && node.status.is_running()
                && source == r.source
                && age.is_some_and(|n| n <= policy.interval_seconds.max(30) * 3);
            output["current"] = json!(fresh);
            output["verified_current"] = json!(
                fresh
                    && !matches!(
                        r.finding,
                        Finding::WaitingForBlock
                            | Finding::Unavailable
                            | Finding::SourceMismatch
                            | Finding::HistoryConflict
                            | Finding::InvalidWitness
                    )
            );
            output["checked_at_unix"] = json!(r.checked);
            output["age_seconds"] = json!(age);
            output["evidence"] = r.incident();
            output["severity"] = json!(r.severity().to_string());
            let label = if fresh {
                "最近巡检"
            } else {
                "历史巡检，当前状态待确认"
            };
            format!(
                "{label}（{}）{}",
                age.map_or("时钟异常".into(), |n| format!("{n} 秒前")),
                r.summary_with_names(show_names)
            )
        }
    } else {
        "暂无签名巡检记录。请检查进程、RPC 与工作区监控。".into()
    };
    let summary = if let Some(s) = &source {
        if show_names {
            output["source"] = json!(s);
            format!("{}\n{summary}", s.describe())
        } else {
            output["independent_source"] = json!(true);
            output["source_running"] = json!(s.running);
            format!("{}\n{summary}", s.scoped_description())
        }
    } else {
        summary
    };
    output["summary"] = json!(if policy.enabled {
        summary
    } else {
        format!("RPC 监控已关闭。{summary}")
    });
    Ok(output)
}

#[cfg(test)]
#[path = "../../../tests/unit/core/consensus_monitor.rs"]
mod tests;
