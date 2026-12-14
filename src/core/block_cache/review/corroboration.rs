//! Additional evidence is advisory. A second live node cannot clear a hold
//! against a recorded reference, even if both live clients now agree.
use super::*;
use crate::core::chain_comparison::{compare, Comparison, Verdict};
use anyhow::{Context, Result};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Finding {
    LivePairAgrees,
    SupportsReference,
    OtherHistory,
    Unstable,
    InsufficientEvidence,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Corroboration {
    height: u32,
    peer: String,
    peer_client: String,
    peer_version: String,
    is_original_source: bool,
    finding: Finding,
    earliest_observed: Option<u64>,
    previous_agreement: Option<u64>,
    transaction_id: Option<String>,
    fields: Vec<String>,
}

impl Corroboration {
    pub(super) fn summary(&self) -> String {
        let result = match self.finding {
            Finding::LivePairAgrees => {
                "两个在线节点在该高度一致，至少一份留存记录与在线结果冲突。检查区块库来源和历史版本。"
            }
            Finding::SupportsReference => {
                "另一节点与历史记录一致。优先检查当前节点的协议配置、版本和执行日志。"
            }
            Finding::OtherHistory => {
                "另一节点也未能与留存记录一致，请保留各方数据并核查网络与执行差异。"
            }
            Finding::Unstable => "复查期间在线证据发生变化，请检查是否发生回退或分叉。",
            Finding::InsufficientEvidence => "另一节点未能提供完整的同高度证据。",
        };
        let mut text = format!(
            "高度 {} · 复查 {} {} · {result}",
            self.height, self.peer_client, self.peer
        );
        if let Some(h) = self.earliest_observed {
            text.push_str(&format!(" 回溯范围内最早观察到差异的高度为 {h}。"));
        }
        if let Some(tx) = &self.transaction_id {
            text.push_str(&format!(" 交易 {tx}。"));
            if !self.fields.is_empty() {
                text.push_str(&format!(" 差异字段 {}。", self.fields.join("、")));
            }
        }
        text
    }

    pub(super) fn incident(&self) -> serde_json::Value {
        json!({"height":self.height,"peer_is_source":self.is_original_source,"finding":self.finding,
            "first_observed":self.earliest_observed,"previous_agreement":self.previous_agreement,
            "execution_fields":self.fields})
    }
}

fn classify(issue: &Issue, pair: &Comparison, genesis: &str) -> Finding {
    if pair.left.genesis != genesis
        || pair.right.genesis != genesis
        || matches!(
            pair.verdict,
            Verdict::MissingStateRoot | Verdict::DifferentGenesis
        )
    {
        return Finding::InsufficientEvidence;
    }
    if Some(&pair.left.block_hash) != issue.actual_hash.as_ref()
        || pair.left.state_root != issue.actual_root
    {
        return Finding::Unstable;
    }
    if pair.verified() {
        return Finding::LivePairAgrees;
    }
    if Some(&pair.right.block_hash) == issue.expected_hash.as_ref()
        && pair.right.state_root.is_some()
        && pair.right.state_root == issue.expected_root
    {
        return Finding::SupportsReference;
    }
    Finding::OtherHistory
}

pub(super) fn gather(
    repo: &Repository,
    node: &NodeConfig,
    report: &Review,
) -> Result<Option<Corroboration>> {
    let Some(issue) = report.issues.iter().find(|i| {
        matches!(
            i.problem,
            Problem::DifferentBlock | Problem::DifferentState | Problem::ConflictingRecords
        )
    }) else {
        return Ok(None);
    };
    // The peer that would corroborate this issue is chosen from the lab
    // membership and the fleet. A read that fails is not "no peer": saving
    // the review with an absent corroboration would read as if every other
    // live node had been considered and none could help.
    let labs = repo
        .lab_groups()
        .context("failed to read the private lab membership for corroboration")?;
    let nodes = repo
        .list_nodes()
        .context("failed to read the fleet for corroboration")?;
    let Some(peer) = nodes
        .iter()
        .filter(|n| {
            n.status.is_running()
                && n.id != node.id
                && n.rpc_port != 0
                && n.rpc_port != node.rpc_port
                && n.network == node.network
                && n.node_type.family() == node.node_type.family()
                && labs.get(&n.id) == labs.get(&node.id)
        })
        .min_by_key(|n| {
            (
                Some(&n.id) != issue.source.as_ref(),
                n.node_type == node.node_type,
                n.runtime_version == node.runtime_version,
                &n.id,
            )
        })
    else {
        return Ok(None);
    };
    let mut out = Corroboration {
        height: issue.height,
        peer: peer.id.clone(),
        peer_client: peer.node_type.to_string(),
        peer_version: peer.runtime_version.clone(),
        is_original_source: Some(&peer.id) == issue.source.as_ref(),
        finding: Finding::InsufficientEvidence,
        earliest_observed: None,
        previous_agreement: None,
        transaction_id: None,
        fields: vec![],
    };
    if let Ok(pair) = compare(
        &labs,
        node,
        peer,
        Some(issue.height.into()),
        Duration::from_secs(5),
    ) {
        let current = repo
            .node_by_name_or_id(&peer.id)
            .context("failed to re-read the corroborating node")?;
        if pair.network_id != report.magic as u64 || &current != peer {
            return Ok(None);
        }
        out.finding = classify(issue, &pair, &report.genesis);
        if matches!(
            out.finding,
            Finding::SupportsReference | Finding::OtherHistory
        ) {
            if let Some(trace) = pair.divergence {
                out.earliest_observed = Some(trace.earliest_observed);
                out.previous_agreement = trace.previous_agreement;
                if let Some(exec) = trace.execution {
                    out.transaction_id = exec.transaction_id;
                    out.fields = exec.differences.into_iter().map(str::to_owned).collect();
                }
            }
        }
    }
    Ok(Some(out))
}
