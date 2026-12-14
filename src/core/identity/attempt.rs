//! Sampling failures and the last accepted membership report have different
//! lifetimes. Retain both until a successful check verifies the old anchor.
use super::*;
use crate::core::inspection::Source;

pub(crate) struct Snapshot {
    pub target: bool,
    pub binding: String,
    pub watches: Vec<Watch>,
    pub source: Option<Source>,
    pub witness: Option<Source>,
    pub report: Option<Report>,
    pub failure: Option<Failure>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Reason {
    InvalidRoot,
    StateMismatch,
    StatePending,
    WitnessUnavailable,
    WitnessHistoryConflict,
    HeightSkew,
    BlockMismatch,
    MembershipMismatch,
    IncompletePair,
    SourceMismatch,
    HistoryConflict,
    Behind,
    AnchorUnavailable,
    SourceStopped,
    RpcDisabled,
    MovingHead,
    Unavailable,
}

impl Reason {
    fn critical(self) -> bool {
        matches!(
            self,
            Self::SourceMismatch
                | Self::StateMismatch
                | Self::HistoryConflict
                | Self::BlockMismatch
                | Self::MembershipMismatch
                | Self::WitnessHistoryConflict
        )
    }

    fn advice(self) -> &'static str {
        match self {
            Self::InvalidRoot => "状态根的格式或高度不正确，已拒绝本次核验。",
            Self::StateMismatch => "两端同块状态根不同，已暂停更新。请复核协议版本与区块执行结果。",
            Self::StatePending => "尚未在原冲突区块确认两端状态根一致，请检查历史状态可用性。",
            Self::WitnessUnavailable => "身份见证不可用。请检查见证节点进程与 RPC，未回退到单源。",
            Self::WitnessHistoryConflict => {
                "身份见证与留存区块哈希冲突。请复核见证节点在原高度的区块。"
            }
            Self::HeightSkew => "身份核验两端高度不同。请等待两端追平后重试。",
            Self::BlockMismatch => "两端同高区块哈希不同。请先对比区块历史，暂不认定成员资格。",
            Self::MembershipMismatch => {
                "两端同块成员名单不一致。请核对客户端、协议配置及角色授权，暂停依赖本次结果的操作。"
            }
            Self::IncompletePair => "双节点身份核验证据不足。请检查 RPC 方法和合约返回结果。",
            Self::SourceMismatch => {
                "链身份变化，网络编号或创世块与预期不符。请核对巡检来源、数据目录和 RPC 端口。"
            }
            Self::HistoryConflict => {
                "历史区块哈希与上次记录冲突。请在独立节点复核原高度，暂停依赖本次身份数据的操作。"
            }
            Self::Behind => "链头回退或来源尚未追平。请核对同步进度，等待来源达到上次采样高度。",
            Self::AnchorUnavailable => {
                "无法读取上次采样高度的区块哈希。请检查 RPC 和历史区块留存。"
            }
            Self::SourceStopped => "独立巡检来源已停止。请恢复来源或切换到同链节点。",
            Self::RpcDisabled => "本机 RPC 已关闭。可用「巡检来源」选择同链节点。",
            Self::MovingHead => "连续两次采样期间链头均发生变化。请等待链头稳定后重试。",
            Self::Unavailable => "未取得有效的链上数据。请检查巡检来源、RPC 连通性和同步进度。",
        }
    }
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.advice())
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Failure {
    alert: Reason,
    last: Reason,
    first_at_unix: u64,
    last_at_unix: u64,
    consecutive: u64,
    anchor_height: Option<u64>,
    observed_height: Option<u64>,
    independent_source: bool,
    #[serde(default)]
    witness_generation: Option<String>,
    #[serde(default)]
    dispute: Option<Box<pair::Dispute>>,
    #[serde(default)]
    last_dispute: Option<Box<pair::Dispute>>,
    #[serde(default)]
    pub(super) state_conflict: Option<pair::Anchor>,
    source_generation: Option<String>,
    last_generation: Option<String>,
    #[serde(default)]
    pub(super) review: Option<Box<history::Review>>,
}

