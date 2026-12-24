use super::*;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Entry {
    duty: Duty,
    watch_id: Option<String>,
    required: bool,
    present: Option<bool>,
    last_confirmed: Option<bool>,
    lost: bool,
}
impl Entry {
    fn observe(
        duty: Duty,
        watch_id: Option<String>,
        required: bool,
        present: Option<bool>,
        old: Option<&Entry>,
    ) -> Self {
        let last = old.and_then(|e| e.last_confirmed);
        let lost = present != Some(true)
            && (old.is_some_and(|e| e.lost) || (present == Some(false) && last == Some(true)));
        Self {
            duty,
            watch_id,
            required,
            present,
            last_confirmed: present.or(last),
            lost,
        }
    }
    fn label(&self) -> &'static str {
        match (self.present, self.lost) {
            (None, true) => "未能复核，上次已失去资格",
            (None, false) => "未知",
            (Some(true), _) => "在列",
            (Some(false), true) => "已失去资格",
            (Some(false), false) => "未在列",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Report {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<crate::core::inspection::Source>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub witness: Option<crate::core::inspection::Source>,
    #[serde(default)]
    process_stamp: String,
    pub node_id: String,
    pub revision: u64,
    pub checked_at_unix: u64,
    pub binding: String,
    bound_tag: Option<String>,
    pub(super) network_id: u64,
    pub(super) genesis: String,
    height: u64,
    pub(super) block_hash: String,
    #[serde(default)]
    state_root_verified: bool,
    configured_role: Option<String>,
    entries: Vec<Entry>,
}
impl Report {
    pub fn height(&self) -> u64 {
        self.height
    }

    pub fn same_process(&self, node: &NodeConfig) -> Result<bool> {
        Ok(self.process_stamp == crate::core::inspection::Source::stamp(node)?)
    }

    pub(super) fn check_network(&self, magic: u64, genesis: &str) -> Result<()> {
        crate::core::chain_comparison::require_chain(
            self.genesis == genesis && self.network_id == magic,
            "链身份变化，保留既有巡检记录。",
        )
    }

    pub(super) fn check_anchor(
        &self,
        height: u64,
        head: &str,
        block: &dyn Fn(u64) -> Option<String>,
    ) -> Result<()> {
        if height < self.height {
            return Err(anyhow::Error::msg(Reason::Behind));
        }
        let hash = if height == self.height {
            head.to_owned()
        } else {
            block(self.height).ok_or_else(|| anyhow::Error::msg(Reason::AnchorUnavailable))?
        };
        if hash != self.block_hash {
            return Err(anyhow::Error::msg(history::Conflict(hash)));
        }
        Ok(())
    }

    pub fn forget(&mut self, w: &Watch) {
        let id = w.id();
        self.entries.retain(|e| e.watch_id.as_ref() != Some(&id));
        self.revision += 1;
    }
    pub fn matches(&self, binding: &str, watches: &[Watch]) -> bool {
        self.binding == binding
            && self
                .entries
                .iter()
                .filter_map(|e| e.watch_id.as_ref().cloned())
                .eq(watches.iter().map(Watch::id))
    }
    pub fn severity(&self) -> EventSeverity {
        if self.entries.iter().any(|e| e.lost) {
            EventSeverity::Critical
        } else if self
            .entries
            .iter()
            .any(|e| e.present.is_none() || e.required && e.present != Some(true))
        {
            EventSeverity::Warning
        } else {
            EventSeverity::Info
        }
    }
    pub(super) fn brief(&self) -> String {
        let lost = self.entries.iter().filter(|e| e.lost).count();
        let missing = self
            .entries
            .iter()
            .filter(|e| e.required && e.present == Some(false) && !e.lost)
            .count();
        let unknown = self.entries.iter().filter(|e| e.present.is_none()).count();
        let mut text = format!("高度 {}，检查 {} 项。", self.height, self.entries.len());
        if lost > 0 {
            text.push_str(&format!("{lost} 项已失去资格。"));
        }
        if missing > 0 {
            text.push_str(&format!("{missing} 项预期身份未在列。"));
        }
        if unknown > 0 {
            text.push_str(&format!("{unknown} 项无法确认。"));
        }
        if lost + missing > 0 {
            text.push_str("请复核网络、选举或角色授权，重启不能恢复链上资格。");
        }
        if unknown > 0 {
            text.push_str("请检查 RPC、合约响应和公钥可用性。");
        }
        text
    }
    pub fn summary(&self) -> String {
        let mut out = format!(
            "身份巡检 · 网络 {} · 高度 {}。",
            self.network_id, self.height
        );
        if let Some(s) = &self.source {
            out.push_str(&format!(" 采样来源 {}。", s.name));
        }
        if let Some(s) = &self.witness {
            out.push_str(&format!(" 双节点身份核验通过，见证 {}。", s.name));
            out.push_str(if self.state_root_verified {
                "两端状态根一致。"
            } else {
                "状态根证据不足，仅确认区块和名单一致。"
            });
        }
        if self.entries.is_empty() {
            out.push_str("尚无待核对的身份。");
        }
        for e in &self.entries {
            let id = e
                .watch_id
                .as_ref()
                .map(|id| {
                    format!(
                        "关注 {}",
                        id.rsplit('-')
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(16)
                            .collect::<String>()
                    )
                })
                .unwrap_or_else(|| "绑定".into());
            out.push_str(&format!(
                "\n{id} {}{} · {}",
                e.duty.slug(),
                if e.required { "（预期）" } else { "" },
                e.label()
            ));
        }
        if self
            .entries
            .iter()
            .any(|e| e.lost || e.required && e.present == Some(false))
        {
            out.push_str(
                "\n请复核网络、节点同步进度、选举或角色授权及绑定公钥。重启不能恢复链上资格。",
            );
        }
        if self.entries.iter().any(|e| e.present.is_none()) {
            out.push_str(
                "\n部分证据不可用，请检查 RPC、合约响应和公钥可用性。未知不代表资格已被撤销。",
            );
        }
        out
    }
    pub fn incident(&self) -> Value {
        json!({"height":self.height,"checked_at_unix":self.checked_at_unix,"severity":self.severity().to_string(),
          "independent_source":self.source.is_some(),"paired":self.witness.is_some(),"state_root_verified":self.state_root_verified,
          "duties":Duty::ALL.into_iter().filter_map(|d|{
              let items=self.entries.iter().filter(|e|e.duty==d).collect::<Vec<_>>();
              (!items.is_empty()).then(||json!({"duty":d.slug(),"total":items.len(),
                "present":items.iter().filter(|e|e.present==Some(true)).count(),
                "missing_required":items.iter().filter(|e|e.required && e.present==Some(false)).count(),
                "unknown":items.iter().filter(|e|e.present.is_none()).count(),
                "lost":items.iter().filter(|e|e.lost).count()}))
          }).collect::<Vec<_>>()})
    }
}

pub(crate) fn run(
    repo: &Repository,
    registry: &SignerRegistry,
    node: &NodeConfig,
    manual: bool,
) -> Result<(Check, bool)> {
    ensure!(
        node.node_type.family() == ChainFamily::NeoN3,
        "身份巡检仅适用于 N3。"
    );
    ensure!(node.status.is_running(), "请先启动被巡检节点。");
    let before = repo.identity_snapshot(node)?;
    ensure!(
        before.target,
        "尚无待核对的身份。请先添加身份关注，或查询「链上身份」。"
    );
    let mut observed = None;
    let (result, changed) = match collect(
        Inspection { repo, active: None },
        registry,
        node,
        &before,
        true,
        &mut observed,
    ) {
        Ok(data) => {
            let (r, changed) = evaluate(node, &before, data)?;
            (
                Check::Sample(Box::new(r)),
                changed || before.failure.is_some(),
            )
        }
        Err(error) => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            let (mut f, mut changed) = Failure::observe(&before, &error, now, observed);
            if let Some(conflict) = error.downcast_ref::<history::Conflict>() {
                changed |= f.review_history(repo, node, &before, conflict, now, manual)?;
            }
            (Check::Failed(f), changed)
        }
    };
    let recovered = before.failure.is_some() && result.report().is_some();
    let audit = (changed && (before.report.is_some() || recovered || result.needs_attention())
        || manual && result.report().is_some())
    .then(|| NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::IdentityStatusChanged,
        severity: if changed {
            result.severity()
        } else {
            EventSeverity::Info
        },
        message: if recovered
            && before.witness.is_none()
            && before
                .failure
                .as_ref()
                .is_some_and(|f| !f.matches_witness(None))
        {
            format!(
                "已解除身份见证。本次单节点采样无法证明此前双节点核验的问题已解决。{}",
                result.summary()
            )
        } else if recovered {
            format!("身份采样恢复。{}", result.summary())
        } else {
            result.summary()
        },
    });
    repo.save_identity_check(node, &before, &result, audit)?;
    Ok((result, changed))
}

