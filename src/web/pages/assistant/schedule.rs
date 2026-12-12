//! Scheduling is workspace-wide. The model may only propose the ID of an
//! existing signed catalogue. Never accept a new source or signing key here.
use super::intent::{Action, Intent};
use crate::{
    repository::Repository,
    runtime::{
        validate_runtime_upgrade_policy, RuntimeCatalogProfile as Profile,
        RuntimeUpgradePolicy as Policy,
    },
    web::time::{now_unix, utc_label},
};
use anyhow::{ensure, Context, Result};

#[derive(PartialEq, Eq)]
pub(super) struct Change {
    before: Policy,
    after: Policy,
    profile: Option<Profile>,
}

fn clock(v: &str) -> Result<u16> {
    let (h, m) = v.split_once(':').context("请使用 UTC 时分，例如 02:30。")?;
    ensure!(
        h.len() == 2 && m.len() == 2 && h.bytes().chain(m.bytes()).all(|v| v.is_ascii_digit()),
        "请使用两位小时和两位分钟。"
    );
    let (h, m) = (h.parse::<u16>()?, m.parse::<u16>()?);
    ensure!(h < 24 && m < 60, "UTC 时间超出范围。");
    Ok(h * 60 + m)
}
fn configured(p: &Profile) -> bool {
    p.enabled
        && p.signature_source
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty())
        && p.ed25519_public_key
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty())
}

fn describe(p: &Policy) -> String {
    let window = if p.maintenance_window_enabled {
        p.maintenance_window_label()
    } else {
        "全天 UTC".into()
    };
    format!(
        "{} · 目录 {} · 每 {} 分钟检查 · 每批上限 {} 个节点 · 窗口 {} · 批次间隔至少 {} 分钟 · {}",
        if p.enabled { "已启用" } else { "已暂停" },
        p.catalog_profile_id.as_deref().unwrap_or("未选择"),
        p.interval_minutes,
        p.max_nodes_per_run,
        window,
        p.wave_delay_minutes,
        if p.require_signed_catalog {
            "要求 Ed25519 目录签名"
        } else {
            "允许本地未签名目录"
        }
    )
}

impl Change {
    pub fn prepare(repo: &Repository, intent: &Intent) -> Result<Self> {
        let before = repo.load_runtime_upgrade_policy()?;
        let mut after = before.clone();
        let v = intent.value.trim();
        if intent.action == Action::PauseSchedule {
            ensure!(v.is_empty(), "暂停定时升级无需参数。");
            ensure!(before.enabled, "工作区定时升级已经暂停。");
            after.enabled = false;
            return Ok(Self {
                before,
                after,
                profile: None,
            });
        }
        let fields = v.split_whitespace().collect::<Vec<_>>();
        let [id, minutes, count, window, delay] = fields.as_slice() else {
            anyhow::bail!("示例「启用定时升级 releases 60 1 02:00-04:00 30」。依次填写已配置签名的目录 ID、检查间隔分钟、每批上限、UTC 时段或全天、批次间隔分钟。")
        };
        let profile = repo
            .list_runtime_catalog_profiles()?
            .into_iter()
            .find(|p| p.id == *id)
            .context("没有这个目录，请用「定时升级策略」查看已登记目录。")?;
        ensure!(
            configured(&profile),
            "请先在 Runtimes 启用该目录，设置签名文件和 Ed25519 公钥。"
        );
        after.enabled = true;
        after.catalog_profile_id = Some(profile.id.clone());
        after.require_signed_catalog = true;
        after.interval_minutes = minutes.parse().context("检查间隔应为分钟数。")?;
        after.max_nodes_per_run = count.parse().context("每批上限应为整数。")?;
        after.wave_delay_minutes = delay.parse().context("批次间隔应为分钟数。")?;
        after.maintenance_window_enabled = *window != "全天" && !window.eq_ignore_ascii_case("all");
        if after.maintenance_window_enabled {
            let (from, to) = window
                .split_once('-')
                .context("请使用 02:00-04:00 或「全天」。")?;
            after.maintenance_window_start_minute_utc = clock(from)?;
            after.maintenance_window_end_minute_utc = clock(to)?;
        }
        validate_runtime_upgrade_policy(&after)?;
        ensure!(before != after, "当前策略已符合要求。");
        Ok(Self {
            before,
            after,
            profile: Some(profile),
        })
    }
    pub fn summary(&self) -> String {
        let effect = if self.after.enabled {
            "达到条件后可能立即下载并切换运行包，运行中的合格节点将重启。每个网络每批最多重启一台，验收通过前暂停该网络的下一次升级。已锁定节点跳过。"
        } else {
            "停止安排后续升级。已提交的换包、恢复和验收仍会继续。"
        };
        format!(
            "工作区定时升级 · 影响所有网络和后续新增节点\n当前策略 {}\n变更后 {}\n{effect}",
            describe(&self.before),
            describe(&self.after)
        )
    }
    pub fn apply(&self, repo: &Repository) -> Result<String> {
        let message = format!("已应用经用户确认的变更\n{}", self.summary());
        repo.commit_upgrade_schedule(&self.before, &self.after, self.profile.as_ref(), &message)?;
        Ok(message)
    }
}
pub(super) fn report(repo: &Repository) -> Result<String> {
    let policy = repo.load_runtime_upgrade_policy()?;
    let profiles = repo.list_runtime_catalog_profiles()?;
    let pending = repo.pending_upgrades()?;
    let now = now_unix();
    let at = |t: Option<u64>| t.map(utc_label).unwrap_or_else(|| "暂无".into());
    let next = match policy.next_check_at(now) {
        None => "已暂停".to_owned(),
        Some(t) if t <= now => "已到检查时间".to_owned(),
        Some(t) => utc_label(t),
    };
    let mut lines=vec![format!("工作区定时升级 · {}\n上次检查 {} · 上次换包 {} · 下次最早检查 {}\n已锁定 {} 个节点 · {} 个网络等待验收",
        describe(&policy),at(policy.last_checked_at_unix),at(policy.last_applied_at_unix),next,repo.pinned_runtime_ids()?.len(),pending.len())];
    for (id, r) in pending.iter().take(10) {
        lines.push(format!("{id} · {}", r.summary()));
    }
    if policy.enabled
        && !profiles.iter().any(|p| {
            Some(&p.id) == policy.catalog_profile_id.as_ref()
                && p.enabled
                && (!policy.require_signed_catalog || configured(p))
        })
    {
        lines.push("当前目录缺失、已禁用或缺少所需签名配置。请检查 Runtimes。".into());
    }
    for p in profiles.iter().take(30) {
        lines.push(format!(
            "目录 {} · {}",
            p.id,
            if !p.enabled {
                "已禁用"
            } else if configured(p) {
                "已配置签名，执行时重新验签"
            } else {
                "未配置签名"
            }
        ));
    }
    lines.push("用「暂停定时升级」暂停整个工作区。配置示例「启用定时升级 releases 60 1 02:00-04:00 30」。时段按 UTC，最后一项为批次间隔分钟。仅跳过当前节点请用「锁定版本」。".into());
    Ok(lines.join("\n"))
}
