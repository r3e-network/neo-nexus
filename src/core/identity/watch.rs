use super::*;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Watch {
    pub duty: Duty,
    pub fingerprint: String,
}
impl Watch {
    pub fn id(&self) -> String {
        format!("{}-{}", self.duty.slug(), self.fingerprint)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    watch: Watch,
    add: bool,
    before: Vec<Watch>,
}
impl Change {
    pub fn prepare(repo: &Repository, node: &NodeConfig, add: bool, value: &str) -> Result<Self> {
        ensure!(
            node.node_type.family() == ChainFamily::NeoN3,
            "身份关注仅适用于 N3。"
        );
        let before = repo.identity_watches(&node.id)?;
        let watch = if add {
            ensure!(before.len() < 32, "每个节点最多关注 32 项。");
            let parts = value.split_whitespace().collect::<Vec<_>>();
            ensure!(parts.len()==2 && valid_compressed_public_key(parts[1]),"请使用「关注身份 committee 压缩公钥」。只接受有效的 66 位十六进制 P-256 压缩公钥。");
            let item = Watch {
                duty: Duty::parse(parts[0])?,
                fingerprint: fingerprint(parts[1]).context("无效公钥")?,
            };
            ensure!(!before.contains(&item), "该公钥的这项职责已在关注列表中。");
            item
        } else {
            before
                .iter()
                .find(|w| w.id().eq_ignore_ascii_case(value.trim()))
                .cloned()
                .context("未找到关注编号，请先查询「身份监控」。")?
        };
        Ok(Self { watch, add, before })
    }
    pub fn summary(&self) -> String {
        format!(
            "{}身份 {}。仅监测链上成员资格，不改变节点角色或签名器。",
            if self.add { "关注" } else { "取消关注" },
            self.watch.id()
        )
    }
    pub fn apply(&self, repo: &Repository, node: &NodeConfig) -> Result<String> {
        let message = self.summary();
        repo.change_watch(
            node,
            &self.watch,
            self.add,
            &self.before,
            NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::IdentityWatchChanged,
                severity: EventSeverity::Info,
                message: message.clone(),
            },
        )?;
        Ok(format!(
            "已{message}查询「身份监控」查看记录，或用「巡检身份」立即检查。"
        ))
    }
}

pub(crate) fn status(repo: &Repository, node: &NodeConfig) -> Result<Value> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();
    status_at(repo, node, now)
}

