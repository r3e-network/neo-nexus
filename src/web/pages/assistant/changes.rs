#[path = "cache_changes.rs"]
mod cache_changes;
#[path = "group.rs"]
mod group;
#[path = "impact.rs"]
mod impact;
#[path = "inspect_runtime.rs"]
mod inspect_runtime;
use group::prepare_group;
#[path = "inspection.rs"]
mod inspection;
#[path = "network.rs"]
mod network;
use super::intent::{Action::*, Intent};
use crate::{
    catalog::{PluginId, PluginState},
    core::lifecycle::LaunchAction,
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    roles::{node_launch_support, role_availability, NodeRole, RolePlan, RolePlanner},
    runtime::{RuntimeInstallation, RuntimePlatform},
    types::{NodeConfig, NodeType},
    web::{pages::labs, WebState},
};
use anyhow::{bail, ensure, Context, Result};
use network::new_node;

#[derive(PartialEq, Eq)]
struct Snapshot {
    node: NodeConfig,
    plugins: Vec<PluginState>,
    role: Option<NodeRole>,
    wallet: Option<String>,
    signer: Option<crate::signing::SignerKeyRef>,
    hold: Option<(u64, String)>,
}

#[derive(PartialEq, Eq)]
enum Operation {
    AlertPolicy(Box<super::notifications::Change>),
    Schedule(Box<super::schedule::Change>),
    LabGroup(
        u32,
        &'static str,
        Vec<Snapshot>,
        Option<Box<RuntimeInstallation>>,
    ),
    NeoFsMonitor(crate::neofs::Endpoint, bool),
    NeoFsProcess(Box<crate::neofs::Plan>),
    CreateNode(Box<(crate::types::NewNode, RuntimeInstallation)>),
    SwitchRoute(Box<RouteSelection>),
    PublishProtected(Box<crate::core::chain_comparison::ProtectedPlan>),
    RunAudit(Box<NodeConfig>),
    IdentityWatch(crate::core::identity::Change),
    InspectionSource(Box<crate::core::inspection::Change>),
    CheckIdentity(
        Vec<crate::core::identity::Watch>,
        Option<Box<crate::core::inspection::Source>>,
        Option<Box<crate::core::inspection::Source>>,
    ),
    Backfill(Box<crate::core::block_cache::backfill::Plan>),
    RunCacheReview(u32),
    CacheWitness(Box<crate::core::block_cache::admission::Change>),
    CacheBlocks(
        u32,
        Option<crate::core::block_cache::Tip>,
        Option<Box<crate::core::block_cache::admission::Witness>>,
    ),
    FollowCache(Box<crate::core::block_cache::PolicyChange>),
    ReplayBlocks(Box<crate::core::block_cache::Plan>),
    CreateVerifiedReplica(Box<crate::core::block_cache::replica::Replica>),
    InspectRuntime(Box<RuntimeInstallation>),
    Launch,
    Listeners(Box<crate::types::NewNode>),
    Halt,
    Relaunch,
    Pause(bool),
    Plugin(PluginId, bool),
    Wallet(Option<Box<crate::wallet::NeoWalletProfile>>),
    Signer(Option<crate::signing::SignerKeyRef>),
    Upload(PluginId, Option<Box<crate::plugins::PluginInstallation>>),
    Role(RolePlan),
    GuardRoute(Box<GuardSelection>),
    Runtime(Box<crate::core::runtime_change::Plan>),
    UpgradeWitness(Box<crate::core::chain_comparison::upgrade::WitnessChange>),
    AbandonUpgradeReview(Box<crate::core::chain_comparison::upgrade::Abandonment>),
    VersionPin(Box<crate::core::runtime_change::PinChange>),
    CreateLab(String, RuntimeInstallation),
}

#[derive(PartialEq, Eq)]
struct GuardSelection {
    route: crate::core::chain_comparison::ReadRoute,
    replicas: Option<(NodeConfig, Option<NodeConfig>)>,
}

#[derive(PartialEq, Eq)]
struct RouteSelection {
    name: String,
    prior: Option<crate::core::chain_comparison::ReadRoute>,
    witness: Option<NodeConfig>,
    target: NodeConfig,
}

#[derive(PartialEq, Eq)]
pub(super) struct Plan {
    target: Option<Snapshot>,
    operation: Operation,
    pub summary: String,
}

#[path = "packages.rs"]
mod packages;
use packages::{describe, installed};

