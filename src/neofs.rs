//! Process and metrics supervision of operator-registered NeoFS Prometheus endpoints.
//! The storage process and Inner Ring have distinct namespaces and states.
//! Metric names and status enums are from neofs-node v0.59.0 (pkg/metrics,
//! pkg/services/control and pkg/services/control/ir).
mod lifecycle;
mod profile;
use crate::{
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    repository::Repository,
};
use anyhow::{ensure, Context, Result};
pub(crate) use lifecycle::{
    exited, logfile, logs, process_id, retry, sync_pending, Action, Plan, Slot,
};
pub(crate) use profile::scrub_overrides;
use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    thread::JoinHandle,
    time::Duration,
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) struct Endpoint {
    pub name: String,
    pub service: String,
    pub port: u16,
}

impl Endpoint {
    pub fn new(name: &str, service: &str, port: u16) -> Result<Self> {
        ensure!(
            (1..=48).contains(&name.len())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
            "Use a short NeoFS monitor name containing letters, digits, - or _"
        );
        ensure!(
            matches!(service, "storage" | "ir") && port > 0,
            "Choose storage or ir and a local metrics port"
        );
        Ok(Self {
            name: name.into(),
            service: service.into(),
            port,
        })
    }
    pub fn label(&self) -> String {
        format!("{} · {} · 127.0.0.1:{}", self.name, self.service, self.port)
    }
    fn sample(&self) -> Result<Sample> {
        const MAX: u64 = 2 * 1024 * 1024;
        let reply = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(Duration::from_secs(2))
            .build()
            .get(&format!("http://127.0.0.1:{}/metrics", self.port))
            .set("Accept", "text/plain; version=0.0.4")
            .call()
            .map_err(|_| anyhow::anyhow!("NeoFS metrics unavailable"))?;
        ensure!(
            reply.status() == 200 && crate::utils::data_headers_allow_parsing(&reply),
            "Unexpected metrics response"
        );
        let mut text = String::new();
        reply
            .into_reader()
            .take(MAX + 1)
            .read_to_string(&mut text)
            .context("Unable to read the NeoFS metrics response")?;
        ensure!(text.len() <= MAX as usize, "NeoFS metrics exceed 2 MiB");
        parse(&text, self.service == "ir")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Sample {
    health: &'static str,
    epoch: u64,
    consistent: Option<bool>,
    optimal: Option<bool>,
}

fn parse(text: &str, ir: bool) -> Result<Sample> {
    let prefix = if ir {
        "neofs_ir_state_"
    } else {
        "neofs_node_state_"
    };
    let mut fields = BTreeMap::new();
    for line in text.lines() {
        let line = line.trim();
        // The exporter may omit a content type. A proxy error page with
        // gauges inside <pre> must not imply readiness. # HELP stays valid.
        ensure!(!line.starts_with('<'), "Unexpected markup in NeoFS metrics");
        let Some(field) = line.strip_prefix(prefix) else {
            continue;
        };
        let mut tokens = field.split_ascii_whitespace();
        let Some(name) = tokens.next() else {
            continue;
        };
        if !matches!(
            name,
            "epoch" | "health" | "policer_consistency_state" | "policer_optimal_placement"
        ) {
            continue;
        }
        let value = tokens
            .next()
            .context("Missing NeoFS metric value")?
            .parse::<f64>()?;
        ensure!(
            tokens.next().is_none()
                && value.is_finite()
                && value.fract() == 0.0
                && (0.0..=9007199254740991.0).contains(&value),
            "Malformed NeoFS metric"
        );
        ensure!(
            fields.insert(name, value as u64).is_none(),
            "Duplicate NeoFS metric"
        );
    }
    let health = match fields
        .get("health")
        .context("No NeoFS health gauge for this service")?
    {
        0 => "unknown",
        1 => "starting",
        2 => "ready",
        3 => "shutting down",
        4 if ir => "initializing network",
        _ => anyhow::bail!("Unknown NeoFS health code"),
    };
    let flag = |name: &str| -> Result<Option<bool>> {
        match fields.get(name) {
            None => Ok(None),
            Some(1) => Ok(Some(true)),
            Some(0) => Ok(Some(false)),
            _ => anyhow::bail!("Invalid NeoFS placement gauge"),
        }
    };
    Ok(Sample {
        health,
        epoch: *fields.get("epoch").context("No NeoFS epoch gauge")?,
        consistent: flag("policer_consistency_state")?,
        optimal: flag("policer_optimal_placement")?,
    })
}

impl Sample {
    fn detail(&self) -> String {
        let mut result = format!("{} · epoch {}", self.health, self.epoch);
        if let Some(flag) = self.consistent {
            result.push_str(if flag {
                " · synchronized"
            } else {
                " · consistency unknown or incomplete"
            });
        }
        if let Some(flag) = self.optimal {
            result.push_str(if flag {
                " · optimal placement"
            } else {
                " · placement unknown or suboptimal"
            });
        }
        result
    }
}

type Reading = (Endpoint, Result<Sample>);

fn sample_all(endpoints: Vec<Endpoint>) -> Vec<Reading> {
    let mut results = Vec::new();
    for group in endpoints.chunks(4) {
        std::thread::scope(|scope| {
            let tasks = group
                .iter()
                .map(|ep| scope.spawn(move || ep.sample()))
                .collect::<Vec<_>>();
            for (ep, task) in group.iter().zip(tasks) {
                let result = task
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("Sampling failed")));
                results.push((ep.clone(), result));
            }
        });
    }
    results
}

