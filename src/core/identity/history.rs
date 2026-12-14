//! An alternative client can help locate a fork, never authorize a change to
//! the stored anchor. Do not expose workspace identifiers to the model.
use super::*;
use crate::core::chain_comparison::{compare, Comparison, Verdict};

#[derive(Debug)]
pub(super) struct Conflict(pub String);
impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("历史区块哈希与上次记录冲突。")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Finding {
    NoPeer,
    InsufficientEvidence,
    Unstable,
    MatchesAnchor,
    BothChanged,
    DifferentState,
    DifferentHistory,
    MissingRoot,
}

/// The lab membership and fleet a history review chooses its independent peer from.
///
/// A read that fails here used to be folded into `None` with `.ok()?`. That
/// dropped a review already recorded for the conflict and reported the read
/// failure as though there were no independent peer left to try.
pub(super) fn review_peer_context(
    repo: &Repository,
) -> Result<(std::collections::HashMap<String, u32>, Vec<NodeConfig>)> {
    let groups = repo
        .lab_groups()
        .context("failed to read the private lab membership for the history review")?;
    let nodes = repo
        .list_nodes()
        .context("failed to read the fleet for the history review")?;
    Ok((groups, nodes))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Review {
    checked_at_unix: u64,
    height: u64,
    expected_hash: String,
    pub(super) observed_hash: String,
    reader_id: String,
    reader_client: String,
    reader_version: String,
    peer_id: Option<String>,
    peer_client: Option<String>,
    peer_version: Option<String>,
    peer_hash: Option<String>,
    reader_state_root: Option<String>,
    peer_state_root: Option<String>,
    transaction_id: Option<String>,
    finding: Finding,
    earliest_observed: Option<u64>,
    previous_agreement: Option<u64>,
    execution_fields: Vec<String>,
}

impl Review {
    pub(super) fn differs(&self, old: &Self) -> bool {
        self.finding != old.finding
            || self.observed_hash != old.observed_hash
            || self.earliest_observed != old.earliest_observed
    }

    pub(super) fn retry_due(&self, now: u64) -> bool {
        matches!(
            self.finding,
            Finding::NoPeer | Finding::InsufficientEvidence | Finding::Unstable
        ) && now.saturating_sub(self.checked_at_unix) >= 60
    }

    fn classify(&mut self, pair: Comparison) {
        if pair.left.block_hash != self.observed_hash {
            self.finding = Finding::Unstable;
            return;
        }
        self.peer_hash = Some(pair.right.block_hash.clone());
        self.reader_state_root = pair.left.state_root;
        self.peer_state_root = pair.right.state_root;
        self.finding = match pair.verdict {
            Verdict::DifferentBlock if pair.right.block_hash == self.expected_hash => {
                Finding::MatchesAnchor
            }
            Verdict::DifferentBlock => Finding::DifferentHistory,
            Verdict::Verified => Finding::BothChanged,
            Verdict::MissingStateRoot => Finding::MissingRoot,
            Verdict::DifferentState => Finding::DifferentState,
            Verdict::DifferentGenesis => Finding::InsufficientEvidence,
        };
        if let Some(trace) = pair.divergence {
            self.earliest_observed = Some(trace.earliest_observed);
            self.previous_agreement = trace.previous_agreement;
            if let Some(execution) = trace.execution {
                self.transaction_id = execution.transaction_id;
                self.execution_fields = execution
                    .differences
                    .into_iter()
                    .map(str::to_owned)
                    .collect();
            }
        }
    }

    pub(super) fn gather(
        repo: &Repository,
        subject: &NodeConfig,
        before: &Snapshot,
        conflict: &Conflict,
        now: u64,
    ) -> Result<Option<Self>> {
        let Some(old) = before.report.as_ref() else {
            return Ok(None);
        };
        let (groups, nodes) = review_peer_context(repo)?;
        let reader_id = before.source.as_ref().map_or(&subject.id, |s| &s.id);
        let Some(reader) = nodes.iter().find(|n| &n.id == reader_id) else {
            return Ok(None);
        };
        let mut review = Self {
            checked_at_unix: now,
            height: old.height(),
            expected_hash: old.block_hash.clone(),
            observed_hash: conflict.0.clone(),
            reader_id: reader.id.clone(),
            reader_client: reader.node_type.to_string(),
            reader_version: reader.runtime_version.clone(),
            peer_id: None,
            peer_client: None,
            peer_version: None,
            peer_hash: None,
            reader_state_root: None,
            peer_state_root: None,
            transaction_id: None,
            finding: Finding::NoPeer,
            earliest_observed: None,
            previous_agreement: None,
            execution_fields: Vec::new(),
        };
        let mut candidates = nodes
            .iter()
            .filter(|n| {
                n.id != reader.id
                    && n.rpc_port != 0
                    && n.rpc_port != reader.rpc_port
                    && n.status.is_running()
                    && n.node_type.family() == ChainFamily::NeoN3
                    && n.network == reader.network
                    && groups.get(&n.id) == groups.get(&subject.id)
            })
            .collect::<Vec<_>>();
        let original = old.source.as_ref().map_or(&subject.id, |s| &s.id);
        candidates.sort_by_key(|peer| {
            (
                peer.node_type == reader.node_type,
                &peer.id != original,
                peer.runtime_version == reader.runtime_version,
            )
        });
        let started = Instant::now();
        // Limit extra work per newly detected conflict. Never hold a database
        // transaction while talking to another process.
        for peer in candidates.into_iter().take(2) {
            let Some(left) = Duration::from_secs(6).checked_sub(started.elapsed()) else {
                break;
            };
            review.finding = Finding::InsufficientEvidence;
            let Ok(pair) = compare(
                &groups,
                reader,
                peer,
                Some(old.height()),
                left.min(Duration::from_secs(4)),
            ) else {
                continue;
            };
            let current = repo
                .node_by_name_or_id(&peer.id)
                .context("failed to re-read the peer chosen for the history review")?;
            if pair.network_id != old.network_id
                || pair.left.genesis != old.genesis
                || pair.right.genesis != old.genesis
                || &current != peer
            {
                continue;
            }
            review.peer_id = Some(peer.id.clone());
            review.peer_client = Some(peer.node_type.to_string());
            review.peer_version = Some(peer.runtime_version.clone());
            review.classify(pair);
            break;
        }
        Ok(Some(review))
    }

    pub(super) fn incident(&self) -> Value {
        json!({"checked_at_unix":self.checked_at_unix,"height":self.height,"finding":self.finding,
            "different_client":self.peer_client.as_ref().map(|client|client!=&self.reader_client),
            "earliest_observed":self.earliest_observed,"previous_agreement":self.previous_agreement,
            "execution_fields":self.execution_fields})
    }

    pub(super) fn summary(&self) -> String {
        let label = match self.finding {
            Finding::NoPeer => "没有其他可用的同网节点。",
            Finding::InsufficientEvidence => "其他节点未提供足够的同链证据。",
            Finding::Unstable => "复核时来源区块哈希再次变化，请检查链头稳定性。",
            Finding::MatchesAnchor => "另一节点与留存区块哈希一致，请优先核对本次巡检来源。",
            Finding::BothChanged => "两个在线节点的区块哈希和状态根一致，但都与留存区块哈希不同。",
            Finding::DifferentState => {
                "两个在线节点均与留存区块不同，且同块状态根存在差异。请核对执行日志。"
            }
            Finding::DifferentHistory => "两个在线节点和留存记录分别指向三个不同的区块。",
            Finding::MissingRoot => "两个在线节点返回相同的新区块哈希，状态根证据不足。",
        };
        let mut text = format!(" 高度 {} 的独立复核显示，{label}", self.height);
        if let Some(h) = self.earliest_observed {
            text.push_str(&format!(" 回溯范围内最早观察到差异的高度为 {h}。"));
        }
        text
    }
}