pub(super) fn prepare(
    state: &WebState,
    node: Option<&NodeConfig>,
    intent: &Intent,
) -> Result<Plan> {
    let v = intent.value.trim();
    if matches!(
        intent.action,
        PauseAlerts | ResumeAlerts | SetAlertSeverity | SetAlertNodes | SetAlertKinds
    ) {
        let plan = super::notifications::Change::prepare(&state.engine_state().repository, intent)?;
        return Ok(Plan {
            target: None,
            summary: plan.summary(),
            operation: Operation::AlertPolicy(Box::new(plan)),
        });
    }
    if matches!(intent.action, SetSchedule | PauseSchedule) {
        let plan = super::schedule::Change::prepare(&state.engine_state().repository, intent)?;
        return Ok(Plan {
            target: None,
            summary: plan.summary(),
            operation: Operation::Schedule(Box::new(plan)),
        });
    }
    let fs_action = match intent.action {
        StartFs => Some(crate::neofs::Action::Start),
        StopFs => Some(crate::neofs::Action::Stop),
        RestartFs => Some(crate::neofs::Action::Restart),
        CheckFs => Some(crate::neofs::Action::Check),
        _ => None,
    };
    if let Some(action) = fs_action {
        let plan = crate::neofs::Plan::prepare(&state.engine_state(), v, action)?;
        return Ok(Plan {
            target: None,
            summary: plan.summary(),
            operation: Operation::NeoFsProcess(Box::new(plan)),
        });
    }
    if matches!(intent.action, WatchFs | UnwatchFs) {
        let enabled = intent.action == WatchFs;
        let existing = state.engine_state().repository.neofs_monitors()?;
        let ep = if enabled {
            let parts = v.split_whitespace().collect::<Vec<_>>();
            ensure!(
                parts.len() == 3,
                "示例「添加 NeoFS 监控 storage-a storage 9191」。服务类型为 storage 或 ir。"
            );
            let ep = crate::neofs::Endpoint::new(
                parts[0],
                parts[1],
                parts[2].parse().context("端口无效。")?,
            )?;
            ensure!(
                existing.len() < 16
                    && !existing
                        .iter()
                        .any(|old| old.name.eq_ignore_ascii_case(&ep.name) || old.port == ep.port),
                "名称或端口重复，或已达到 16 个监控目标上限。"
            );
            ep
        } else {
            existing
                .into_iter()
                .find(|ep| ep.name.eq_ignore_ascii_case(v))
                .context("找不到该 NeoFS 监控目标。")?
        };
        ensure!(
            enabled
                || !state
                    .supervisor()
                    .neofs
                    .contains_key(&crate::neofs::process_id(&ep)),
            "请先停止托管的 NeoFS 服务。"
        );
        let summary=format!("{} NeoFS 监控 {}。只读取本机 /metrics，后台采样跟随工作区 RPC 监控开关。不会启停存储进程。",if enabled{"添加"}else{"移除"},ep.label());
        return Ok(Plan {
            target: None,
            operation: Operation::NeoFsMonitor(ep, enabled),
            summary,
        });
    }
    if intent.action == Create {
        return new_node(state, v);
    }
    if intent.action == Lab {
        let (size, package) = v.split_once(' ').unwrap_or((v, ""));
        ensure!(
            matches!(size, "1" | "4" | "7"),
            "支持 1、4 或 7 个节点。例「创建私链 4」。"
        );
        let package = installed(state, NodeType::NeoGo, package.trim())?;
        let summary=format!("新建并启动 {size} 节点隔离私链。将在本机生成临时验证人钱包和解锁文件。请勿存入真实资产。\n{}",describe(&package));
        return Ok(Plan {
            target: None,
            operation: Operation::CreateLab(size.to_owned(), package),
            summary,
        });
    }
    let node = node.context("请先选择要操作的节点。")?;
    let ws = &state.workspace;
    if matches!(intent.action, StartLab | StopLab | AddReplica) {
        return prepare_group(state, node, intent);
    }
    let snapshot = snapshot(state, node)?;
    let stopped = !node.status.is_active() && node.pid.is_none();
    if !matches!(
        intent.action,
        Stop | Restart
            | Hold
            | ChangeUpgradeWitness
            | AbandonUpgradeReview
            | InspectRuntime
            | PinVersion
            | UnpinVersion
            | Release
            | Guard
            | Unguard
            | Switch
            | CreateGuardedRoute
            | Handoff
            | Recover
            | RunAudit
            | WatchIdentity
            | UnwatchIdentity
            | SetInspectionSource
            | SetIdentityWitness
            | ClearIdentityWitness
            | ClearInspectionSource
            | CheckIdentity
            | RunBackfill
            | StartBackfill
            | StopBackfill
            | RunCacheReview
            | SetCacheWitness
            | ClearCacheWitness
            | CacheBlocks
            | CreateVerifiedReplica
            | FollowCache
            | UnfollowCache
    ) {
        ensure!(stopped, "请先停止该节点并确认进程已退出。");
    }
    let (operation, change) = match intent.action {
        InspectRuntime => inspect_runtime::prepare(state, node, v)?,
        WatchIdentity | UnwatchIdentity => {
            let change = crate::core::identity::Change::prepare(
                &state.engine_state().repository,
                node,
                intent.action == WatchIdentity,
                v,
            )?;
            let summary = change.summary();
            (Operation::IdentityWatch(change), summary)
        }
        SetInspectionSource
        | ClearInspectionSource
        | SetIdentityWitness
        | ClearIdentityWitness
        | CheckIdentity => inspection::prepare(state, node, intent)?,
        RunBackfill | StartBackfill | StopBackfill | RunCacheReview | SetCacheWitness
        | ClearCacheWitness | FollowCache | UnfollowCache | CacheBlocks => {
            cache_changes::prepare(state, node, intent)?
        }
        CreateVerifiedReplica => {
            let plan = crate::core::block_cache::replica::Replica::parse(
                &state.engine_state().repository,
                node,
                v,
            )?;
            let text = plan.summary();
            (Operation::CreateVerifiedReplica(Box::new(plan)), text)
        }
        ReplayBlocks => {
            let height = if v.is_empty() {
                None
            } else {
                Some(v.parse().context("例如「回放区块 128」。")?)
            };
            let plan =
                crate::core::block_cache::prepare(&state.engine_state().repository, node, height)?;
            let text=format!("{}\n{}\n用该版本离线回放到新目录，不启动网络服务，不复制密钥。需要区块包临时空间和独立链数据库空间，完成后节点保持停止。",plan.tip.summary(),describe(&plan.package));
            (Operation::ReplayBlocks(Box::new(plan)), text)
        }
        RunAudit => {
            let repo = state.engine_state().repository;
            let peer = repo.node_by_name_or_id(v)?;
            let labs = repo.lab_groups()?;
            ensure!(
                peer.id != node.id
                    && node.rpc_port != peer.rpc_port
                    && peer.network == node.network
                    && peer.node_type.family() == node.node_type.family()
                    && labs.get(&node.id) == labs.get(&peer.id)
                    && [node, &peer]
                        .iter()
                        .all(|n| n.status.is_running() && n.rpc_port != 0),
                "请选择同一网络上两个独立运行且已启用 RPC 的节点。"
            );
            let text=format!("与 {}（{}）立即执行一轮核验，最多检查 64 个高度并复查历史分歧。将保存采样进度、更新分歧记录并写入事件。不会更改监控策略、签名或切换路由。",peer.name,peer.id);
            (Operation::RunAudit(Box::new(peer)), text)
        }
        CreateGuardedRoute | Handoff => {
            use crate::core::chain_comparison::ProtectedPlan;
            let args = v.split_whitespace().collect::<Vec<_>>();
            let repo = state.engine_state().repository;
            let plan = if intent.action == CreateGuardedRoute {
                ensure!(
                    matches!(args.len(), 2 | 3),
                    "用法为「创建保护路由 路由名 见证节点 [备用节点]」。"
                );
                let witness = repo.node_by_name_or_id(args[1])?;
                let standby = args
                    .get(2)
                    .map(|s| repo.node_by_name_or_id(s))
                    .transpose()?;
                ProtectedPlan::create(&repo, args[0], node, &witness, standby.as_ref())?
            } else {
                ensure!(args.len() == 2, "用法为「切换保护路由 路由名 新目标」。");
                ProtectedPlan::handoff(&repo, args[0], node, &repo.node_by_name_or_id(args[1])?)?
            };
            let text = plan.summary();
            (Operation::PublishProtected(Box::new(plan)), text)
        }
        Switch | Recover => {
            let recover = intent.action == Recover;
            let args = v.split_whitespace().collect::<Vec<_>>();
            ensure!(
                args.len() == if recover { 3 } else { 2 },
                "请输入路由名和新目标。恢复时在两者之间加上见证节点。"
            );
            let repo = state.engine_state().repository;
            let prior = repo.read_route(args[0])?;
            ensure!(
                prior
                    .as_ref()
                    .is_none_or(|r| r.node_id == node.id && r.guard.is_none()),
                "请选择当前路由目标。已启用保护时请使用「切换保护路由 路由名 新目标」。"
            );
            let target = repo.node_by_name_or_id(args[args.len() - 1])?;
            let witness = if recover {
                ensure!(
                    prior.is_some() && stopped,
                    "恢复操作需要已有路由，且原目标已经停止或异常退出。"
                );
                Some(repo.node_by_name_or_id(args[1])?)
            } else {
                ensure!(
                    node.status.is_running(),
                    "请先启动当前节点，或使用「恢复路由」。"
                );
                None
            };
            let mut text = format!(
                "核对区块与状态根后将只读路由 {} 指向 {}（{}）。签名职责保持不变。",
                args[0], target.name, target.id
            );
            if let Some(w) = &witness {
                text.push_str(&format!("\n见证节点 {}（{}）", w.name, w.id));
            }
            let selection = RouteSelection {
                name: args[0].into(),
                prior,
                witness,
                target,
            };
            (Operation::SwitchRoute(Box::new(selection)), text)
        }
        Guard | Unguard => {
            let args = v.split_whitespace().collect::<Vec<_>>();
            ensure!(
                if intent.action == Guard {
                    matches!(args.len(), 2 | 3)
                } else {
                    args.len() == 1
                },
                "用法为「启用路由保护 路由名 见证节点 [备用节点]」或「关闭路由保护 路由名」。"
            );
            let repo = state.engine_state().repository;
            let route = repo
                .read_route(args[0])?
                .context("路由不存在。请先在 Compare nodes 创建只读路由。")?;
            ensure!(route.node_id == node.id, "请选择路由当前指向的节点。");
            let (replicas, summary) = if intent.action == Guard {
                let witness = repo.node_by_name_or_id(args[1])?;
                let standby = args
                    .get(2)
                    .map(|id| repo.node_by_name_or_id(id))
                    .transpose()?;
                ensure!(witness.id != node.id, "请选择另一台节点作为见证。");
                let mode = if let Some(other) = &standby {
                    ensure!(
                        ws.load_rpc_health_monitor_policy()?.enabled,
                        "请先启用工作区 RPC 监控。"
                    );
                    ensure!(
                        other.id != node.id && other.id != witness.id,
                        "备用节点必须独立于当前节点和见证节点。"
                    );
                    format!("若当前进程异常退出，后台仅在见证节点与 {}（{}）同高且验证一致时切换一次。手动停止不会触发。",other.name,other.id)
                } else {
                    "不设置备用节点，关闭自动故障切换。".to_string()
                };
                let text=format!("保护路由 {}（检查点 {}）。每次读取由 {}（{}）核对区块、状态根和查询结果，出现差异时拒绝返回。{mode}",route.name,route.height,witness.name,witness.id);
                (Some((witness, standby)), text)
            } else {
                ensure!(route.guard.is_some(), "当前路由没有开启保护。");
                (
                    None,
                    format!(
                        "关闭路由 {} 的自动故障切换和每次读取的双节点验证，保留检查点校验。",
                        route.name
                    ),
                )
            };
            (
                Operation::GuardRoute(Box::new(GuardSelection { route, replicas })),
                summary,
            )
        }
        RpcOff | RpcPort | P2pPort => network::listeners(state, &snapshot, intent)?,
        Start => (Operation::Launch, "启动节点".to_owned()),
        Stop | Restart => {
            ensure!(node.status.is_running(), "请先检查节点状态，当前未运行。");
            if intent.action == Stop {
                (Operation::Halt, "停止节点，中断当前服务".into())
            } else {
                (Operation::Relaunch, "重启节点，服务将短暂中断".into())
            }
        }
        Hold | Release => {
            let hold = intent.action == Hold;
            ensure!(
                hold != snapshot.hold.is_some(),
                "自动重启暂停状态与请求相同。"
            );
            (
                Operation::Pause(hold),
                if hold {
                    "暂停该节点的自动重启"
                } else {
                    "解除暂停，后续自动重启由工作区策略决定"
                }
                .into(),
            )
        }
        InstallPlugin => {
            crate::plugins::ensure_plugin_installable(node)?;
            let plugin = crate::catalog::PluginCatalog
                .for_node_type(node.node_type)
                .iter()
                .map(|p| p.id)
                .find(|id| id.to_string().eq_ignore_ascii_case(v))
                .context("请用「插件列表」核对插件 ID。")?;
            let prior = ws
                .list_plugin_installations(&node.id)?
                .into_iter()
                .find(|p| p.plugin_id == plugin);
            let mut text = format!("安装 {plugin}。安装会替换该插件目录，不会启动节点或修改启用状态。请上传可信 ZIP，并用独立渠道核对 SHA-256。");
            if let Some(existing) = &prior {
                text.push_str(&format!("\n上次安装包 SHA-256 {}", existing.sha256));
            }
            (Operation::Upload(plugin, prior.map(Box::new)), text)
        }
        Enable | Disable => {
            let plugin = crate::catalog::PluginCatalog
                .all()
                .iter()
                .map(|p| p.id)
                .find(|id| id.to_string().eq_ignore_ascii_case(v))
                .context("请用「插件列表」核对插件 ID。")?;
            crate::plugins::ensure_plugin_toggle_supported(node.node_type, plugin)?;
            let enable = intent.action == Enable;
            ensure!(
                enable
                    != snapshot
                        .plugins
                        .iter()
                        .any(|p| p.plugin_id == plugin && p.enabled),
                "插件已处于请求状态。"
            );
            (
                Operation::Plugin(plugin, enable),
                format!(
                    "{}插件 {plugin}，下次启动生效。此操作只修改配置。",
                    if enable { "启用" } else { "禁用" }
                ),
            )
        }
        ChangeUpgradeWitness => {
            let plan = crate::core::chain_comparison::upgrade::WitnessChange::prepare(
                &state.engine_state().repository,
                node,
                v,
            )?;
            let text = plan.summary();
            (Operation::UpgradeWitness(Box::new(plan)), text)
        }
        AbandonUpgradeReview => {
            ensure!(v.is_empty(), "放弃升级验收无需参数。");
            let plan = crate::core::chain_comparison::upgrade::Abandonment::prepare(
                &state.engine_state().repository,
                node,
            )?;
            let text = plan.summary();
            (Operation::AbandonUpgradeReview(Box::new(plan)), text)
        }
        PinVersion | UnpinVersion => {
            ensure!(v.is_empty(), "版本锁定无需参数。");
            let plan = crate::core::runtime_change::PinChange::prepare(
                &state.engine_state().repository,
                node,
                intent.action == PinVersion,
            )?;
            let text = plan.summary();
            (Operation::VersionPin(Box::new(plan)), text)
        }
        Upgrade | Rollback => {
            ensure!(
                intent.action == Upgrade || v.is_empty(),
                "回退版本只撤销最近一次切换，无需参数。"
            );
            let plan = crate::core::runtime_change::Plan::prepare(
                &state.engine_state().repository,
                node,
                (intent.action == Upgrade).then_some(v),
            )?;
            let text = plan.summary();
            (Operation::Runtime(Box::new(plan)), text)
        }
        BindSigner | UnbindSigner => {
            let (backend, key_id) = if intent.action == BindSigner {
                ensure!(!v.is_empty(), "请指定签名器后端 ID 和可选密钥 ID。");
                v.split_once(' ').unwrap_or((v, ""))
            } else {
                ensure!(v.is_empty(), "解绑操作无需参数。");
                ("", "")
            };
            let key =
                crate::web::pages::nodes::plan_signer_binding(state, node, backend, key_id.trim())?;
            ensure!(snapshot.signer != key, "签名绑定无需更改。");
            let label = |k: Option<&crate::signing::SignerKeyRef>| {
                k.map_or_else(
                    || "未绑定".to_string(),
                    |s| format!("{} / {}", s.backend_id, s.key_id),
                )
            };
            let mut text = format!(
                "签名器由 {} 改为 {}。请核对密钥所属网络与签名权限。此操作不会签名。",
                label(snapshot.signer.as_ref()),
                label(key.as_ref())
            );
            if let Some(key) = key.as_ref() {
                let ready = state
                    .custody()
                    .registry()
                    .backend(&key.backend_id)
                    .map(|backend| backend.signing_ready())
                    .unwrap_or(true);
                if !ready {
                    text.push_str(" 该后端已加载但缺少受限签名身份，补齐配置前节点无法签名。");
                }
            }
            (Operation::Signer(key), text)
        }
        BindWallet | UnbindWallet => {
            ensure!(
                (intent.action == BindWallet) != v.is_empty(),
                "请用「绑定钱包 档案ID」或「解绑钱包」。"
            );
            let id = crate::web::pages::nodes::plan_wallet_binding(state, node, v)?;
            ensure!(snapshot.wallet != id, "钱包绑定无需更改。");
            let profile = if let Some(id) = id {
                Some(Box::new(
                    ws.list_neo_wallet_profiles()?
                        .into_iter()
                        .find(|p| p.id == id)
                        .context("找不到该钱包档案。")?,
                ))
            } else {
                None
            };
            let current = snapshot.wallet.as_deref().unwrap_or("未绑定");
            let target = profile.as_ref().map_or_else(
                || "未绑定".to_owned(),
                |p| format!("{} · {} · {}", p.id, p.label, p.primary_address),
            );
            let text =
                format!("NEP-6 档案由 {current} 改为 {target}。钱包保持锁定，交易签名器绑定不变。");
            (Operation::Wallet(profile), text)
        }
        Duty => {
            let role = match v {
                "共识" | "consensus" => NodeRole::Consensus,
                "普通" | "观察者" => NodeRole::Observer,
                "核验" | "核验员" | "执行核验" => NodeRole::Auditor,
                _ => NodeRole::from_persist_key(&v.to_ascii_lowercase())
                    .context("输入「支持的角色」查看可配置的职责。")?,
            };
            ensure!(
                !state
                    .engine_state()
                    .repository
                    .lab_groups()?
                    .contains_key(&node.id),
                "托管私链成员的职责由拓扑固定。"
            );
            if let Some(reason) = role_availability(node.node_type, role)
                .reason()
                .or_else(|| node_launch_support(node, role).reason())
            {
                bail!("{reason}");
            }
            let plan = RolePlanner::plan(node, role);
            let mut text = format!("设置职责 {}。下次启动生效。", role.label());
            if role == NodeRole::Auditor {
                text.push_str("该角色不签名。请启用本地 RPC，并选择同网节点复核。");
                if node.node_type == NodeType::NeoRs {
                    text.push_str("将启用完整状态和应用日志，额外占用磁盘空间。已有区块的日志可能缺失，可新建验证副本离线回放。");
                }
            }
            if role.requires_signer() {
                text.push_str("请核实签名绑定和链上资格。");
                if node.node_type == NodeType::NeoRs {
                    text.push_str("启动时仅向该节点进程传入专用单账户 NEP-6 钱包路径和解锁口令。请使用独立系统账户，禁止复用其他节点的签名密钥。");
                }
            }
            for p in &plan.plugin_changes {
                text.push_str(&format!(
                    "\n{} {}",
                    if p.enabled { "启用" } else { "禁用" },
                    p.plugin_id
                ));
            }
            (Operation::Role(plan), text)
        }
        _ => bail!("无法识别此变更。"),
    };
    let risk = if !matches!(intent.action, CreateVerifiedReplica | InspectRuntime)
        && snapshot.role.is_some_and(NodeRole::requires_signer)
    {
        "\n该节点有签名职责。变更可能影响共识或链上服务。"
    } else {
        ""
    };
    let mut summary = format!(
        "{} · {} {} · {} · {} · {}\n{}\n{change}{risk}",
        node.name,
        node.node_type,
        node.runtime_version,
        node.network,
        node.status,
        snapshot.role.map_or("普通节点", |r| r.label()),
        node.id
    );
    if matches!(intent.action, Start | Restart) && node.node_type == NodeType::NeoRs {
        if let Some(role) = snapshot.role.filter(|role| role.requires_signer()) {
            if let Some(reason) = node_launch_support(node, role).reason() {
                bail!("{reason}")
            }
            let signer = snapshot
                .signer
                .as_ref()
                .context("请先绑定专用的单账户本地钱包签名器。")?;
            let package = crate::core::node_signer::NeoRsUnlock::installation(
                &state.engine_state().repository,
                node,
            )?;
            summary.push_str(&format!("\n{}\n签名身份 {} / {}。原生节点将从进程环境读取临时加密钱包路径和解锁口令，请确认运行包可信，并使用独立系统账户。",describe(&package),signer.backend_id,signer.key_id));
        }
    }
    impact::append(state, node, &snapshot, intent, &mut summary)?;
    Ok(Plan {
        target: Some(snapshot),
        operation,
        summary,
    })
}

