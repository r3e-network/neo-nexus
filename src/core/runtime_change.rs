//! A reversible binding is a change of executable, never a database restore.
//! Never use an old path from a log as authority to execute an unregistered file.
use crate::{
    repository::Repository,
    roles::{node_launch_support, NodeRole},
    runtime::{RuntimeInstallation, RuntimePackageManager, RuntimePlatform},
    types::NodeConfig,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cmp::Ordering;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    pub package_id: String,
    version: String,
    sha256: String,
    bytes: u64,
    signature_verified: bool,
    path_digest: String,
}

impl Stamp {
    fn of(p: &RuntimeInstallation) -> Self {
        Self {
            package_id: p.package_id.clone(),
            version: p.version.clone(),
            sha256: p.sha256.clone(),
            bytes: p.bytes,
            signature_verified: p.signature_verified,
            path_digest: crate::snapshots::sha256_bytes(
                p.binary_path.as_os_str().as_encoded_bytes(),
            ),
        }
    }
    fn find<'a>(
        &self,
        node: &NodeConfig,
        list: &'a [RuntimeInstallation],
    ) -> Option<&'a RuntimeInstallation> {
        list.iter()
            .find(|p| eligible(node, p) && *self == Self::of(p))
    }
    fn view(&self) -> Value {
        json!({"package_id":self.package_id,"version":self.version,"sha256":self.sha256,"bytes":self.bytes,"signature_verified":self.signature_verified})
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    client: String,
    network: String,
    pub from_version: String,
    before: Option<Stamp>,
    after: Stamp,
    at: u64,
    pub operation: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub sequence: i64,
    pub current: bool,
    pub record: Record,
}

fn eligible(n: &NodeConfig, p: &RuntimeInstallation) -> bool {
    n.node_type == p.node_type && p.platform == RuntimePlatform::current()
}

fn current(
    n: &NodeConfig,
    packages: &[RuntimeInstallation],
    head: Option<&Entry>,
) -> Option<Stamp> {
    let mut matches = packages.iter().filter(|p| {
        eligible(n, p) && n.binary_path == p.binary_path && n.runtime_version == p.version
    });
    if let Some(entry) = head.filter(|e| e.current) {
        return matches
            .find(|p| Stamp::of(p) == entry.record.after)
            .map(Stamp::of);
    }
    let first = matches.next()?;
    matches.next().is_none().then(|| Stamp::of(first))
}

/// Whether this node's next launch would be refused once `package_id` is no
/// longer a registered installation.
///
/// This is `verify_binding` asked in advance: a node whose current version
/// switch points at the package can no longer resolve that switch to a
/// registered runtime, and the launch check cancels the start. Removing a
/// record therefore does more than stop a node reading as registered — it can
/// leave a stopped node unable to start until the release is installed again.
pub(crate) fn start_would_be_refused_without(
    repo: &Repository,
    node: &NodeConfig,
    package_id: &str,
) -> Result<bool> {
    let entries = repo.runtime_changes(&node.id)?;
    let Some(head) = entries.first().filter(|e| e.current) else {
        return Ok(false);
    };
    let packages: Vec<_> = repo
        .list_runtime_installations()?
        .into_iter()
        .filter(|p| p.package_id != package_id)
        .collect();
    Ok(current(node, &packages, Some(head)).as_ref() != Some(&head.record.after))
}

/// A detached history or an installation that no longer matches the observed
/// change cannot authorize release of an upgrade hold.
pub(crate) fn registered_revision(repo: &Repository, node: &NodeConfig) -> Result<Option<i64>> {
    let entries = repo.runtime_changes(&node.id)?;
    let Some(head) = entries.first().filter(|r| r.current) else {
        return Ok(None);
    };
    Ok(current(node, &repo.list_runtime_installations()?, Some(head)).map(|_| head.sequence))
}