fn evaluate(node: &NodeConfig, before: &Snapshot, data: Evidence) -> Result<(Report, bool)> {
    let binding = before.binding.clone();
    let watches = &before.watches;
    let old = before.report.as_ref();
    ensure!(
        data.bound_expected || !watches.is_empty(),
        "巡检对象已变更。"
    );
    let sample = data.observation.context("缺少 N3 链上身份数据。")?;
    let prior_bound = old.filter(|r| r.binding == binding);
    let bound_tag = data
        .bound
        .clone()
        .or_else(|| prior_bound.and_then(|r| r.bound_tag.clone()));
    let mut entries = Vec::new();
    let mut push = |duty: Duty,
                    watch_id: Option<String>,
                    required: bool,
                    key: Option<&String>,
                    prior: Option<&Report>| {
        let present = sample
            .members
            .get(&duty)
            .zip(key)
            .map(|(list, key)| list.contains(key));
        let last = prior.and_then(|r| {
            r.entries
                .iter()
                .find(|e| e.duty == duty && e.watch_id == watch_id)
        });
        entries.push(Entry::observe(duty, watch_id, required, present, last));
    };
    if data.bound_expected {
        for d in Duty::ALL {
            let required = data.role.is_some_and(|role| role.slug() == d.slug());
            if required || bound_tag.is_some() {
                push(
                    d,
                    None,
                    required,
                    data.bound.as_ref(),
                    prior_bound.filter(|r| r.bound_tag == bound_tag),
                );
            }
        }
    }
    for w in watches {
        push(w.duty, Some(w.id()), true, Some(&w.fingerprint), old);
    }
    let changed = old.is_none_or(|o| {
        o.entries != entries
            || o.binding != binding
            || o.bound_tag != bound_tag
            || o.source != data.source
            || o.witness != before.witness
            || o.state_root_verified != sample.state_root.is_some()
    });
    let report = Report {
        source: data.source,
        witness: before.witness.clone(),
        process_stamp: crate::core::inspection::Source::stamp(node)?,
        node_id: node.id.clone(),
        revision: old
            .map_or(0, |o| o.revision)
            .checked_add(1)
            .context("Identity revision overflow")?,
        checked_at_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs(),
        binding,
        bound_tag,
        network_id: data.magic,
        genesis: data.genesis,
        height: sample.height,
        block_hash: sample.hash,
        state_root_verified: sample.state_root.is_some(),
        configured_role: data.role.map(|r| r.slug().to_owned()),
        entries,
    };
    Ok((report, changed))
}

#[cfg(test)]
#[path = "../../../tests/unit/core/identity.rs"]
mod tests;