pub(crate) fn report(state: &crate::supervision::EngineState) -> Result<String> {
    let endpoints = state.repository.neofs_monitors()?;
    if endpoints.is_empty() {
        return Ok("尚未登记 NeoFS 服务。示例「添加 NeoFS 监控 storage-a storage 9191」。".into());
    }
    let mut rows = Vec::new();
    for (endpoint, result) in sample_all(endpoints) {
        let info = result.map_or_else(|e| format!("无法确认 · {e}"), |sample| sample.detail());
        rows.push(format!(
            "{} · {} · {} · {info}",
            endpoint.name,
            endpoint.service,
            lifecycle::status(state, &endpoint)
        ));
    }
    rows.push("健康值来自本机服务。ready 不能证明已加入网络或完成对象复制。".into());
    Ok(rows.join("\n"))
}

pub(crate) fn status_report(state: &crate::supervision::EngineState) -> Result<serde_json::Value> {
    let endpoints = state.repository.neofs_monitors()?;
    let rows = sample_all(endpoints)
        .into_iter()
        .map(|(endpoint, result)| {
            let lifecycle = lifecycle::status(state, &endpoint);
            match result {
                Ok(sample) => serde_json::json!({
                    "name": endpoint.name,
                    "service": endpoint.service,
                    "port": endpoint.port,
                    "lifecycle": lifecycle,
                    "reachable": true,
                    "health": sample.health,
                    "epoch": sample.epoch,
                    "consistent": sample.consistent,
                    "optimal": sample.optimal,
                    "error": serde_json::Value::Null,
                }),
                Err(error) => serde_json::json!({
                    "name": endpoint.name,
                    "service": endpoint.service,
                    "port": endpoint.port,
                    "lifecycle": lifecycle,
                    "reachable": false,
                    "health": "unavailable",
                    "epoch": serde_json::Value::Null,
                    "consistent": serde_json::Value::Null,
                    "optimal": serde_json::Value::Null,
                    "error": format!("{error}"),
                }),
            }
        })
        .collect::<Vec<_>>();
    Ok(serde_json::json!({
        "endpoint_count": rows.len(),
        "endpoints": rows,
        "note": "A ready value comes from the local service metrics. It does not prove network membership or object placement."
    }))
}

pub(crate) fn diagnose(state: &crate::supervision::EngineState, name: &str) -> Result<String> {
    let ep = lifecycle::endpoint(state, name)?;
    let mut rows = vec![format!(
        "{} · {} · {}",
        ep.name,
        ep.service,
        lifecycle::status(state, &ep)
    )];
    match ep.sample(){
        Ok(sample)=>{
            rows.push(format!("实时采样 · {}",sample.detail()));
            if sample.health!="ready" {
                rows.push(if sample.health=="initializing network" {
                    "IR 仍在初始化网络。检查链连接、链上授权和其他成员进度。".into()
                }else{
                    "尚未就绪。先检查启动或退出记录及链连接，避免反复重启。".into()
                });
            }
            if sample.consistent==Some(false) {
                rows.push("一致性未确认。核对当前 epoch、容器策略和复制进度，保留已有副本。".into());
            }
            if sample.optimal==Some(false) {
                rows.push("对象放置尚未达到最优或状态未确定。核对存储容量、可用节点和网络映射。".into());
            }
        }
        Err(_) => rows.push(
            "无法读取有效指标。检查 prometheus.enabled、服务类型和登记的指标端口。指标缺失不能单独证明进程故障。".into()
        ),
    }
    rows.extend(lifecycle::log_hints(state, &ep));
    Ok(rows.join("\n"))
}

#[derive(PartialEq, Eq)]
struct State {
    health: &'static str,
    consistent: Option<bool>,
    optimal: Option<bool>,
    regressed: bool,
}
#[derive(Default)]
pub(crate) struct Monitor {
    worker: Option<JoinHandle<Vec<Reading>>>,
    prior: HashMap<Endpoint, (State, u64)>,
    /// Whether the last round could not read the registered services.
    ///
    /// The read happens once per monitoring interval, so the entry saying
    /// nothing was sampled is written once per failure rather than once a
    /// wake.
    targets_read_failing: bool,
}

pub(crate) struct Incident {
    pub endpoint: Endpoint,
    pub event_id: i64,
    pub evidence: serde_json::Value,
}