pub(crate) fn status_at(repo: &Repository, node: &NodeConfig, now: u64) -> Result<Value> {
    ensure!(
        node.node_type.family() == ChainFamily::NeoN3,
        "身份监控仅适用于 N3。Neo X 请查询链上身份。"
    );
    let policy = repo.load_rpc_health_monitor_policy()?.normalized();
    let Snapshot {
        target,
        binding,
        source,
        witness,
        watches,
        report,
        failure,
    } = repo.identity_snapshot(node)?;
    let ids = watches.iter().map(Watch::id).collect::<Vec<_>>();
    let latest = report.as_ref().filter(|r| r.matches(&binding, &watches));
    let mut lines = vec![format!("{} · N3 身份监控", node.name)];
    if !target {
        lines.push("尚未设置关注或绑定身份。可用「关注身份 committee 压缩公钥」添加。".into());
    }
    if let Some(s) = &source {
        lines.push(s.describe());
    } else if node.rpc_port == 0 {
        lines.push("可用「设置巡检来源 节点名」指定同网 N3 节点，无需开启本机 RPC。".into());
    }
    if let Some(w) = &witness {
        lines.push(format!(
            "身份见证 {} · {}。",
            w.name,
            if w.running { "运行中" } else { "已停止" }
        ));
    }
    if latest.is_some_and(|r| r.source != source || r.witness != witness) {
        lines.push("巡检来源已变化，以下为历史记录。".into());
    }
    if !node.status.is_running() {
        lines.push("请先启动被巡检节点。".into());
    }
    if target
        && policy.enabled
        && node.status.is_running()
        && (node.rpc_port != 0 || source.is_some())
    {
        lines.push(format!(
            "后台监控运行时每 {} 秒安排巡检。",
            policy.interval_seconds
        ));
    }
    if !ids.is_empty() {
        lines.push(format!("关注编号（取消身份关注 编号）\n{}", ids.join("\n")));
    }
    let age = latest.and_then(|r| now.checked_sub(r.checked_at_unix));
    let same_process = latest
        .map(|r| r.same_process(node))
        .transpose()?
        .unwrap_or(false);
    let same_source = latest.is_some_and(|r| r.source == source);
    let same_witness = latest.is_some_and(|r| r.witness == witness);
    let readable = witness.as_ref().is_none_or(|w| w.running)
        && source.as_ref().map_or(node.rpc_port != 0, |s| s.running);
    let current = target
        && policy.enabled
        && node.status.is_running()
        && readable
        && same_process
        && same_source
        && same_witness
        && failure.is_none()
        && age.is_some_and(|n| n <= policy.interval_seconds.max(30) * 3);
    let failure_view = failure.as_ref().map(|f| {
        let mut data = f.incident();
        data["last_source_unchanged"] = json!(f.last_matches_source(source.as_ref()));
        data["witness_unchanged"] = json!(f.matches_witness(witness.as_ref()));
        data["source_unchanged"] = json!(f.matches_source(source.as_ref()));
        data["age_seconds"] = json!(data["last_at_unix"]
            .as_u64()
            .and_then(|t| now.checked_sub(t)));
        data
    });
    let mut notice = String::from("N3 身份巡检 · ");
    if witness.is_some() {
        notice.push_str("双节点核验。");
    }
    if let Some(f) = &failure {
        if !f.matches_source(source.as_ref()) || !f.matches_witness(witness.as_ref()) {
            notice.push_str("已切换来源，原来源的告警待复核。");
        }
        notice.push_str(&f.summary());
    }
    if let Some(r) = latest {
        let when = age.map_or_else(|| "时钟异常".into(), |n| format!("{n} 秒前"));
        let label = if current {
            "最近采样"
        } else {
            "历史记录，当前身份待确认"
        };
        notice.push_str(&format!("{label}（{when}）{}", r.brief()));
        if !same_process {
            notice.push_str("进程或配置已变化，等待新采样。");
        }
    } else if report.is_some() {
        notice.push_str("身份配置已变化，等待新一轮巡检。");
    } else if failure.is_none() {
        notice.push_str("尚无巡检记录。可用「巡检身份」立即检查。");
    }
    if !policy.enabled {
        notice.push_str("工作区监控已关闭。");
    }
    if !readable && failure.is_none() && target {
        notice.push_str("当前无可用的巡检来源。");
    }
    lines.push(notice.clone());
    if let Some(r) = latest {
        lines.push(r.summary());
    }
    let severity = match (
        failure.as_ref().map(Failure::severity),
        latest.map(Report::severity),
    ) {
        (Some(EventSeverity::Critical), _) | (_, Some(EventSeverity::Critical)) => {
            EventSeverity::Critical
        }
        (Some(_), _) | (_, Some(EventSeverity::Warning)) => EventSeverity::Warning,
        _ if target && !current => EventSeverity::Warning,
        _ => EventSeverity::Info,
    };
    let assessment = json!({"current":current,"severity":severity.label(),"monitor_enabled":policy.enabled,
        "age_seconds":age,"paired":witness.is_some(),"witness_unchanged":same_witness,"source_unchanged":same_source,"process_unchanged":same_process,
        "failure":failure_view,"last_sample":latest.map(Report::incident)});
    let mut failure_view = failure_view;
    if let (Some(value), Some(review)) = (
        &mut failure_view,
        failure.as_ref().and_then(|f| f.review.as_ref()),
    ) {
        value["review"] = json!(review);
        if let Some(peer) = value["review"]["peer_id"].as_str() {
            lines.push(format!(
                "上次独立复核节点 {peer}。用「对比 节点名」进一步检查区块与执行结果。"
            ));
        }
    }
    Ok(
        json!({"summary":lines.join("\n"),"watch_ids":ids,"monitor_enabled":policy.enabled,"target":target,
        "running":node.status.is_running(),"rpc_enabled":node.rpc_port!=0,"source":source,"identity_witness":witness,"age_seconds":age,"report":latest,
        "notice":notice,"current":current,"severity":severity.label(),"failure":failure_view,"assessment":assessment}),
    )
}
