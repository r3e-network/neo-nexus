//! Two independent, stable samples of the same N3 head. Compare the full
//! membership sets in memory. Never persist raw membership lists.
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Dispute {
    pub reason: Reason,
    primary_height: u64,
    witness_height: u64,
    different: Vec<Duty>,
    unavailable: Vec<Duty>,
    #[serde(default)]
    trace: Option<Trace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Finding {
    SameState,
    MissingRoot,
    DifferentState,
    DifferentBlock,
    Unstable,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Trace {
    finding: Finding,
    different_client: bool,
    earliest_observed: Option<u64>,
    previous_agreement: Option<u64>,
    execution_fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Anchor {
    pub height: u64,
    hash: String,
}

impl Anchor {
    fn resolved(
        &self,
        inspection: Inspection<'_>,
        readers: (&NodeConfig, &NodeConfig),
        left: &Sample,
        right: &Sample,
        chain: (u64, &str),
    ) -> bool {
        if left.height.min(right.height) < self.height {
            return false;
        }
        if left.height == self.height && right.height == self.height {
            return left.hash == self.hash
                && right.hash == self.hash
                && left.state_root.is_some()
                && left.state_root == right.state_root;
        }
        let Ok(groups) = inspection.repo.lab_groups() else {
            return false;
        };
        crate::core::chain_comparison::compare_while(
            &groups,
            readers.0,
            readers.1,
            Some(self.height),
            Duration::from_secs(4),
            inspection.active,
        )
        .is_ok_and(|c| {
            c.verified()
                && c.network_id == chain.0
                && c.left.genesis == chain.1
                && c.right.genesis == chain.1
                && c.left.block_hash == self.hash
                && c.right.block_hash == self.hash
        })
    }
}

impl Trace {
    // A second bounded probe must reproduce both exact blocks. A changed
    // reply can never turn a membership dispute into a verified sample.
    fn gather(
        inspection: Inspection<'_>,
        primary: &NodeConfig,
        witness: &NodeConfig,
        left: &Sample,
        right: &Sample,
        chain: (u64, &str),
    ) -> Self {
        use crate::core::chain_comparison::{compare_while, Verdict};
        let mut trace = Self {
            finding: Finding::Unavailable,
            different_client: primary.node_type != witness.node_type,
            earliest_observed: None,
            previous_agreement: None,
            execution_fields: Vec::new(),
        };
        let Ok(groups) = inspection.repo.lab_groups() else {
            return trace;
        };
        let Ok(report) = compare_while(
            &groups,
            primary,
            witness,
            Some(left.height),
            Duration::from_secs(4),
            inspection.active,
        ) else {
            return trace;
        };
        if report.network_id != chain.0
            || report.left.genesis != chain.1
            || report.right.genesis != chain.1
            || report.left.block_hash != left.hash
            || report.right.block_hash != right.hash
            || report.left.state_root != left.state_root
            || report.right.state_root != right.state_root
        {
            trace.finding = Finding::Unstable;
            return trace;
        }
        trace.finding = match report.verdict {
            Verdict::Verified => Finding::SameState,
            Verdict::MissingStateRoot => Finding::MissingRoot,
            Verdict::DifferentGenesis => Finding::Unstable,
            Verdict::DifferentBlock => Finding::DifferentBlock,
            Verdict::DifferentState => Finding::DifferentState,
        };
        if let Some(d) = report.divergence {
            trace.earliest_observed = Some(d.earliest_observed);
            trace.previous_agreement = d.previous_agreement;
            if let Some(e) = d.execution {
                trace.execution_fields = e.differences.into_iter().map(str::to_owned).collect();
            }
        }
        trace
    }
}

impl std::fmt::Display for Trace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self.finding {
            Finding::SameState => {
                " 两端报告的状态根相同，请重点核对名单查询、授权生效高度与 RPC 实现。"
            }
            Finding::MissingRoot => " 状态根证据不足，暂时无法区分执行差异与查询差异。",
            Finding::DifferentState => " 同块状态根不同，请核对协议生效高度与执行日志。",
            Finding::DifferentBlock => " 已复现区块分歧，请复核分叉前后的区块。",
            Finding::Unstable => " 复核期间区块或网络发生变化，请检查来源稳定性。",
            Finding::Unavailable => " 未能复核区块执行结果，请检查历史数据和 RPC。",
        })?;
        if let Some(h) = self.earliest_observed {
            write!(f, " 回溯范围内最早观察到差异的高度为 {h}。")?;
        }
        if !self.execution_fields.is_empty() {
            write!(f, " 执行差异字段为 {}。", self.execution_fields.join("、"))?;
        }
        Ok(())
    }
}

impl Dispute {
    pub(super) fn finding(&self) -> Option<Finding> {
        self.trace.as_ref().map(|t| t.finding)
    }

    pub(super) fn affected(&self) -> (&[Duty], &[Duty]) {
        (&self.different, &self.unavailable)
    }
}

