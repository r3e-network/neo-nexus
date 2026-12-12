//! Continue only within the same incident. The ordered transaction identifiers
//! and the two state roots are part of the binding, even if an RPC peer keeps
//! returning the same block hash. A cursor never certifies prior outputs.
use super::{Comparison, ExecutionCheck, Outcome};
use crate::snapshots::sha256_bytes;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Progress {
    key: String,
    list_hash: String,
    pub height: u64,
    pub block_hash: String,
    pub nodes: [String; 2],
    pub offset: usize,
    pub compared: usize,
    pub transactions: usize,
    pub resume_at: usize,
    pub difference_at: Option<usize>,
    pub transaction_id: Option<String>,
    pub fields: Vec<String>,
    pub locations: Vec<String>,
    pub witnesses: Vec<(String, String)>,
}

impl Progress {
    // A root match cannot by itself resolve an observed output mismatch.
    // Require the same transaction at its original index and pin the lists
    // again after reading both results. A shared replacement block supersedes
    // the old incident only when both its hash and state root agree.
    pub(in crate::core::chain_comparison) fn resolved(
        &self,
        a: &super::NodeConfig,
        b: &super::NodeConfig,
        hash: &str,
        rpc: &super::Call<'_>,
    ) -> bool {
        let Some(index) = self.difference_at else {
            return true;
        };
        if hash != self.block_hash {
            return true;
        }
        let Some(id) = self.transaction_id.as_deref() else {
            return false;
        };
        let verify = |n: &super::NodeConfig| super::transactions(n, self.height, hash, rpc);
        let (Ok(left), Ok(right)) = (verify(a), verify(b)) else {
            return false;
        };
        if left != right
            || list_hash(&left) != self.list_hash
            || left.get(index).map(String::as_str) != Some(id)
        {
            return false;
        }
        let output = |n: &super::NodeConfig| super::read(n, id, index, self.height, hash, rpc);
        matches!((output(a),output(b)),(Ok(x),Ok(y)) if x==y)
            && verify(a).is_ok_and(|v| v == left)
            && verify(b).is_ok_and(|v| v == right)
    }

    pub(crate) fn summary(&self) -> String {
        if let Some(index) = self.difference_at {
            format!(
                "高度 {} · 交易索引 {index} · 执行差异 {} · {}。等待复查，仍保留分歧记录。",
                self.height,
                self.locations.join("、"),
                self.transaction_id.as_deref().unwrap_or_default()
            )
        } else {
            format!("高度 {} · 最近一次检查从索引 {} 开始，比较 {} 笔，全块共 {} 笔。下一轮从索引 {} 复核。",self.height,self.offset,self.compared,self.transactions,self.resume_at)
        }
    }

    pub(in crate::core::chain_comparison) fn from_check(
        check: &ExecutionCheck,
        focus: &Comparison,
        key: String,
    ) -> Option<Self> {
        if !matches!(check.outcome, Outcome::OutputMismatch | Outcome::PageAgrees) {
            return None;
        }
        let difference_at = check.transaction_index;
        let resume_at = difference_at.or(check.next_offset).unwrap_or_default();
        Some(Self {
            key,
            list_hash: check.list_hash.clone()?,
            height: check.height,
            block_hash: check.block_hash.clone(),
            nodes: [focus.left.node_id.clone(), focus.right.node_id.clone()],
            offset: check.offset,
            compared: check.compared,
            transactions: check.transactions?,
            resume_at,
            difference_at,
            transaction_id: check.transaction_id.clone(),
            fields: check.differences.iter().map(|s| s.to_string()).collect(),
            locations: check.locations.iter().map(|d| d.path.clone()).collect(),
            witnesses: Vec::new(),
        })
    }
}

// IDs are validated, canonical 256-bit hashes of a fixed width.
pub(super) fn list_hash(ids: &[String]) -> String {
    sha256_bytes(ids.concat().as_bytes())
}

#[derive(Clone, Copy)]
pub(in crate::core::chain_comparison) enum Scan<'a> {
    Page(usize),
    Extended(usize),
    Monitor(&'a Comparison, Option<&'a Progress>),
}

impl Scan<'_> {
    pub(super) fn start(self, ids: &[String], digest: Option<&str>) -> (usize, Option<String>) {
        match self {
            Self::Page(start) | Self::Extended(start) => (start, None),
            Self::Monitor(focus, prior) => {
                let a = &focus.left;
                let b = &focus.right;
                let Ok(bytes) = serde_json::to_vec(&(
                    focus.network_id,
                    focus.height,
                    &a.genesis,
                    &a.block_hash,
                    (&a.node_id, &a.client, &a.version, &a.state_root),
                    (&b.node_id, &b.client, &b.version, &b.state_root),
                    digest,
                )) else {
                    return (0, None);
                };
                let key = sha256_bytes(&bytes);
                let offset = prior
                    .filter(|p| p.key == key && p.height == focus.height && p.resume_at < ids.len())
                    .map_or(0, |p| p.resume_at);
                (offset, Some(key))
            }
        }
    }
}