impl Monitor {
    pub fn tick(&mut self, repo: &Repository, due: bool) -> Vec<Incident> {
        let mut incidents = Vec::new();
        if self.worker.as_ref().is_some_and(|t| !t.is_finished()) {
            return incidents;
        }
        if !due && self.worker.is_none() {
            return incidents;
        }
        let targets = match repo.neofs_monitors() {
            Ok(targets) => {
                if self.targets_read_failing {
                    self.targets_read_failing = false;
                    log::info!(
                        "neo-nexus: the registered NeoFS services could be read again; monitoring resumes"
                    );
                    if let Err(write_error) = repo.record_read_recovered(
                        EventKind::NeoFsMonitorsUnreadable,
                        "The registered NeoFS services could be read again, so NeoFS monitoring \
                         resumes: the panel shows readings taken after this entry.",
                    ) {
                        log::error!(
                            "neo-nexus: could not journal that the NeoFS service list is readable again: {write_error}"
                        );
                    }
                }
                targets
            }
            Err(error) => {
                // The panel keeps showing the last readings, so a round that
                // sampled nothing has to say so rather than leave them looking
                // current. This is the read the whole round hangs off, and
                // returning in silence was the same silence an unreadable
                // monitor policy had.
                if !self.targets_read_failing {
                    self.targets_read_failing = true;
                    log::warn!(
                        "neo-nexus: could not read the registered NeoFS services, skipping this round: {error}"
                    );
                    let message = crate::redaction::redact_multiline(&format!(
                        "The registered NeoFS services could not be read, so this round sampled none and recorded no NeoFS health change. The NeoFS panel keeps showing the last readings, which are no longer current. {error}"
                    ));
                    if let Err(write_error) = repo.record_event(NewRuntimeEvent {
                        node_id: None,
                        node_name: None,
                        kind: EventKind::NeoFsMonitorsUnreadable,
                        severity: EventSeverity::Warning,
                        message,
                    }) {
                        log::error!(
                            "neo-nexus: could not journal that the NeoFS service list is unreadable: {write_error}"
                        );
                    }
                }
                return incidents;
            }
        };
        self.prior.retain(|ep, _| targets.contains(ep));
        if let Some(worker) = self.worker.take() {
            if let Ok(readings) = worker.join() {
                for (ep, result) in readings {
                    if targets.contains(&ep) {
                        if let Some(change) = self.record(repo, ep, result) {
                            incidents.push(change);
                        }
                    }
                }
            }
        }
        if due && !targets.is_empty() {
            self.worker = std::thread::Builder::new()
                .name("neonexus-neofs".into())
                .spawn(move || sample_all(targets))
                .map_err(|e| log::warn!("Cannot start NeoFS monitoring: {e}"))
                .ok();
        }
        incidents
    }

    fn record(
        &mut self,
        repo: &Repository,
        ep: Endpoint,
        result: Result<Sample>,
    ) -> Option<Incident> {
        let prior = self.prior.get(&ep);
        let current = result.as_ref().ok().map(|sample| sample.epoch);
        let high = prior.map_or(0, |(_, epoch)| *epoch);
        let (state, epoch, detail, severity) = match result {
            Ok(sample) => {
                let regressed = sample.epoch < high;
                let mut detail = sample.detail();
                let severity = if regressed {
                    detail.push_str(&format!(" · below previous epoch {high}"));
                    EventSeverity::Critical
                } else if sample.health != "ready"
                    || sample.consistent == Some(false)
                    || sample.optimal == Some(false)
                {
                    EventSeverity::Warning
                } else {
                    EventSeverity::Info
                };
                (
                    State {
                        health: sample.health,
                        consistent: sample.consistent,
                        optimal: sample.optimal,
                        regressed,
                    },
                    sample.epoch.max(high),
                    detail,
                    severity,
                )
            }
            Err(_) => (
                State {
                    health: "unavailable",
                    consistent: None,
                    optimal: None,
                    regressed: false,
                },
                high,
                "Metrics unavailable or invalid. Check the local endpoint and service type.".into(),
                EventSeverity::Critical,
            ),
        };
        let mut incident = None;
        if prior.is_none_or(|(s, _)| s != &state) {
            let recorded = match repo.record_event(NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind: EventKind::NeoFsHealthChanged,
                severity,
                message: format!("NeoFS {} · {detail}", ep.label()),
            }) {
                Ok(event) => event,
                Err(e) => {
                    log::warn!("Cannot record NeoFS state change: {e}");
                    return None;
                }
            };
            if severity != EventSeverity::Info {
                incident = Some(Incident {
                    endpoint: ep.clone(),
                    event_id: recorded.id,
                    evidence: serde_json::json!({
                        "service":ep.service, "health":state.health,
                        "epoch":current, "previous_high":prior.map(|(_,n)|*n),
                        "regressed":state.regressed, "consistent":state.consistent,
                        "optimal":state.optimal
                    }),
                });
            }
        }
        self.prior.insert(ep, (state, epoch));
        incident
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        if let Some(task) = self.worker.take() {
            let _ = task.join();
        }
    }
}
#[cfg(test)]
#[path = "../tests/unit/neofs.rs"]
mod tests;