fn rollback_target<'a>(
    node: &NodeConfig,
    entries: &[Entry],
    packages: &'a [RuntimeInstallation],
) -> Result<&'a RuntimeInstallation> {
    let head = entries.first().context("没有可撤销的版本切换记录。")?;
    ensure!(
        head.current
            && head.record.client == node.node_type.to_string()
            && head.record.network == node.network.to_string()
            && current(node, packages, Some(head)).as_ref() == Some(&head.record.after),
        "节点或当前安装记录已变化，无法直接撤销。请在「版本列表」选择可信运行包。"
    );
    let old = head
        .record
        .before
        .as_ref()
        .context("上一次切换前没有唯一匹配的本机安装记录，无法自动选择原包。")?;
    old.find(node, packages)
        .context("原安装包登记已变化或缺失，请核对「版本历史」中的包 ID 和 SHA-256。")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct Pin {
    pub reason: String,
    pub at_unix: u64,
    #[serde(skip)]
    pub revision: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PinChange {
    pub node: NodeConfig,
    pub previous: Option<Pin>,
    pub revision: Option<i64>,
    pub policy: crate::runtime::RuntimeUpgradePolicy,
}

impl PinChange {
    pub fn prepare(repo: &Repository, node: &NodeConfig, pin: bool) -> Result<Self> {
        let previous = repo.runtime_pin(&node.id)?;
        ensure!(
            previous.is_some() != pin,
            "当前已处于所选状态，请查看「版本历史」。"
        );
        Ok(Self {
            node: node.clone(),
            previous,
            revision: repo.runtime_changes(&node.id)?.first().map(|e| e.sequence),
            policy: repo.load_runtime_upgrade_policy()?,
        })
    }
    pub fn summary(&self) -> String {
        let effect = if self.previous.is_none() {
            "锁定版本，定时升级会跳过此节点。仍可手动换包。"
        } else if self.policy.enabled {
            "解除版本锁定。工作区定时升级已启用，下一批可能更换运行包并重启此节点。"
        } else {
            "解除版本锁定。工作区定时升级当前未启用。"
        };
        format!(
            "{} · {} {}\n{effect}本次不改变进程状态。",
            self.node.name, self.node.node_type, self.node.runtime_version
        )
    }
    pub fn apply(&self, repo: &Repository) -> Result<Value> {
        repo.commit_runtime_pin(self)?;
        Ok(json!({"pinned":self.previous.is_none(),"summary":self.summary()}))
    }
}

/// This node's runtime change history.
///
/// `confined` is passed through to the acceptance report, which otherwise
/// names the peer holding this node's scheduled upgrade back.
pub(crate) fn history(repo: &Repository, node: &NodeConfig, confined: bool) -> Result<Value> {
    let entries = repo.runtime_changes(&node.id)?;
    let packages = repo.list_runtime_installations()?;
    let active = current(node, &packages, entries.first());
    let rollback = rollback_target(node, &entries, &packages);
    // The installed packages this node can actually be switched to. Without
    // this list an agent can see that a switch exists but has no package id to
    // name, so its only reachable plan is the rollback candidate.
    let mut listed = Vec::new();
    let compatible: Vec<Value> = packages
        .iter()
        .filter(|package| {
            eligible(node, package)
                && crate::config::check_public_runtime(
                    node.node_type,
                    node.network,
                    &package.version,
                )
                .is_ok()
        })
        .map(|package| {
            listed.push(format!("{}（{}）", package.package_id, package.version));
            json!({
                "package_id": package.package_id,
                "label": package.label,
                "version": package.version,
                "sha256": package.sha256,
                "bytes": package.bytes,
                "signature_verified": package.signature_verified,
                "installed_at_unix": package.installed_at_unix,
                "currently_bound": node.binary_path == package.binary_path
                    && node.runtime_version == package.version,
            })
        })
        .collect();
    let mut lines = vec![format!(
        "{} · {} {} · {} · {}",
        node.name, node.node_type, node.runtime_version, node.network, node.status
    )];
    if listed.is_empty() {
        lines.push("没有适用于此节点客户端和平台的已登记安装包。".into());
    } else {
        lines.push(format!(
            "适用于此节点客户端和平台的已登记安装包 {} 个：{}。",
            listed.len(),
            listed.join("、")
        ));
    }
    if let Some(p) = &active {
        lines.push(format!("当前登记 {} · SHA-256 {}", p.package_id, p.sha256));
    } else {
        lines.push("当前运行包没有匹配的本机登记，请检查版本列表和文件来源。".into());
    }
    let pin = repo.runtime_pin(&node.id)?;
    let scheduled = repo.load_runtime_upgrade_policy()?.enabled;
    lines.push(if let Some(p) = &pin {
        let reason = match p.reason.as_str() {
            "rollback" => "版本回退",
            "downgrade" => "手动降级",
            "recovery" => "升级失败恢复",
            _ => "手动锁定",
        };
        format!("已锁定版本（{reason}），定时升级跳过此节点。可用「解除版本锁定」恢复参与。")
    } else if scheduled {
        "未锁定版本，工作区定时升级已启用。".into()
    } else {
        "未锁定版本，工作区定时升级未启用。".into()
    });
    let acceptance = crate::core::chain_comparison::upgrade::report(repo, node, confined)?;
    if acceptance["review"].is_object() || acceptance["network_hold"].is_object() {
        lines.push(
            acceptance["summary"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        );
    }
    let candidate = match rollback {
        Ok(p) => {
            lines.push(format!(
                "最近一次切换前为 {}（{}）。使用「预览版本回退」核对原包文件、角色和网络。",
                p.version, p.package_id
            ));
            Some(Stamp::of(p).view())
        }
        Err(e) => {
            lines.push(e.to_string());
            None
        }
    };
    let mut rows = vec![];
    for e in &entries {
        let r = &e.record;
        let label = match r.operation.as_str() {
            "rollback" => "回退",
            "scheduled" => "定时升级",
            "recovery" => "失败恢复",
            _ => "切换",
        };
        let before = r
            .before
            .as_ref()
            .map_or("未登记", |v| v.package_id.as_str());
        lines.push(format!(
            "#{} · {} · {} {} · {}（{}） → {}（{}）\nSHA-256 {}",
            e.sequence,
            label,
            r.client,
            r.network,
            r.from_version,
            before,
            r.after.version,
            r.after.package_id,
            r.after.sha256
        ));
        rows.push(
            json!({"sequence":e.sequence,"current":e.current,"operation":r.operation,
            "at_unix":r.at,"client":r.client,"network":r.network,"from_version":r.from_version,
            "before":r.before.as_ref().map(Stamp::view),"after":r.after.view()}),
        );
    }
    Ok(
        json!({"review":acceptance["review"],"network_hold":acceptance["network_hold"],"pin":pin,"scheduled_upgrades_enabled":scheduled,"version":node.runtime_version,"current":active.as_ref().map(Stamp::view),"rollback_candidate":candidate,"compatible_installations":compatible,"changes":rows,"summary":lines.join("\n")}),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub node: NodeConfig,
    pub target: RuntimeInstallation,
    previous: Option<Stamp>,
    pin: Option<Pin>,
    pub revision: Option<i64>,
    role: Option<NodeRole>,
    pub operation: &'static str,
    routes: usize,
    plugins: usize,
    dependents: usize,
}

impl Plan {
    pub fn prepare(repo: &Repository, node: &NodeConfig, selector: Option<&str>) -> Result<Self> {
        let list = repo.list_runtime_installations()?;
        let entries = repo.runtime_changes(&node.id)?;
        let (target, operation) = if let Some(id) = selector {
            let id = id.trim();
            ensure!(!id.is_empty(), "请指定已安装版本或安装包 ID。");
            let mut found = list
                .iter()
                .filter(|p| eligible(node, p) && (p.package_id == id || p.version == id));
            let package = found
                .next()
                .context("未找到适用于当前客户端和平台的安装包。请核对「版本列表」。")?;
            ensure!(
                found.next().is_none(),
                "有多个匹配版本，请用「版本列表」确认唯一包 ID。"
            );
            (package, "switch")
        } else {
            (rollback_target(node, &entries, &list)?, "rollback")
        };
        Self::build(repo, node, target, operation, &list, &entries)
    }
    pub fn selected(
        repo: &Repository,
        node: &NodeConfig,
        package: &RuntimeInstallation,
    ) -> Result<Self> {
        Self::for_operation(repo, node, package, "switch")
    }
    pub fn for_operation(
        repo: &Repository,
        node: &NodeConfig,
        package: &RuntimeInstallation,
        operation: &'static str,
    ) -> Result<Self> {
        let list = repo.list_runtime_installations()?;
        let entries = repo.runtime_changes(&node.id)?;
        if operation == "rollback" || operation == "recovery" {
            ensure!(
                rollback_target(node, &entries, &list)? == package,
                "回退目标已变化，请重新确认。"
            );
        }
        Self::build(repo, node, package, operation, &list, &entries)
    }
    fn build(
        repo: &Repository,
        node: &NodeConfig,
        package: &RuntimeInstallation,
        operation: &'static str,
        list: &[RuntimeInstallation],
        entries: &[Entry],
    ) -> Result<Self> {
        ensure!(
            eligible(node, package) && list.contains(package),
            "请选择本机已登记的同客户端运行包。"
        );
        // The path and version alone cannot say whether this node already runs
        // the selected package. A reinstall puts a different file at the same
        // path, so the stamp the version history points at stops matching any
        // registered package: the node can then neither start nor be rebound.
        // Binding it again to the package that is registered now is the repair,
        // so only an exact stamp match is refused. Automatic operations keep the
        // old rule, because nothing may re-bind a node to its own slot by itself.
        let same_slot =
            node.binary_path == package.binary_path && node.runtime_version == package.version;
        let previous = current(node, list, entries.first());
        ensure!(
            previous.as_ref() != Some(&Stamp::of(package)) && !(same_slot && operation != "switch"),
            "已使用所选版本。"
        );
        crate::config::check_public_runtime(node.node_type, node.network, &package.version)?;
        let pin = repo.runtime_pin(&node.id)?;
        ensure!(
            operation != "scheduled" || pin.is_none(),
            "节点已锁定版本。"
        );
        let role = repo.load_node_role(&node.id)?;
        if let Some(role) = role.filter(|r| r.requires_signer()) {
            let mut next = node.clone();
            next.runtime_version.clone_from(&package.version);
            next.binary_path.clone_from(&package.binary_path);
            if let Some(reason) = node_launch_support(&next, role).reason() {
                anyhow::bail!("{reason}")
            }
        }
        let routes = repo
            .read_routes()?
            .iter()
            .filter(|r| {
                r.node_id == node.id
                    || r.guard.as_ref().is_some_and(|g| {
                        g.witness_id == node.id || g.standby_id.as_ref() == Some(&node.id)
                    })
            })
            .count();
        Ok(Self {
            node: node.clone(),
            target: package.clone(),
            operation,
            role,
            routes,
            plugins: repo
                .list_plugin_states(&node.id)?
                .iter()
                .filter(|p| p.enabled)
                .count(),
            dependents: repo.inspection_dependents(&node.id)?.len(),
            previous,
            pin,
            revision: entries.first().map(|e| e.sequence),
        })
    }
    pub fn auto_pin(&self) -> bool {
        matches!(self.operation, "rollback" | "recovery")
            || (self.operation == "switch"
                && crate::runtime::compare_versions(
                    &self.target.version,
                    &self.node.runtime_version,
                ) == Ordering::Less)
    }
    pub fn after_stop(&self, stopped: &NodeConfig) -> Result<Self> {
        ensure!(
            stopped.status.is_stopped() && stopped.pid.is_none(),
            "节点未完全停止。"
        );
        let mut expected = self.node.clone();
        expected.status = stopped.status;
        expected.pid = None;
        ensure!(expected == *stopped, "节点在停机时发生变化，取消升级。");
        Ok(Self {
            node: stopped.clone(),
            ..self.clone()
        })
    }
    pub fn prior_package<'a>(
        &self,
        list: &'a [RuntimeInstallation],
    ) -> Option<&'a RuntimeInstallation> {
        self.previous.as_ref()?.find(&self.node, list)
    }
    pub fn record(&self, at: u64) -> Record {
        Record {
            client: self.node.node_type.to_string(),
            network: self.node.network.to_string(),
            from_version: self.node.runtime_version.clone(),
            before: self.previous.clone(),
            after: Stamp::of(&self.target),
            operation: self.operation.into(),
            at,
        }
    }
    pub fn summary(&self) -> String {
        let p = &self.target;
        let direction = if self.operation == "rollback" {
            "撤销最近一次版本切换"
        } else {
            match crate::runtime::compare_versions(&p.version, &self.node.runtime_version) {
                Ordering::Less => "切换到较早版本",
                Ordering::Equal => "切换同版本运行包",
                Ordering::Greater => "切换版本",
            }
        };
        let mut text=format!("{direction} · {} · {} {} → {} · {}\n安装包 {} · {}\nSHA-256 {}\n职责 {} · 启用插件 {} 个 · 关联路由 {} 条 · 依赖巡检 {} 个。",
            self.node.name,self.node.node_type,self.node.runtime_version,p.version,self.node.network,
            p.package_id,if p.signature_verified{"登记时已验签"}else{"未验签，请核实来源"},p.sha256,
            self.role.map_or("普通节点",|r|r.label()),self.plugins,self.routes,self.dependents);
        if self.node.status.is_active() || self.node.pid.is_some() {
            text.push_str("\n当前进程尚未退出。实际切换前请先停止节点。");
        }
        if self.previous.is_none() {
            text.push_str("\n当前包没有唯一匹配的安装登记，切换后无法自动选择该包回退。");
        }
        if self.node.binary_path == p.binary_path && self.node.runtime_version == p.version {
            text.push_str("\n节点仍指向同一路径和版本，但版本历史登记的安装包已不存在；本次按所选安装包重新登记，节点才能再次启动。");
        }
        if self.pin.is_some() || self.auto_pin() {
            text.push_str("\n切换后锁定版本，定时升级将跳过此节点。可用「解除版本锁定」恢复参与。");
        }
        text.push_str("\n仅更换运行包，保留参数、数据、插件和身份，节点保持停止。不会还原数据库。启动前请确认存储格式和插件兼容性。");
        text
    }
    pub fn preview(&self) -> Result<Value> {
        RuntimePackageManager::verify_installation(&self.target)?;
        Ok(
            json!({"pinned_after":self.pin.is_some()||self.auto_pin(),"operation":self.operation,"node_id":self.node.id,"from_version":self.node.runtime_version,
            "target":Stamp::of(&self.target).view(),"digest_matches":true,
            "requires_stop":self.node.status.is_active()||self.node.pid.is_some(),"prior_registered":self.previous.is_some(),
            "routes":self.routes,"plugins":self.plugins,"inspection_dependents":self.dependents,
            "summary":format!("{}\n目标文件大小及 SHA-256 与本机登记相符。",self.summary())}),
        )
    }
    pub fn apply(&self, repo: &Repository) -> Result<Value> {
        self.apply_checked(repo, || Ok(()), None)
    }
    pub fn apply_checked(
        &self,
        repo: &Repository,
        authorize: impl FnOnce() -> Result<()>,
        baseline: Option<&crate::core::chain_comparison::upgrade::Baseline>,
    ) -> Result<Value> {
        ensure!(
            !self.node.status.is_active() && self.node.pid.is_none(),
            "请先停止节点并确认进程已退出。"
        );
        RuntimePackageManager::verify_installation(&self.target)?;
        let sequence = repo.commit_runtime_change(self, authorize, baseline)?;
        Ok(
            json!({"pinned":self.pin.is_some()||self.auto_pin(),"sequence":sequence,"version":self.target.version,"package_id":self.target.package_id,"running":false,"summary":self.summary()}),
        )
    }
}
/// A version switch and a later launch can be separated by days. Re-read
/// the active change under the launch lease, before disrupting a live node.
/// A manually configured path with no managed change keeps its normal checks.
pub(crate) fn verify_binding(
    repo: &Repository,
    node: &NodeConfig,
    program: &std::path::Path,
) -> Result<()> {
    let entries = repo.runtime_changes(&node.id)?;
    let Some(head) = entries.first().filter(|e| e.current) else {
        return Ok(());
    };
    let packages = repo.list_runtime_installations()?;
    let stamp = &head.record.after;
    ensure!(
        program == node.binary_path && current(node, &packages, Some(head)).as_ref() == Some(stamp),
        "运行包登记与版本历史不符，已取消启动。请核对安装包来源与摘要。"
    );
    let package = stamp.find(node, &packages).context("请检查运行包登记。")?;
    RuntimePackageManager::verify_installation(package).context(
        "运行包文件未通过 SHA-256 与大小校验，已取消启动。请检查版本历史并重新安装可信文件。",
    )
}

/// Node-scoped agents get the outcome and age, never the installation path,
/// physical package identity, or other nodes' upgrade schedules.
pub(crate) fn diagnosis(
    repo: &Repository,
    node: &NodeConfig,
    now: u64,
    actions: &mut Vec<String>,
) -> Result<Value> {
    let pin = repo.runtime_pin(&node.id)?;
    let review = repo.upgrade_review(&node.id)?;
    if let Some(r) = &review {
        actions.push(r.summary());
    }
    let acceptance = review.map(|r| r.brief());
    if pin.is_some() {
        actions.push("该节点已锁定版本，定时升级会跳过它。请在「版本历史」核对锁定原因。".into());
    }
    let entries = repo.runtime_changes(&node.id)?;
    let Some(head) = entries.first().filter(|e| e.current) else {
        return Ok(json!({"upgrade_review":acceptance,"tracked":false,"pinned":pin.is_some()}));
    };
    let registered = current(node, &repo.list_runtime_installations()?, Some(head)).is_some();
    if !registered {
        actions.push(
            "当前运行包登记与最近换包记录不符。先核对「版本历史」和安装来源，修复前请勿重启。"
                .into(),
        );
    } else if head.record.operation == "recovery" {
        actions.push(
            "上一次定时升级未能启动新程序，已恢复旧包绑定。请检查升级事件、进程状态和区块进度。"
                .into(),
        );
    } else if node.status == crate::types::NodeStatus::Error {
        actions.push(
            "节点发生错误。请对照最近换包时间、日志及数据库格式，使用「预览版本回退」检查原包。"
                .into(),
        );
    }
    Ok(
        json!({"upgrade_review":acceptance,"tracked":true,"pinned":pin.is_some(),"registration_matches":registered,
        "last_operation":head.record.operation,"age_seconds":now.saturating_sub(head.record.at)}),
    )
}

/// Whether this node is already registered to exactly this package.
///
/// The path and version are not enough to answer that: a reinstall can put a
/// different file at the same path, and the node is then bound to a package
/// that no longer exists. Only the recorded stamp says which package the
/// version history still points at.
pub(crate) fn already_bound(
    repo: &Repository,
    node: &NodeConfig,
    package: &RuntimeInstallation,
) -> Result<bool> {
    let entries = repo.runtime_changes(&node.id)?;
    let packages = repo.list_runtime_installations()?;
    Ok(current(node, &packages, entries.first()).as_ref() == Some(&Stamp::of(package)))
}

#[cfg(test)]
#[path = "../../tests/unit/core/runtime_change.rs"]
mod tests;