impl std::fmt::Display for Dispute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} 来源高度 {}，见证高度 {}。",
            self.reason, self.primary_height, self.witness_height
        )?;
        for (label, duties) in [
            ("名单不一致", &self.different),
            ("证据不完整", &self.unavailable),
        ] {
            if !duties.is_empty() {
                let list = duties
                    .iter()
                    .map(|d| d.slug())
                    .collect::<Vec<_>>()
                    .join("、");
                write!(f, " {label}的职责为 {list}。")?;
            }
        }
        if let Some(trace) = &self.trace {
            write!(f, "{trace}")?;
        }
        Ok(())
    }
}

fn compare(left: &Sample, right: &Sample, focus: Option<&[Watch]>) -> Option<Dispute> {
    let mut mismatch = Dispute {
        reason: Reason::HeightSkew,
        primary_height: left.height,
        witness_height: right.height,
        different: Vec::new(),
        unavailable: Vec::new(),
        trace: None,
        anchor: None,
    };
    if left.height != right.height {
        return Some(mismatch);
    }
    if left.hash != right.hash {
        mismatch.reason = Reason::BlockMismatch;
        return Some(mismatch);
    }
    for duty in Duty::ALL {
        if focus.is_some_and(|items| !items.iter().any(|w| w.duty == duty)) {
            continue;
        }
        match (left.members.get(&duty), right.members.get(&duty)) {
            (Some(a), Some(b)) if a == b => {}
            (Some(_), Some(_)) => mismatch.different.push(duty),
            _ => mismatch.unavailable.push(duty),
        }
    }
    if left.state_root.is_some()
        && right.state_root.is_some()
        && left.state_root != right.state_root
    {
        mismatch.anchor = Some(Anchor {
            height: left.height,
            hash: left.hash.clone(),
        });
    }
    mismatch.reason = if !mismatch.different.is_empty() {
        Reason::MembershipMismatch
    } else if mismatch.anchor.is_some() {
        Reason::StateMismatch
    } else if !mismatch.unavailable.is_empty() {
        Reason::IncompletePair
    } else {
        return None;
    };
    Some(mismatch)
}

pub(super) fn verify(
    inspection: Inspection<'_>,
    subject: &NodeConfig,
    snapshot: &Snapshot,
    primary: &NodeConfig,
    left: &Sample,
    focus: Option<&[Watch]>,
    chain: (u64, &str),
) -> Result<bool> {
    let Some(witness) = snapshot.witness.as_ref() else {
        return Ok(false);
    };
    if !witness.running {
        return Err(anyhow::Error::msg(Reason::WitnessUnavailable));
    }
    let (peer, magic, tip, genesis) = crate::core::inspection::reader_while(
        inspection.repo,
        subject,
        Some(witness),
        inspection.active,
    )
    .map_err(|error| {
        if error.is::<crate::core::chain_comparison::ChainMismatch>() {
            error
        } else {
            anyhow::Error::msg(Reason::WitnessUnavailable)
        }
    })?;
    ensure!(
        peer.id != primary.id && peer.rpc_port != primary.rpc_port,
        "身份见证与巡检来源重复。"
    );
    crate::core::chain_comparison::require_chain(
        chain == (magic, genesis.as_str()),
        "身份见证与巡检来源链身份不符。",
    )?;
    let right = sample(
        &peer,
        magic,
        tip,
        &genesis,
        focus,
        snapshot,
        inspection.active,
    )
    .map_err(|error| {
        if error.is::<history::Conflict>() {
            anyhow::Error::msg(Reason::WitnessHistoryConflict)
        } else if error.is::<Reason>() || error.is::<crate::core::chain_comparison::ChainMismatch>()
        {
            error
        } else {
            anyhow::Error::msg(Reason::WitnessUnavailable)
        }
    })?;
    if let Some(anchor) = snapshot
        .failure
        .as_ref()
        .and_then(|f| f.state_conflict.as_ref())
    {
        let repeated = left.height == anchor.height
            && right.height == anchor.height
            && left.hash == anchor.hash
            && right.hash == anchor.hash
            && left.state_root.is_some()
            && right.state_root.is_some()
            && left.state_root != right.state_root;
        if !repeated && !anchor.resolved(inspection, (primary, &peer), left, &right, chain) {
            return Err(anyhow::Error::msg(Reason::StatePending));
        }
    }
    if let Some(mut dispute) = compare(left, &right, focus) {
        if matches!(
            dispute.reason,
            Reason::MembershipMismatch | Reason::BlockMismatch | Reason::StateMismatch
        ) {
            dispute.trace = Some(Trace::gather(
                inspection, primary, &peer, left, &right, chain,
            ));
        }
        return Err(anyhow::Error::msg(dispute));
    }
    Ok(left.state_root.is_some() && right.state_root.is_some())
}
