//! The operator's deliberate exit from an acceptance that cannot complete.
//! The evidence is kept and the hold is released; this is never a verification.
use super::*;

#[derive(PartialEq, Eq)]
pub(crate) struct Abandonment {
    pub node: NodeConfig,
    sequence: i64,
    before: Review,
    scope: String,
    pinned: bool,
    peers: usize,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |v| v.as_secs())
}

impl Abandonment {
    pub(crate) fn prepare(repo: &Repository, node: &NodeConfig) -> Result<Self> {
        let before = repo
            .upgrade_review(&node.id)?
            .filter(Review::pending)
            .context("该节点没有待验收的定时升级。")?;
        let labs = repo.lab_groups()?;
        let own = scope(node, &labs);
        Ok(Self {
            node: node.clone(),
            sequence: before.sequence,
            before,
            peers: repo
                .list_nodes()?
                .iter()
                .filter(|n| n.id != node.id && scope(n, &labs) == own)
                .count(),
            scope: own,
            pinned: repo.runtime_pin(&node.id)?.is_some(),
        })
    }

    /// What confirming this actually does, including the part that is not
    /// reversible by this action: the network stops being held back.
    pub(crate) fn summary(&self) -> String {
        let mut text = format!(
            "放弃 {} 的升级验收 · 验收 #{}\n当前结论：{}",
            self.node.name,
            self.sequence,
            self.before.status.label()
        );
        if let Some(c) = self
            .before
            .conflict
            .as_ref()
            .or(self.before.last_conflict.as_ref())
        {
            text.push_str(&format!(
                "\n高度 {} 的分歧证据会保留。放弃不等于核验通过，也不判定哪一方正确。",
                c.expected.height
            ));
        }
        if self.peers == 0 {
            text.push_str(&format!(
                "\n确认后解除 {} 的定时升级保持；当前同网没有其他节点受影响。",
                self.scope
            ));
        } else {
            text.push_str(&format!(
                "\n确认后解除 {} 的定时升级保持，同网另外 {} 台节点可能在下一轮被升级。",
                self.scope, self.peers
            ));
        }
        text.push_str(if self.pinned {
            "\n本节点版本已锁定，定时升级会跳过它。"
        } else {
            "\n本节点未锁定版本，下一轮仍可能被升级并重新发起验收；不再参与请先「锁定版本」。"
        });
        text
    }

    pub(crate) fn apply(&self, repo: &Repository) -> Result<String> {
        let mut after = self.before.clone();
        after.abandon(now());
        let message = format!("已应用经用户确认的变更\n{}", self.summary());
        repo.abandon_upgrade_review(&self.node, &self.before, &after, &message)?;
        Ok(message)
    }
}

impl Review {
    /// The operator's exit. The original baseline, the progress and every
    /// recorded conflict stay on the record; only the hold on this network's
    /// scheduled upgrades ends.
    pub(crate) fn abandon(&mut self, at: u64) {
        self.status = Abandoned;
        self.checked_at = at;
    }
}