impl Failure {
    pub(super) fn observe(
        snapshot: &Snapshot,
        error: &anyhow::Error,
        now: u64,
        observed_height: Option<u64>,
    ) -> (Self, bool) {
        let dispute = error.downcast_ref::<pair::Dispute>();
        let last = if let Some(d) = dispute {
            d.reason
        } else if error.is::<crate::core::chain_comparison::ChainMismatch>() {
            Reason::SourceMismatch
        } else if error.is::<history::Conflict>() {
            Reason::HistoryConflict
        } else {
            error
                .downcast_ref::<Reason>()
                .copied()
                .unwrap_or(Reason::Unavailable)
        };
        let prior = snapshot.failure.as_ref();
        let retained = prior.filter(|p| p.alert.critical() && !last.critical());
        let alert = retained.map_or(last, |p| p.alert);
        let last_generation = snapshot.source.as_ref().map(|s| s.generation.clone());
        let source_generation =
            retained.map_or_else(|| last_generation.clone(), |p| p.source_generation.clone());
        let witness_generation = retained.map_or_else(
            || snapshot.witness.as_ref().map(|s| s.generation.clone()),
            |p| p.witness_generation.clone(),
        );
        let (mut dispute, last_dispute) = match retained {
            Some(p) => (p.dispute.clone(), dispute.cloned().map(Box::new)),
            None => (dispute.cloned().map(Box::new), None),
        };
        let state_conflict = dispute
            .as_mut()
            .and_then(|d| d.anchor.take())
            .or_else(|| prior.and_then(|p| p.state_conflict.clone()));
        let changed = prior.is_none_or(|p| {
            p.alert != alert
                || p.state_conflict.is_some() != state_conflict.is_some()
                || p.dispute.as_deref().map(pair::Dispute::affected)
                    != dispute.as_deref().map(pair::Dispute::affected)
                || p.dispute.as_deref().and_then(pair::Dispute::finding)
                    != dispute.as_deref().and_then(pair::Dispute::finding)
                || p.source_generation != source_generation
                || p.witness_generation != witness_generation
        });
        (
            Self {
                alert,
                witness_generation,
                dispute,
                last_dispute,
                state_conflict,
                review: prior.and_then(|f| f.review.clone()),
                last,
                first_at_unix: prior.map_or(now, |p| p.first_at_unix),
                last_at_unix: now,
                consecutive: prior.map_or(1, |p| p.consecutive.saturating_add(1)),
                anchor_height: snapshot.report.as_ref().map(|r| r.height()),
                observed_height,
                independent_source: snapshot.source.is_some(),
                source_generation,
                last_generation,
            },
            changed,
        )
    }

    pub(super) fn review_history(
        &mut self,
        repo: &Repository,
        node: &NodeConfig,
        before: &Snapshot,
        conflict: &history::Conflict,
        now: u64,
        manual: bool,
    ) -> Result<bool> {
        if !manual
            && before
                .failure
                .as_ref()
                .is_some_and(|f| f.matches_source(before.source.as_ref()))
            && self
                .review
                .as_ref()
                .is_some_and(|r| r.observed_hash == conflict.0 && !r.retry_due(now))
        {
            return Ok(false);
        }
        let gathered = history::Review::gather(repo, node, before, conflict, now)?;
        let old = std::mem::replace(&mut self.review, gathered.map(Box::new));
        Ok(self
            .review
            .as_ref()
            .is_some_and(|r| old.as_ref().is_some_and(|p| r.differs(p))))
    }

    pub fn last_matches_source(&self, source: Option<&Source>) -> bool {
        self.last_generation.as_ref() == source.map(|s| &s.generation)
    }

    pub fn matches_witness(&self, witness: Option<&Source>) -> bool {
        self.witness_generation.as_ref() == witness.map(|s| &s.generation)
    }

    pub fn matches_source(&self, source: Option<&Source>) -> bool {
        self.source_generation.as_ref() == source.map(|s| &s.generation)
    }

    pub fn severity(&self) -> EventSeverity {
        if self.alert.critical() {
            EventSeverity::Critical
        } else {
            EventSeverity::Warning
        }
    }

    pub fn summary(&self) -> String {
        let mut text = format!(
            "身份巡检连续 {} 次未完成。{}",
            self.consecutive,
            (if self.last == self.alert {
                &self.dispute
            } else {
                &self.last_dispute
            })
            .as_ref()
            .map_or_else(|| self.last.to_string(), |d| d.to_string())
        );
        if self.last != self.alert {
            text.push_str(" 上次严重告警尚未解除。");
            text.push_str(
                &self
                    .dispute
                    .as_ref()
                    .map_or_else(|| self.alert.to_string(), |d| d.to_string()),
            );
        }
        if let Some(a) = &self.state_conflict {
            text.push_str(&format!(" 高度 {} 的状态根分歧待复核。", a.height));
        }
        if let Some(h) = self.anchor_height {
            text.push_str(&format!(" 保留高度 {h} 的历史记录。"));
        }
        if let Some(h) = self.observed_height {
            text.push_str(&format!(" 本次观察高度 {h}。"));
        }
        if let Some(review) = &self.review {
            text.push_str(&review.summary());
        }
        text
    }

    pub fn incident(&self) -> Value {
        json!({"sample":self.alert,"last_attempt":self.last,"state_conflict_height":self.state_conflict.as_ref().map(|a|a.height),"paired":self.witness_generation.is_some(),"dispute":self.dispute,"last_dispute":self.last_dispute,"severity":self.severity().label(),
            "review":self.review.as_ref().map(|r|r.incident()),
            "first_at_unix":self.first_at_unix,"last_at_unix":self.last_at_unix,
            "consecutive":self.consecutive,"anchor_height":self.anchor_height,
            "observed_height":self.observed_height,"independent_source":self.independent_source})
    }
}

pub(crate) enum Check {
    Sample(Box<Report>),
    Failed(Failure),
}
impl Check {
    pub fn summary(&self) -> String {
        match self {
            Self::Sample(r) => r.summary(),
            Self::Failed(f) => f.summary(),
        }
    }
    pub fn incident(&self) -> Value {
        match self {
            Self::Sample(r) => r.incident(),
            Self::Failed(f) => f.incident(),
        }
    }
    pub fn severity(&self) -> EventSeverity {
        match self {
            Self::Sample(r) => r.severity(),
            Self::Failed(f) => f.severity(),
        }
    }
    pub fn needs_attention(&self) -> bool {
        self.severity() != EventSeverity::Info
    }
    pub fn report(&self) -> Option<&Report> {
        match self {
            Self::Sample(r) => Some(r),
            Self::Failed(_) => None,
        }
    }
}