impl Plan {
    pub(super) fn upload_plugin(&self) -> Option<PluginId> {
        match &self.operation {
            Operation::Upload(plugin, _) => Some(*plugin),
            _ => None,
        }
    }

    pub fn apply(self, state: &WebState) -> Result<String> {
        let engine = state.engine_state();
        if let Operation::AlertPolicy(plan) = self.operation {
            return plan.apply(&engine.repository);
        }
        if let Operation::Schedule(plan) = self.operation {
            return plan.apply(&engine.repository);
        }
        if let Operation::NeoFsProcess(plan) = self.operation {
            return plan.apply(&engine);
        }
        if let Operation::NeoFsMonitor(ep, enabled) = self.operation {
            let guard = state.supervisor();
            ensure!(
                enabled || !guard.neofs.contains_key(&crate::neofs::process_id(&ep)),
                "请先停止托管的 NeoFS 服务。"
            );
            engine.repository.set_neofs_monitor(&ep, enabled)?;
            drop(guard);
            let message = format!("已确认 · {}", self.summary);
            let message = note_journal_failure(
                &message,
                state.commands.record_event(NewRuntimeEvent {
                    node_id: None,
                    node_name: None,
                    kind: EventKind::NeoFsHealthChanged,
                    severity: EventSeverity::Info,
                    message: message.clone(),
                }),
            );
            return Ok(message);
        }
        if let Operation::CreateNode(plan) = self.operation {
            let (input, package) = *plan;
            let node = engine.repository.create_planned_node(input, &package)?;
            let message = format!(
                "已创建 {}（{}）。节点处于停止状态。请选择新节点后发送「启动」。",
                node.name, node.id
            );
            let message = note_journal_failure(
                &message,
                state.commands.record_event(NewRuntimeEvent {
                    node_id: Some(node.id),
                    node_name: Some(node.name),
                    kind: EventKind::NodeCreated,
                    severity: EventSeverity::Info,
                    message: message.clone(),
                }),
            );
            return Ok(message);
        }
        if let Operation::LabGroup(magic, action, members, package) = self.operation {
            return labs::operate_reviewed(
                state,
                labs::Request {
                    action: action.into(),
                    package: package.as_ref().map(|p| p.package_id.clone()),
                    magic: Some(magic),
                    // The assistant already reviewed this operation against
                    // the members it planned for; the page's own review step
                    // is not part of that path.
                    confirm: Some("yes".to_string()),
                    // ...so the pin is the planned set passed below, not a
                    // list carried by a form.
                    reviewed: None,
                },
                Some(members.into_iter().map(|s| s.node).collect()),
                package.as_deref(),
            );
        }
        if let Operation::CreateLab(size, package) = &self.operation {
            return labs::operate_reviewed(
                state,
                labs::Request {
                    action: size.clone(),
                    package: Some(package.package_id.clone()),
                    magic: None,
                    confirm: None,
                    reviewed: None,
                },
                None,
                Some(package),
            );
        }
        let node = self.target.context("缺少目标节点。")?.node;
        let kind = match self.operation {
            Operation::InspectRuntime(p) => return inspect_runtime::run(state, node, &p),
            Operation::IdentityWatch(change) => return change.apply(&engine.repository, &node),
            Operation::InspectionSource(change) => return change.apply(&engine.repository, &node),
            Operation::CheckIdentity(expected, source, witness) => {
                ensure!(
                    engine.repository.identity_witness(&node.id)?.as_ref() == witness.as_deref(),
                    "身份见证已变化，请重新确认。"
                );
                ensure!(
                    engine.repository.inspection_source(&node.id)?.as_ref() == source.as_deref(),
                    "巡检来源已变化，请重新确认。"
                );
                ensure!(
                    engine.repository.identity_watches(&node.id)? == expected,
                    "身份关注已变化，请重新确认。"
                );
                let signer_registry = engine.signer_registry();
                let (report, _) =
                    crate::core::identity::run(&engine.repository, &signer_registry, &node, true)?;
                return Ok(report.summary());
            }
            Operation::Backfill(plan) => {
                let result = plan.apply(&engine.repository, &node)?;
                return Ok(result["summary"]
                    .as_str()
                    .context("缺少补验报告。")?
                    .to_owned());
            }
            Operation::RunCacheReview(_) => {
                let (review, _) =
                    crate::core::block_cache::review::run(&engine.repository, &node, true)?;
                let mut text = review.summary();
                if let Some(pin) = engine.repository.cache_conflict(review.magic)? {
                    text.push_str(&format!("\n{}", pin.summary()));
                }
                return Ok(text);
            }
            Operation::FollowCache(plan) => {
                plan.apply(&engine.repository, &node)?;
                return crate::core::block_cache::Follow::describe(&engine.repository, &node);
            }
            Operation::CacheWitness(plan) => return plan.apply(&engine.repository, &node),
            Operation::CacheBlocks(count, _, witness) => {
                let p = crate::core::block_cache::append_confirmed(
                    &engine.repository,
                    &node,
                    count,
                    witness.map(|w| *w),
                )
                .map_err(|e| anyhow::anyhow!("{e:#}"))?;
                return Ok(format!(
                    "{}\n本轮追加 {} 块 · 源高度 {} · 尚余 {} 块 · 本轮双节点核验 {} 块",
                    p.tip.summary(),
                    p.appended,
                    p.source_height,
                    p.remaining,
                    p.paired_blocks
                ));
            }
            Operation::CreateVerifiedReplica(plan) => {
                let result = plan.execute(&engine.repository)?;
                return Ok(result["summary"]
                    .as_str()
                    .context("缺少副本报告。")?
                    .to_owned());
            }
            Operation::ReplayBlocks(plan) => {
                let tip = crate::core::block_cache::restore(&engine.repository, &plan)
                    .map_err(|e| anyhow::anyhow!("{e:#}"))?;
                return Ok(format!("离线导入已完成，节点仍已停止。\n{}\n请启动节点，用「核验区块库 {}」复核保存的检查点。若此高度没有留存状态根，请用「对比 节点名」进行在线核验。",tip.summary(),tip.height));
            }
            Operation::RunAudit(peer) => {
                let report = crate::core::chain_comparison::run_audit_pass(
                    &engine.repository,
                    &node,
                    &peer,
                )?;
                return Ok(format!(
                    "已完成一轮核验 · {} ↔ {}\n{}\n{}",
                    node.name,
                    peer.name,
                    report.summary(),
                    if report.verified() {
                        "本轮覆盖的区块一致。"
                    } else {
                        "本轮未通过。请检查「核验进度」和「分歧记录」。"
                    }
                ));
            }
            Operation::Upload(..) => bail!("请通过插件上传表单确认安装。"),
            Operation::PublishProtected(plan) => {
                plan.apply(&engine.repository)?;
                EventKind::ChainComparisonChanged
            }
            Operation::SwitchRoute(plan) => {
                use crate::core::chain_comparison::{recover_route, switch_route};
                if let Some(witness) = &plan.witness {
                    recover_route(&engine.repository, &plan.name, &node, witness, &plan.target)?;
                } else {
                    switch_route(&engine.repository, &plan.name, &node, &plan.target)?;
                }
                EventKind::ChainComparisonChanged
            }
            Operation::GuardRoute(plan) => {
                crate::core::chain_comparison::configure_guard(
                    &engine.repository,
                    &plan.route,
                    &node,
                    plan.replicas.as_ref().map(|(w, s)| (w, s.as_ref())),
                )?;
                EventKind::ChainComparisonChanged
            }
            Operation::Listeners(input) => {
                state.commands.update_node_network(&node, &input)?;
                EventKind::NodeUpdated
            }
            Operation::Launch => {
                return crate::supervision::operator_launch(&engine, &node, LaunchAction::Start)
            }
            Operation::Halt => return crate::supervision::stop_node(&engine, &node),
            Operation::Relaunch => {
                return crate::supervision::operator_launch(&engine, &node, LaunchAction::Restart)
            }
            Operation::Pause(hold) => {
                if hold {
                    state.commands.hold_node_restarts(
                        &node.id,
                        "Operator confirmed in assistant",
                        crate::web::time::now_unix(),
                    )?;
                } else {
                    state.commands.release_node_restarts(&node.id)?;
                }
                EventKind::WatchdogPolicyUpdated
            }
            Operation::Wallet(profile) => {
                state
                    .commands
                    .set_node_wallet(&node.id, profile.as_ref().map(|p| p.id.as_str()))?;
                EventKind::NodeUpdated
            }
            Operation::Signer(key) => {
                state.commands.set_node_signer_key(&node.id, key.as_ref())?;
                EventKind::NodeSignerBound
            }
            Operation::Role(plan) => {
                state.commands.apply_node_role_plan(&node.id, &plan)?;
                EventKind::RoleApplied
            }
            Operation::Plugin(id, enabled) => {
                state.commands.set_plugin_enabled(&node.id, id, enabled)?;
                EventKind::PluginUpdated
            }
            Operation::UpgradeWitness(plan) => return plan.apply(&engine.repository),
            Operation::AbandonUpgradeReview(plan) => return plan.apply(&engine.repository),
            Operation::VersionPin(plan) => {
                plan.apply(&engine.repository)?;
                EventKind::NodeUpdated
            }
            Operation::Runtime(plan) => {
                plan.apply(&engine.repository)?;
                EventKind::RuntimeApplied
            }
            Operation::CreateLab(..)
            | Operation::LabGroup(..)
            | Operation::CreateNode(..)
            | Operation::NeoFsMonitor(..)
            | Operation::AlertPolicy(..)
            | Operation::Schedule(..)
            | Operation::NeoFsProcess(..) => {
                unreachable!()
            }
        };
        let message = format!("已应用经用户确认的变更\n{}", self.summary);
        let message = note_journal_failure(
            &message,
            state.commands.record_event(NewRuntimeEvent {
                node_id: Some(node.id),
                node_name: Some(node.name),
                kind,
                severity: EventSeverity::Info,
                message: message.clone(),
            }),
        );
        Ok(message)
    }
}

/// A confirmed change is applied before its journal entry is written. If that
/// write fails the change stays applied, but the reply must say the audit entry
/// is missing instead of looking like an ordinary success.
fn note_journal_failure(
    message: &str,
    event: anyhow::Result<crate::events::RuntimeEvent>,
) -> String {
    match event {
        Ok(_) => message.to_string(),
        Err(error) => {
            log::warn!(
                "assistant change was applied but its journal entry could not be recorded: {error}"
            );
            format!("{message}\n（变更已生效，但审计事件未能记录：{error}）")
        }
    }
}

fn snapshot(state: &WebState, node: &NodeConfig) -> Result<Snapshot> {
    let ws = &state.workspace;
    Ok(Snapshot {
        node: node.clone(),
        plugins: ws.list_plugin_states(&node.id)?,
        role: ws.load_node_role(&node.id)?,
        signer: ws.load_node_signer_key(&node.id)?,
        wallet: ws.load_node_wallet(&node.id)?,
        hold: ws.node_restart_hold(&node.id)?,
    })
}
