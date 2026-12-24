//! Inclusive range checks for short-lived disagreements. Reuse the identity
//! and genesis reads across the range. Never extrapolate across missing data.
use super::*;
use std::{cell::Cell, collections::HashMap};

pub(super) const LIMIT: u64 = 64;

#[derive(Debug, Clone, Copy, serde::Deserialize, Serialize)]
pub(crate) struct DisputedRange {
    pub from: u64,
    pub through: u64,
}

#[derive(Clone, Copy)]
pub(crate) enum Window<'a> {
    Monitor(&'a crate::repository::Repository),
    Trace {
        height: u64,
        offset: usize,
    },
    Range {
        from: u64,
        through: u64,
        offset: Option<usize>,
    },
    Recent {
        previous: Option<u64>,
        disputed: Option<DisputedRange>,
    },
}

impl Window<'_> {
    pub(crate) fn selection(
        from: u64,
        through: u64,
        offset: Option<usize>,
        trace: bool,
    ) -> Result<Self> {
        let window = if trace {
            ensure!(
                from == through,
                "Transaction tracing requires a single height"
            );
            Self::Trace {
                height: from,
                offset: offset.unwrap_or(0),
            }
        } else {
            Self::Range {
                from,
                through,
                offset,
            }
        };
        window.bounds(u64::MAX)?;
        Ok(window)
    }
    fn bounds(self, tip: u64) -> Result<(u64, u64, Option<usize>)> {
        match self {
            Self::Trace { height, offset } => Self::Range {
                from: height,
                through: height,
                offset: Some(offset),
            }
            .bounds(tip),
            Self::Monitor(_) => {
                anyhow::bail!("Resolve monitoring checkpoint before comparing blocks")
            }
            Self::Range {
                from,
                through,
                offset,
            } => {
                ensure!(
                    through >= from && through - from < LIMIT,
                    "Select 1 to {LIMIT} consecutive blocks in ascending order"
                );
                ensure!(
                    through <= tip,
                    "End height {through} exceeds common height {tip}"
                );
                ensure!(
                    offset.is_none_or(|x| x < 10000 && from == through),
                    "A transaction offset requires a single height and must be below 10000"
                );
                Ok((from, through, offset))
            }
            Self::Recent { previous, .. } => {
                let earliest = tip.saturating_sub(LIMIT - 1);
                let from = previous
                    .filter(|h| *h <= tip)
                    .unwrap_or_else(|| tip.saturating_sub(7))
                    .max(earliest)
                    .max(1.min(tip));
                Ok((from, tip, None))
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Audit {
    pub from: u64,
    pub through: u64,
    pub matched: u64,
    pub block_mismatches: Vec<u64>,
    pub state_mismatches: Vec<u64>,
    pub incomplete: Vec<u64>,
    pub rate_limited_nodes: Vec<String>,
    pub skipped: u64,
    /// Planned heights, including incomplete pairs. This is the coverage denominator.
    pub checked: usize,
    pub sampled_heights: Vec<u64>,
    // A cache writer must pin each staged payload to the exact agreement,
    // without re-reading a possibly different RPC response after the audit.
    #[serde(skip)]
    pub agreements: Vec<(u64, String, String)>,
    #[serde(skip)]
    pub coverage: Coverage,
    #[serde(skip)]
    pub revision: i64,
    pub tip_regressed: bool,
    pub unresolved_at: Option<u64>,
    pub pending_review: Option<DisputedRange>,
    pub focus: Comparison,
    pub execution: Option<ExecutionCheck>,
    pub witnesses: Vec<Corroboration>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Corroboration {
    pub node_id: String,
    pub client: String,
    pub version: String,
    pub height: u64,
    pub result: PeerResult,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction_result: Option<PeerResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction_issue: Option<&'static str>,
    pub block_hash: Option<String>,
    pub state_root: Option<String>,
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PeerResult {
    Unavailable,
    DifferentNetwork,
    Behind,
    DifferentGenesis,
    MissingRoot,
    MatchesBoth,
    MatchesLeft,
    MatchesRight,
    Neither,
}

impl PeerResult {
    pub fn label(self) -> &'static str {
        match self {
            Self::Unavailable => "Evidence unavailable",
            Self::DifferentNetwork => "Network ID differs",
            Self::Behind => "Behind requested block",
            Self::DifferentGenesis => "Genesis differs",
            Self::MissingRoot => "Missing state root",
            Self::MatchesBoth => "Matches both",
            Self::MatchesLeft => "Matches left",
            Self::MatchesRight => "Matches right",
            Self::Neither => "Matches neither",
        }
    }

    fn zh(self) -> &'static str {
        match self {
            Self::Unavailable => "证据不可用",
            Self::DifferentNetwork => "网络编号不同",
            Self::Behind => "未同步到该高度",
            Self::DifferentGenesis => "创世块不同",
            Self::MissingRoot => "缺少状态根",
            Self::MatchesBoth => "与两侧一致",
            Self::MatchesLeft => "与左侧一致",
            Self::MatchesRight => "与右侧一致",
            Self::Neither => "两侧均未匹配",
        }
    }
}

impl Audit {
    /// Only structured diagnostic fields may leave the local comparison.
    pub(crate) fn incident(&self) -> Value {
        let report = &self.focus;
        serde_json::json!({
            "comparison":report.verdict, "height":report.height,"unresolved_at":self.unresolved_at,
            "left_tip":report.left.tip,"right_tip":report.right.tip,
            "left_has_state":report.left.state_root.is_some(),"right_has_state":report.right.state_root.is_some(),
            "first_observed":report.divergence.as_ref().map(|d|d.earliest_observed),
            "state_mismatches":self.state_mismatches.len(),"block_mismatches":self.block_mismatches.len(),
            "missing":self.incomplete.len(),"skipped":self.skipped,"tip_regressed":self.tip_regressed,
            "rate_limited_peers":self.rate_limited_nodes.len(),
            "high_water":self.coverage.high_water, "retried":self.coverage.retried,
            "first_pending":self.coverage.pending.first(),
            "other_peers":self.witnesses.iter().map(|w|w.result).collect::<Vec<_>>(),
            "execution_fields":self.execution.as_ref().map(|e|&e.differences),
            "execution_outcome":self.execution.as_ref().map(|e|e.outcome),
            "transaction_index":self.execution.as_ref().and_then(|e|e.transaction_index),
            "transaction_peers":self.witnesses.iter().filter_map(|w|w.transaction_result).collect::<Vec<_>>()
        })
    }

    pub(crate) fn severity(&self) -> crate::events::EventSeverity {
        use crate::events::EventSeverity;
        if self.focus.verdict == Verdict::DifferentGenesis || self.pending_review.is_some() {
            EventSeverity::Critical
        } else if !self.verified() {
            EventSeverity::Warning
        } else {
            EventSeverity::Info
        }
    }

    pub fn json(&self) -> Result<Value> {
        let mut value = serde_json::to_value(self)?;
        value["verified"] = Value::Bool(self.verified());
        if let Some(e) = &self.execution {
            value["all_transaction_outputs_agree"] =
                Value::Bool(e.page_agrees() && e.offset == 0 && e.next_offset.is_none());
        }
        Ok(value)
    }

    pub fn verified(&self) -> bool {
        self.focus.verified()
            && self.matched == self.checked as u64
            && !self.tip_regressed
            && self.unresolved_at.is_none()
            && self.skipped == 0
            && self
                .execution
                .as_ref()
                .is_none_or(ExecutionCheck::page_agrees)
    }
    pub fn summary(&self) -> String {
        let label = if self.through - self.from == self.checked as u64 - 1 {
            "区间"
        } else {
            "分段采样"
        };
        let mut message = format!(
            "{label} {}–{} · 本轮检查 {} · 一致 {} · 区块哈希分歧 {:?} · 状态根分歧 {:?} · 证据不足 {:?}",
            self.from,
            self.through,
            self.checked,
            self.matched,
            self.block_mismatches,
            self.state_mismatches,
            self.incomplete
        );
        if !self.rate_limited_nodes.is_empty() {
            message.push_str(&format!(
                " · RPC 限流节点 {}。请稍后重试或缩短核验区间。",
                self.rate_limited_nodes.join("、")
            ));
        }
        if self.coverage.retried > 0 {
            message.push_str(&format!(" · 补验 {} 个高度", self.coverage.retried));
        }
        if let Some(span) = self.coverage.pending.first() {
            message.push_str(&format!(
                " · 待补验 {} 个高度，首段 {}–{}。可查询「核验进度」",
                self.skipped, span.from, span.through
            ));
        }
        if self.tip_regressed {
            message.push_str(" · 共同高度回退");
        }
        if let Some(height) = self.unresolved_at {
            message.push_str(&format!(" · 高度 {height} 的历史分歧仍未确认恢复"));
        }
        if self.focus.verdict == Verdict::DifferentGenesis {
            message.push_str(" · 创世块不匹配");
        }
        if let Some(review) = self.coverage.first_difference().filter(|p| {
            !self.execution.as_ref().is_some_and(|e| {
                e.outcome == ExecutionOutcome::OutputMismatch
                    && e.height == p.height
                    && e.transaction_index == p.difference_at
            })
        }) {
            message.push_str(&format!("\n{}", review.summary()));
        }
        if let Some(page) = &self.execution {
            message.push_str(&format!(
                "\n左侧 {} · 右侧 {}\n{}",
                self.focus.left.node_id,
                self.focus.right.node_id,
                page.summary()
            ));
            if let Some(next) = page.next_offset {
                message.push_str(&format!(
                    "\n继续检查请使用「核验交易 {} {} {}」。",
                    page.height, next, self.focus.right.node_id
                ));
            }
        }
        if !self.witnesses.is_empty() {
            message.push_str(&format!("\n高度 {} 的其他节点复核结果", self.focus.height));
            for witness in &self.witnesses {
                message.push_str(&format!(
                    "\n{} {} · {} · {}",
                    witness.client,
                    witness.version,
                    witness.node_id,
                    witness.result.zh()
                ));
                if let Some(result) = witness.transaction_result {
                    message.push_str(&format!(" · 交易输出{}", result.zh()));
                    if let Some(issue) = witness.transaction_issue {
                        message.push_str(&format!("（{issue}）"));
                    }
                }
            }
            message.push_str("\n同一实现的多个副本可能有相同问题。请核对版本、协议和独立证据。");
        }
        message
    }
}

/// The same two choices are used when dispatching a monitor job and when
/// requesting evidence after a disagreement. First-in-order wins equal ranks.
pub(crate) fn audit_witnesses<'a>(
    labs: &HashMap<String, u32>,
    expected: Option<u32>,
    nodes: &'a [NodeConfig],
    left: &NodeConfig,
    right: &NodeConfig,
    available: impl Fn(&NodeConfig) -> bool,
) -> impl Iterator<Item = &'a NodeConfig> {
    let choose = |excluded_port: u16| {
        nodes
            .iter()
            .filter(|n| {
                n.id != left.id
                    && n.id != right.id
                    && n.status.is_running()
                    && n.rpc_port != 0
                    && n.rpc_port != left.rpc_port
                    && n.rpc_port != right.rpc_port
                    && n.rpc_port != excluded_port
                    && n.network == left.network
                    && n.node_type.family() == left.node_type.family()
                    && labs.get(&n.id).copied() == expected
                    && available(n)
            })
            .min_by_key(|n| {
                (
                    n.node_type == left.node_type || n.node_type == right.node_type,
                    n.runtime_version == left.runtime_version
                        || n.runtime_version == right.runtime_version,
                )
            })
    };
    let first = choose(0);
    let second = first.and_then(|n| choose(n.rpc_port));
    [first, second].into_iter().flatten()
}

pub(crate) fn audit(
    labs: &HashMap<String, u32>,
    nodes: &[NodeConfig],
    left: &NodeConfig,
    right: &NodeConfig,
    window: Window,
    budget: Duration,
) -> Result<Audit> {
    audit_while(labs, nodes, left, right, window, budget, None)
}

pub(super) fn audit_while(
    labs: &HashMap<String, u32>,
    nodes: &[NodeConfig],
    left: &NodeConfig,
    right: &NodeConfig,
    window: Window,
    budget: Duration,
    scope: Option<ReadScope<'_>>,
) -> Result<Audit> {
    let limited = std::cell::RefCell::new(std::collections::BTreeSet::new());
    let pair_blocked = Cell::new(false);
    let mut report = audit_pair(
        labs,
        nodes,
        left,
        right,
        window,
        &scoped_rpc(
            budget,
            scope.as_ref().map(|s| s.active),
            |node| scope.as_ref().is_none_or(|s| (s.include)(node)),
            |n, blocked| {
                limited.borrow_mut().insert(n.id.clone());
                if blocked && (n.id == left.id || n.id == right.id) {
                    pair_blocked.set(true);
                }
            },
        ),
        &pair_blocked,
    )?;
    report.rate_limited_nodes = limited.into_inner().into_iter().collect();
    Ok(report)
}

/// Run exactly one monitoring pass after an explicit operator request. The
/// range-inspection APIs never write to this cursor. A stale pass cannot win
/// a race with another process or publish an obsolete all-clear.
pub(crate) fn run_audit_pass(
    repo: &crate::repository::Repository,
    left: &NodeConfig,
    right: &NodeConfig,
) -> Result<Audit> {
    let labs = repo.lab_groups()?;
    let report = audit(
        &labs,
        &repo.list_nodes()?,
        left,
        right,
        Window::Monitor(repo),
        Duration::from_secs(12),
    )?;
    ensure!(
        repo.node_by_name_or_id(&left.id)? == *left
            && repo.node_by_name_or_id(&right.id)? == *right
            && expected_lab_magic(&labs, left, right)?
                == expected_lab_magic(&repo.lab_groups()?, left, right)?,
        "Node settings changed during the check. Retry with the current pair"
    );
    repo.record_chain_audit(&report)?;
    let message = format!(
        "Operator audit · {} ↔ {} · {}",
        left.name,
        right.name,
        report.summary()
    );
    for node in [left, right] {
        repo.record_event(crate::events::NewRuntimeEvent {
            node_id: Some(node.id.clone()),
            node_name: Some(node.name.clone()),
            kind: crate::events::EventKind::ChainComparisonChanged,
            severity: report.severity(),
            message: message.clone(),
        })?;
    }
    Ok(report)
}

#[cfg(test)]
pub(super) fn audit_with(
    labs: &HashMap<String, u32>,
    nodes: &[NodeConfig],
    left: &NodeConfig,
    right: &NodeConfig,
    window: Window,
    rpc: &Call<'_>,
) -> Result<Audit> {
    audit_pair(labs, nodes, left, right, window, rpc, &Cell::new(false))
}

fn audit_pair(
    labs: &HashMap<String, u32>,
    nodes: &[NodeConfig],
    left: &NodeConfig,
    right: &NodeConfig,
    window: Window,
    rpc: &Call<'_>,
    pair_blocked: &Cell<bool>,
) -> Result<Audit> {
    let trace = matches!(window, Window::Trace { .. });
    if matches!(window, Window::Range { .. } | Window::Trace { .. }) {
        window.bounds(u64::MAX)?;
    }
    let expected = expected_lab_magic(labs, left, right)?;
    let (id, lt, rt) = pair_identity(left, right, rpc)?;
    verify_lab_magic(expected, id)?;
    let tip = lt.min(rt);
    let genesis = [
        block_at(left, 0, rpc, false)?.0,
        block_at(right, 0, rpc, false)?.0,
    ];
    let mut coverage = Coverage::default();
    let mut revision = 0;
    let window = if let Window::Monitor(repo) = window {
        let cursor = repo.chain_cursor(&left.id, &right.id, id, &genesis[0])?;
        coverage = cursor.coverage;
        revision = cursor.revision;
        Window::Recent {
            previous: cursor.last,
            disputed: cursor.disputed,
        }
    } else {
        window
    };
    let (mut from, through, offset) = window.bounds(tip)?;
    let previous = match window {
        Window::Recent { previous, .. } => previous,
        _ => None,
    };
    let monitored = matches!(window, Window::Recent { .. });
    let retry = if monitored {
        coverage.plan(previous, &mut from, tip)
    } else {
        Vec::new()
    };
    // Give the live window priority under the RPC deadline. Process the
    // resulting observations by height, even if a retry wrapped around.
    let mut sampled = (from..=through).chain(retry).collect::<Vec<_>>();
    let point = |n: &NodeConfig, h: u64, tip: u64, g: &str| -> Result<Evidence> {
        let (block_hash, state_root) = block_at(n, h, rpc, true)?;
        ensure!(
            h != 0 || block_hash == g,
            "Genesis changed during verification"
        );
        Ok(Evidence {
            node_id: n.id.clone(),
            client: n.node_type.to_string(),
            version: n.runtime_version.clone(),
            tip,
            genesis: g.to_owned(),
            block_hash,
            state_root,
        })
    };
    let mut missing = Vec::new();
    let mut blocks = Vec::new();
    let mut roots = Vec::new();
    let mut agreements = Vec::new();
    let mut matched = 0;
    let mut first_issue = None;
    let mut last_match = None;
    let mut partial = None;
    let mut last_verified = None;
    let mut observations = Vec::new();
    let mut agreed_review_blocks = HashMap::new();
    for (i, &h) in sampled.iter().enumerate() {
        // Finish the triggering height: two hashes can still disagree even
        // when the state root is unavailable. Later heights need both nodes.
        if pair_blocked.get() {
            missing.extend_from_slice(&sampled[i..]);
            break;
        }
        let (Ok(a), Ok(b)) = (
            point(left, h, lt, &genesis[0]),
            point(right, h, rt, &genesis[1]),
        ) else {
            missing.push(h);
            continue;
        };
        observations.push(classify(left, id, h, a, b));
    }
    sampled.sort_unstable();
    from = sampled[0];
    observations.sort_unstable_by_key(|report| report.height);
    for (index, mut report) in observations.into_iter().enumerate() {
        let h = report.height;
        match report.verdict {
            Verdict::Verified => {
                if coverage.review_at(h).is_some() {
                    agreed_review_blocks.insert(h, report.left.block_hash.clone());
                }
                if matches!(window, Window::Range { .. }) {
                    agreements.push((
                        h,
                        report.left.block_hash.clone(),
                        report
                            .left
                            .state_root
                            .clone()
                            .context("Missing verified root")?,
                    ));
                }
                matched += 1;
                last_match = Some(report);
                last_verified = Some(h);
            }
            Verdict::MissingStateRoot => {
                missing.push(h);
                partial.get_or_insert(report);
            }
            Verdict::DifferentGenesis => {
                first_issue = Some(report);
                missing.clone_from(&sampled);
                break;
            }
            kind => {
                if kind == Verdict::DifferentBlock {
                    blocks.push(h)
                } else {
                    roots.push(h)
                }
                if first_issue.is_none() {
                    let previous_agreement = last_verified.filter(|p| p.checked_add(1) == Some(h));
                    report.divergence = Some(Divergence {
                        earliest_observed: h,
                        previous_agreement,
                        blocks_examined: index as u64 + 1,
                        reason: if previous_agreement.is_some() {
                            "Immediately preceding block and root agreed"
                        } else {
                            "First observed mismatch in this window. No adjacent verified predecessor"
                        },
                        shared_hash: None,
                        execution: None,
                    });
                    first_issue = Some(report);
                }
            }
        }
    }
    missing.sort_unstable();
    if monitored {
        coverage.finish(&sampled, &missing);
    }
    // The original disagreement may be older than the next rolling window.
    // It stays open until both peers return matching complete evidence.
    let mut pending_review = match window {
        Window::Recent { disputed, .. } => disputed,
        _ => None,
    };
    // Compact disjoint incidents into a covering interval. Drain a bounded
    // prefix each pass and stop at the first missing or divergent height.
    for _ in 0..8 {
        let Some(span) = pending_review else {
            break;
        };
        let h = span.from;
        let resolved = if sampled.binary_search(&h).is_ok() {
            !(missing.contains(&h) || blocks.contains(&h) || roots.contains(&h))
        } else if h > tip || pair_blocked.get() {
            false
        } else {
            match (
                point(left, h, lt, &genesis[0]),
                point(right, h, rt, &genesis[1]),
            ) {
                (Ok(a), Ok(b)) => {
                    let mut historical = classify(left, id, h, a, b);
                    let verified = historical.verified();
                    if verified && coverage.review_at(h).is_some() {
                        agreed_review_blocks.insert(h, historical.left.block_hash.clone());
                    }
                    if matches!(
                        historical.verdict,
                        Verdict::DifferentState | Verdict::DifferentBlock
                    ) && first_issue.as_ref().is_none_or(|other| h < other.height)
                    {
                        historical.divergence=Some(Divergence{
                            earliest_observed:h,previous_agreement:None,blocks_examined:1,shared_hash:None,execution:None,
                            reason:"This older disagreement remains open outside the current sampling window",
                        });
                        first_issue = Some(historical);
                    }
                    verified
                }
                _ => false,
            }
        };
        if !resolved {
            break;
        }
        if let Some(progress) = coverage.review_at(h) {
            if !agreed_review_blocks
                .get(&h)
                .is_some_and(|hash| progress.resolved(left, right, hash, rpc))
            {
                break;
            }
            coverage.execution_reviews.remove(0);
            // At most one pinned output per height per pass.
            if coverage.review_at(h).is_some() {
                break;
            }
        }
        pending_review = (h < span.through).then(|| DisputedRange {
            from: h + 1,
            ..span
        });
    }
    let unresolved_at = pending_review.map(|s| s.from);
    for &h in blocks.iter().chain(&roots) {
        let span = pending_review.get_or_insert(DisputedRange {
            from: h,
            through: h,
        });
        span.from = span.from.min(h);
        span.through = span.through.max(h);
    }
    let focus = first_issue.or(partial).or(last_match).context(
        "No usable indexed blocks in the selected range. Check RPC responses and the deadline",
    )?;
    let track = monitored || (offset.is_none() && focus.verdict == Verdict::DifferentState);
    let (execution, conflict) = if (focus.verdict == Verdict::DifferentState
        && (!monitored || pending_review.is_some_and(|s| s.from == focus.height)))
        || (offset.is_some()
            && matches!(focus.verdict, Verdict::Verified | Verdict::MissingStateRoot))
    {
        let (page, conflict) = execution::inspect_page(
            left,
            right,
            focus.height,
            &focus.left.block_hash,
            if track {
                execution::Scan::Monitor(&focus, coverage.review_at(focus.height))
            } else if trace {
                execution::Scan::Extended(offset.unwrap_or(0))
            } else {
                execution::Scan::Page(offset.unwrap_or(0))
            },
            rpc,
        );
        (Some(page), conflict)
    } else {
        (None, None)
    };
    let mut witnesses = Vec::new();
    if focus.divergence.is_some() || conflict.is_some() {
        for peer in audit_witnesses(labs, expected, nodes, left, right, |_| true) {
            let mut witness = corroborate(peer, &focus, rpc);
            if let Some(conflict) = &conflict {
                let pinned = &focus.left.block_hash;
                if witness.block_hash.as_ref() == Some(pinned) {
                    witness.transaction_result = Some(
                        match conflict.corroborate(peer, focus.height, pinned, rpc) {
                            Ok((true, false)) => PeerResult::MatchesLeft,
                            Ok((false, true)) => PeerResult::MatchesRight,
                            Ok(_) => PeerResult::Neither,
                            Err(issue) => {
                                witness.transaction_issue = Some(issue);
                                PeerResult::Unavailable
                            }
                        },
                    );
                } else {
                    witness.transaction_result = Some(PeerResult::Unavailable);
                    witness.transaction_issue = Some("未能确认同一区块和网络");
                }
            }
            witnesses.push(witness);
        }
    }
    if track {
        if let Some(page) = execution.as_ref() {
            if let Some(key) = page.scan_key.as_ref() {
                if let Some(mut progress) =
                    execution::Progress::from_check(page, &focus, key.clone())
                {
                    progress.witnesses = witnesses
                        .iter()
                        .filter_map(|w| {
                            Some((w.node_id.clone(), w.transaction_result?.label().to_owned()))
                        })
                        .collect();
                    coverage.save_review(progress, false);
                }
            }
        }
    }
    Ok(Audit {
        agreements,
        from,
        through,
        matched,
        block_mismatches: blocks,
        state_mismatches: roots,
        incomplete: missing,
        rate_limited_nodes: Vec::new(),
        unresolved_at,
        pending_review,
        tip_regressed: coverage.high_water > tip,
        skipped: coverage.remaining(),
        checked: sampled.len(),
        sampled_heights: sampled,
        coverage,
        revision,
        focus,
        execution,
        witnesses,
    })
}

fn corroborate(node: &NodeConfig, focus: &Comparison, rpc: &Call<'_>) -> Corroboration {
    let mut out = Corroboration {
        node_id: node.id.clone(),
        client: node.node_type.to_string(),
        version: node.runtime_version.clone(),
        height: focus.height,
        result: PeerResult::Unavailable,
        transaction_result: None,
        transaction_issue: None,
        block_hash: None,
        state_root: None,
    };
    let Ok((id, tip)) = identity(node, rpc) else {
        return out;
    };
    if id != focus.network_id {
        out.result = PeerResult::DifferentNetwork;
        return out;
    }
    if tip < focus.height {
        out.result = PeerResult::Behind;
        return out;
    }
    let Ok(e) = evidence(node, tip, focus.height, rpc) else {
        return out;
    };
    if e.genesis != focus.left.genesis {
        out.result = PeerResult::DifferentGenesis;
        return out;
    }
    let agrees =
        |side: &Evidence| e.block_hash == side.block_hash && e.state_root == side.state_root;
    out.result = if e.state_root.is_none() {
        PeerResult::MissingRoot
    } else if agrees(&focus.left) && agrees(&focus.right) {
        PeerResult::MatchesBoth
    } else if agrees(&focus.left) {
        PeerResult::MatchesLeft
    } else if agrees(&focus.right) {
        PeerResult::MatchesRight
    } else {
        PeerResult::Neither
    };
    out.block_hash = Some(e.block_hash);
    out.state_root = e.state_root;
    out
}
