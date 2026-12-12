//! Operator-approved replacement for a lost upgrade witness. The original
//! baseline is immutable and the new peer must reproduce that checkpoint.
use super::*;

#[derive(PartialEq, Eq)]
pub(crate) struct WitnessChange {
    pub node: NodeConfig,
    pub candidate: NodeConfig,
    sequence: i64,
    previous: Option<String>,
    generation: u64,
    baseline: Baseline,
    progress: Option<Point>,
    through: u64,
    conflict: Option<Conflict>,
}

impl WitnessChange {
    pub(crate) fn prepare(repo: &Repository, node: &NodeConfig, id: &str) -> Result<Self> {
        let review = repo
            .upgrade_review(&node.id)?
            .filter(Review::pending)
            .context("该节点没有待验收的定时升级。")?;
        let candidate = repo.node_by_name_or_id(id)?;
        let labs = repo.lab_groups()?;
        ensure!(
            scope(node, &labs) == review.baseline.scope
                && eligible(node, &candidate, &labs)
                && candidate.pid.is_some(),
            "请选择另一台同网、正在运行并开放本机 RPC 的节点。"
        );
        let previous = review.witness_id().map(str::to_owned);
        if let Some(old) = &previous {
            ensure!(old != &candidate.id, "该节点已经是验收见证。");
            ensure!(
                review.status == WitnessUnavailable
                    || !repo
                        .list_nodes()?
                        .iter()
                        .any(|p| &p.id == old && eligible(node, p, &labs)),
                "原见证仍在线，请先恢复原见证或等待不可用告警。"
            );
        }
        require_clean(repo, &candidate, review.baseline.magic)?;
        Ok(Self {
            node: node.clone(),
            candidate,
            sequence: review.sequence,
            previous,
            generation: review.witness_revision,
            baseline: review.baseline,
            progress: review.progress,
            through: review.required_through,
            conflict: review.conflict,
        })
    }
    pub(crate) fn summary(&self) -> String {
        format!("更换 {} 的升级验收见证 · 验收 #{}\n{} → {}（{} {}，{}）\n确认后先检查新见证的网络、创世块、原高度 {} 及已记录的检查点。保留分歧证据，从原高度重新逐块核验。通过前同网仍暂停定时升级。",self.node.name,self.sequence,
            self.previous.as_deref().unwrap_or("仅本机"),self.candidate.name,self.candidate.node_type,self.candidate.runtime_version,self.candidate.id,self.baseline.point.height)
    }
    fn verify(&self, labs: &Labs, rpc: &Call<'_>) -> Read<()> {
        let p = &self.candidate;
        let (magic, h, g) = chain(p, labs, rpc, WitnessUnavailable)?;
        if self.baseline.magic != magic || self.baseline.genesis != g {
            return Err(WrongNetwork.into());
        }
        if h < self.through {
            return Err(Behind.into());
        }
        for saved in std::iter::once(&self.baseline.point)
            .chain(self.progress.as_ref())
            .chain(self.conflict.as_ref().map(|c| &c.expected))
        {
            if h < saved.height {
                return Err(Behind.into());
            }
            same(saved, &point(p, saved.height, rpc, WitnessUnavailable)?)?;
        }
        Ok(())
    }

    pub(crate) fn apply(&self, repo: &Repository) -> Result<String> {
        self.apply_with(repo, &bounded_rpc(BUDGET))
    }
    pub(super) fn apply_with(&self, repo: &Repository, rpc: &Call<'_>) -> Result<String> {
        self.verify(&repo.lab_groups()?, rpc)
            .map_err(|e| anyhow::anyhow!("新见证未通过核验，未更换。{}", e.0.label()))?;
        let message = format!("已应用经用户确认的变更\n{}", self.summary());
        repo.commit_upgrade_witness(self, &message)?;
        Ok(message)
    }
}

impl Review {
    pub(crate) fn witness_id(&self) -> Option<&str> {
        self.replacement
            .as_deref()
            .or(self.baseline.witness.as_deref())
    }
    pub(crate) fn replace_witness(&mut self, id: &str) -> Result<()> {
        self.witness_revision = self
            .witness_revision
            .checked_add(1)
            .context("Too many witness changes")?;
        self.replacement = Some(id.to_owned());
        self.checked_at = 0;
        self.progress = None;
        self.common_tip = None;
        self.pid = None;
        self.status = self.conflict.as_ref().map_or(Pending, |c| c.kind);
        Ok(())
    }
}
