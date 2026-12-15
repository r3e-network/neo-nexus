use super::{profile::Deployment, Endpoint};
use crate::{
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    supervision::EngineState,
    supervisor::{ProcessExit, ProcessSupervisor, LAUNCH_SETTLE_WINDOW},
    watchdog::{RestartOutcome, Watchdog},
};
use anyhow::{ensure, Context, Result};
use std::{net::TcpListener, path::PathBuf, sync::MutexGuard, time::Instant};

pub(crate) fn process_id(ep: &Endpoint) -> String {
    format!("neofs:{}", ep.name)
}
pub(crate) fn logfile(state: &EngineState, ep: &Endpoint) -> PathBuf {
    state
        .data_dir
        .join("logs")
        .join(format!("neofs-{}.log", ep.name))
}

fn lock(s: &EngineState) -> MutexGuard<'_, ProcessSupervisor> {
    s.supervisor.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn endpoint(s: &EngineState, name: &str) -> Result<Endpoint> {
    s.repository
        .neofs_monitors()?
        .into_iter()
        .find(|e| e.name.eq_ignore_ascii_case(name))
        .context("请先用「添加 NeoFS 监控 名称 storage或ir 端口」登记服务。")
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Slot {
    profile: Deployment,
    retry_id: String,
    pid: Option<u32>,
}
impl Slot {
    pub(crate) fn is_running(&self) -> bool {
        self.pid.is_some()
    }
    fn status(&self) -> String {
        self.pid.map_or_else(
            || "异常退出 · 等待自动恢复".into(),
            |pid| format!("本工作台托管 · PID {pid}"),
        )
    }
}

pub(crate) fn status(state: &EngineState, ep: &Endpoint) -> String {
    lock(state)
        .neofs
        .get(&process_id(ep))
        .map(Slot::status)
        .unwrap_or_else(|| "仅监控".into())
}

fn journal(
    state: &EngineState,
    ep: &Endpoint,
    severity: EventSeverity,
    detail: &str,
) -> Option<String> {
    match state.repository.record_event(NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind: EventKind::NeoFsHealthChanged,
        severity,
        message: format!("NeoFS {} · {detail}", ep.label()),
    }) {
        Ok(_) => None,
        Err(e) => {
            log::warn!("NeoFS event unavailable: {e}");
            Some(format!(" — the journal entry could not be recorded: {e}"))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Check,
    Start,
    Stop,
    Restart,
}
#[derive(PartialEq, Eq)]
pub(crate) struct Plan {
    action: Action,
    ep: Endpoint,
    prior: Option<Slot>,
    profile: Option<Deployment>,
}

impl Plan {
    pub(crate) fn prepare(state: &EngineState, name: &str, action: Action) -> Result<Self> {
        let ep = endpoint(state, name)?;
        let prior = lock(state).neofs.get(&process_id(&ep)).cloned();
        match action {
            Action::Start => ensure!(
                prior.is_none(),
                "该服务已托管或等待恢复，请使用「重启 NeoFS 名称」。"
            ),
            Action::Stop | Action::Restart => ensure!(
                prior.is_some(),
                "该工作台没有此服务的进程句柄或恢复计划，不能控制外部服务。"
            ),
            Action::Check => {}
        }
        // A broken or removed profile must never prevent stopping our child.
        let profile = if action == Action::Stop {
            None
        } else {
            Some(Deployment::load(state, &ep)?)
        };
        Ok(Self {
            action,
            ep,
            prior,
            profile,
        })
    }
    pub(crate) fn summary(&self) -> String {
        let action = match self.action {
            Action::Check => "检查",
            Action::Start => "启动",
            Action::Stop => "停止并取消自动恢复",
            Action::Restart => "重启",
        };
        let current = self
            .prior
            .as_ref()
            .map_or_else(|| "仅监控".into(), Slot::status);
        let mut summary = format!("{action} NeoFS {} · {current}", self.ep.label());
        if let Some(p) = &self.profile {
            summary.push_str(&format!("\n{}", p.description()))
        }
        if self.action == Action::Check {
            summary.push_str("\n将运行本机程序的版本检查，存储节点还会执行 --check。");
        } else if self.ep.service == "ir" {
            summary.push_str("\nInner Ring 涉及网络管理职责。请核对钱包、授权及其他成员可用性。");
        } else {
            summary.push_str("\n操作可能影响对象读写和复制。请先检查其他副本。");
        }
        summary
    }

    pub(crate) fn apply(self, state: &EngineState) -> Result<String> {
        let result = self.execute(state);
        match result {
            Ok((severity, mut text)) => {
                if let Some(note) = journal(state, &self.ep, severity, &text) {
                    if !text.contains("journal entry could not be recorded") {
                        text.push_str(&note);
                    }
                }
                Ok(text)
            }
            Err(error) => {
                let detail = format!("操作未完成。{error}");
                match journal(state, &self.ep, EventSeverity::Warning, &detail) {
                    Some(note) => Err(anyhow::anyhow!("{error}{note}")),
                    None => Err(error),
                }
            }
        }
    }

    fn execute(&self, state: &EngineState) -> Result<(EventSeverity, String)> {
        let id = process_id(&self.ep);
        if let Some(profile) = &self.profile {
            let report = profile.verify()?;
            if self.action == Action::Check {
                return Ok((EventSeverity::Info, report));
            }
            ensure!(
                *profile == Deployment::load(state, &self.ep)?,
                "程序、服务配置或钱包在检查期间发生变化。"
            );
        }
        let mut guard = lock(state);
        ensure!(
            endpoint(state, &self.ep.name)? == self.ep
                && guard.neofs.get(&id) == self.prior.as_ref(),
            "NeoFS 状态已变化，请重新确认。"
        );
        if let Some(profile) = &self.profile {
            check_conflicts(&guard, profile)?;
        }
        let mut stop_notice = None;
        if let Some(old) = &self.prior {
            let mut severity = EventSeverity::Info;
            let text = if old.pid.is_some() {
                match guard.stop_process(&id)? {
                    Some(stopped) => {
                        severity = stopped.event_severity();
                        format!(
                            "已停止 NeoFS {} · {}",
                            self.ep.name,
                            stopped.operator_summary()
                        )
                    }
                    // The supervisor may have just reaped this generation;
                    // remove its slot before the queued exit can arm recovery.
                    None => format!("NeoFS {} 已退出，已取消自动恢复。", self.ep.name),
                }
            } else {
                format!("已取消 NeoFS {} 的自动恢复。", self.ep.name)
            };
            guard.neofs.remove(&id);
            if self.action == Action::Stop {
                return Ok((severity, text));
            }
            let mut text = text;
            if let Some(note) = journal(state, &self.ep, severity, &text) {
                text.push_str(&note);
            }
            if severity == EventSeverity::Warning {
                stop_notice = Some(text);
            }
        }
        let profile = self.profile.clone().context("缺少服务配置。")?;
        let retry_id = format!("{id}:{}", uuid::Uuid::new_v4().simple());
        let started = launch(&mut guard, state, profile, retry_id)?;
        Ok((
            EventSeverity::Info,
            match stop_notice {
                Some(text) => format!("{text}\n{started}"),
                None => started,
            },
        ))
    }
}

fn check_conflicts(guard: &ProcessSupervisor, p: &Deployment) -> Result<()> {
    ensure!(
        !guard
            .neofs
            .values()
            .any(|s| s.profile.ep.name != p.ep.name && p.conflicts(&s.profile)),
        "另一个 NeoFS 服务正在使用相同的钱包、账户、目录或端口。"
    );
    Ok(())
}

fn launch(
    guard: &mut ProcessSupervisor,
    state: &EngineState,
    p: Deployment,
    retry_id: String,
) -> Result<String> {
    let id = process_id(&p.ep);
    ensure!(!guard.is_managing(&id), "同名服务已由当前工作台启动。");
    drop(
        TcpListener::bind(("127.0.0.1", p.ep.port))
            .context("监控端口已被占用，未接管外部进程。")?,
    );
    let start = guard
        .start_process(&p.spec(), logfile(state, &p.ep))
        .context("无法启动 NeoFS 服务。")?;
    let confirmation = guard.confirm_startup(&id, LAUNCH_SETTLE_WINDOW);
    if let crate::supervisor::LaunchConfirmation::ExitedDuringStartup { exit_code, .. } =
        confirmation
    {
        anyhow::bail!(
            "NeoFS 启动期间退出（{:?}），请用「NeoFS 日志 {}」查看脱敏日志。",
            exit_code,
            p.ep.name
        );
    }
    let summary = format!(
        "已启动 NeoFS {} · PID {}。请用「NeoFS 状态」核实就绪状态。",
        p.ep.name, start.pid
    );
    guard.neofs.insert(
        id,
        Slot {
            profile: p,
            retry_id,
            pid: Some(start.pid),
        },
    );
    Ok(summary)
}

pub(super) fn log_hints(state: &EngineState, ep: &Endpoint) -> Vec<String> {
    let Ok(snap) = crate::logs::LogReader::snapshot(logfile(state, ep), 65536) else {
        return Vec::new();
    };
    let text = snap
        .lines
        .iter()
        .rev()
        .take_while(|line| !line.starts_with("== NeoNexus launch "))
        .map(|s| s.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
    let mut rows = Vec::new();
    for (patterns, hint) in [
        (
            &[
                "address already in use",
                "only one usage of each socket address",
            ][..],
            "端口绑定冲突。核对 gRPC、控制服务、指标及调试端口。",
        ),
        (
            &[
                "no space left on device",
                "not enough space on the disk",
                "disk full",
            ],
            "可用磁盘空间不足。检查分片和元数据目录的剩余空间。",
        ),
        (
            &["permission denied", "access is denied"],
            "访问权限不足。检查服务账户对配置、钱包及数据目录的权限。",
        ),
        (
            &[
                "connection refused",
                "actively refused",
                "i/o timeout",
                "could not establish neo rpc connection",
                "failed to create neo rpc client",
            ],
            "连接未建立或超时。检查链 RPC、节点地址和依赖服务的状态。",
        ),
        (
            &[
                "failed to decrypt",
                "could not decrypt",
                "invalid password",
                "incorrect password",
            ],
            "钱包解锁失败。请在本机核对账户和解锁配置，切勿在聊天中提交凭据。",
        ),
    ] {
        if patterns.iter().any(|p| text.contains(p)) {
            rows.push(format!("最近一次托管日志线索 · {hint}"));
        }
    }
    if !rows.is_empty() {
        rows.push(format!(
            "请用「NeoFS 日志 {} 30」核对时间，历史错误可能已恢复。",
            ep.name
        ));
    }
    rows
}

pub(crate) fn logs(state: &EngineState, value: &str) -> Result<String> {
    let mut args = value.splitn(3, ' ');
    let ep = endpoint(state, args.next().unwrap_or_default())?;
    let n = args
        .next()
        .unwrap_or("40")
        .parse::<usize>()
        .context("示例「NeoFS 日志 storage-a 30 error」。")?;
    ensure!((1..=200).contains(&n), "请选择 1 至 200 行。");
    let filter = args.next().unwrap_or_default().trim().to_lowercase();
    let snap = crate::logs::LogReader::snapshot(logfile(state, &ep), 65536)
        .context("暂时没有托管服务日志。")?;
    let safe = crate::redaction::redact_multiline(&snap.lines.join("\n"));
    let mut lines = safe
        .lines()
        .rev()
        .filter(|l| filter.is_empty() || l.to_lowercase().contains(&filter))
        .take(n)
        .collect::<Vec<_>>();
    lines.reverse();
    Ok(format!(
        "{} · 最近 64 KiB 内匹配 {} 行，已脱敏\n{}",
        ep.label(),
        lines.len(),
        lines.join("\n")
    ))
}

pub(crate) fn exited(state: &EngineState, watch: &mut Watchdog, exit: &ProcessExit) {
    let mut guard = lock(state);
    let Some(slot) = guard.neofs.get_mut(&exit.process_id) else {
        return;
    };
    if slot.pid != Some(exit.pid) {
        return;
    }
    slot.pid = None;
    let ep = slot.profile.ep.clone();
    if exit.exit_code == Some(0) {
        watch.clear(&slot.retry_id);
        guard.neofs.remove(&exit.process_id);
        let _ = journal(state, &ep, EventSeverity::Info, "服务已正常退出。");
        return;
    }
    let code = exit
        .exit_code
        .map_or_else(|| "信号中断".into(), |n| format!("退出码 {n}"));
    let mut reason = format!("进程 {} 异常退出（{code}）。", exit.pid);
    if let Some(hint) = log_hints(state, &ep).first() {
        reason.push_str(hint);
    }
    schedule(state, &mut guard, watch, &exit.process_id, &reason);
}

fn schedule(
    state: &EngineState,
    guard: &mut ProcessSupervisor,
    watch: &mut Watchdog,
    id: &str,
    reason: &str,
) {
    let Some(slot) = guard.neofs.get(id) else {
        return;
    };
    let ep = slot.profile.ep.clone();
    let outcome = if slot.profile.auto_restart {
        watch.record_failure(&slot.retry_id, Instant::now())
    } else {
        RestartOutcome::Disabled
    };
    let message = match outcome {
        RestartOutcome::Scheduled { attempt, delay } => {
            format!("将在 {} 秒后尝试第 {attempt} 次恢复。", delay.as_secs())
        }
        other => {
            watch.clear(&slot.retry_id);
            guard.neofs.remove(id);
            match other {
                RestartOutcome::Exhausted { attempts } => format!("已达到 {attempts} 次重试上限。"),
                _ => "未开启自动恢复。".into(),
            }
        }
    };
    let _ = journal(
        state,
        &ep,
        EventSeverity::Critical,
        &format!("{reason}{message}"),
    );
}

pub(crate) fn retry(state: &EngineState, watch: &mut Watchdog, key: &str) {
    let Some((id, _)) = key.rsplit_once(':') else {
        return;
    };
    let prior = lock(state)
        .neofs
        .get(id)
        .filter(|s| s.retry_id == key && s.pid.is_none())
        .cloned();
    let Some(slot) = prior else {
        watch.clear(key);
        return;
    };
    let ep = &slot.profile.ep;
    let verified = endpoint(state, &ep.name)
        .and_then(|current| Deployment::load(state, &current))
        .is_ok_and(|p| p == slot.profile);
    let mut guard = lock(state);
    if guard.neofs.get(id) != Some(&slot) {
        watch.clear(key);
        return;
    }
    if !verified || endpoint(state, &ep.name).as_ref().ok() != Some(ep) {
        guard.neofs.remove(id);
        watch.clear(key);
        let _ = journal(
            state,
            ep,
            EventSeverity::Critical,
            "服务、程序、配置或钱包发生变化或无法验证，已中止自动恢复。",
        );
        return;
    }
    match launch(&mut guard, state, slot.profile.clone(), key.to_owned()) {
        Ok(msg) => {
            watch.mark_restarted(key, Instant::now());
            let _ = journal(
                state,
                ep,
                EventSeverity::Warning,
                &format!("自动恢复 · {msg}"),
            );
        }
        Err(e) => schedule(state, &mut guard, watch, id, &format!("恢复失败。{e}")),
    }
}

pub(crate) fn sync_pending(state: &EngineState, watch: &mut Watchdog) {
    let mut guard = lock(state);
    guard.neofs.retain(|_, slot| {
        if slot.pid.is_none()
            && !matches!(
                watch.status(&slot.retry_id, Instant::now()),
                crate::watchdog::WatchdogStatus::Pending { .. }
            )
        {
            watch.clear(&slot.retry_id);
            let _ = journal(
                state,
                &slot.profile.ep,
                EventSeverity::Info,
                "自动恢复已关闭或超出新策略上限，取消等待中的恢复。",
            );
            return false;
        }
        true
    });
}
