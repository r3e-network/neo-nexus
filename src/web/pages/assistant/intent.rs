use crate::redaction::redact_sensitive_text;
use anyhow::{bail, ensure, Result};
use serde::Deserialize;

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Help,
    Fleet,
    Diagnose,
    #[serde(skip_deserializing)]
    PreviewNodeDiagnosis,
    Logs,
    Plugins,
    Runtimes,
    VersionHistory,
    InspectRuntime,
    UpgradeReview,
    ChangeUpgradeWitness,
    AbandonUpgradeReview,
    UpgradeSchedule,
    SetSchedule,
    PauseSchedule,
    PlanUpgrade,
    PlanRollback,
    PinVersion,
    UnpinVersion,
    Rollback,
    Roles,
    Wallets,
    Signers,
    BindWallet,
    UnbindWallet,
    BindSigner,
    UnbindSigner,
    Balance,
    Receipt,
    Transfer,
    Vote,
    Unvote,
    RegisterCandidate,
    UnregisterCandidate,
    Policy,
    Height,
    Committee,
    Governance,
    Identity,
    IdentityMonitor,
    WatchIdentity,
    UnwatchIdentity,
    CheckIdentity,
    InspectionSource,
    SetInspectionSource,
    ClearInspectionSource,
    SetIdentityWitness,
    ClearIdentityWitness,
    NeoFs,
    CheckFs,
    DiagnoseFs,
    StartFs,
    StopFs,
    RestartFs,
    LogsFs,
    WatchFs,
    UnwatchFs,
    Rpc,
    Compare,
    AuditBlocks,
    AuditTransactions,
    TraceExecution,
    Disputes,
    AuditProgress,
    ConsensusWitnesses,
    ConsensusMonitor,
    ConsensusOverview,
    BlockCache,
    VerifyCache,
    CacheReview,
    RunCacheReview,
    CacheBackfill,
    RunBackfill,
    StartBackfill,
    StopBackfill,
    SetCacheWitness,
    ClearCacheWitness,
    FollowCache,
    UnfollowCache,
    CacheBlocks,
    ReplayBlocks,
    CreateVerifiedReplica,
    PlanVerifiedReplica,
    ReplicaReport,
    RunAudit,
    Routes,
    RouteQuery,
    RouteBalance,
    RouteGovernance,
    RouteReceipt,
    RouteIncidents,
    Create,
    Switch,
    CreateGuardedRoute,
    PlanHandoff,
    Handoff,
    Recover,
    Guard,
    Unguard,
    Events,
    AlertStatus,
    PauseAlerts,
    ResumeAlerts,
    SetAlertSeverity,
    SetAlertKinds,
    SetAlertNodes,
    Start,
    Stop,
    Restart,
    Hold,
    Release,
    InstallPlugin,
    Enable,
    Disable,
    Upgrade,
    Duty,
    RpcOff,
    RpcPort,
    P2pPort,
    Lab,
    Labs,
    StartLab,
    StopLab,
    AddReplica,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Intent {
    pub action: Action,
    #[serde(default)]
    pub value: String,
}

pub(super) const HELP:&str = "先选择节点，再输入问题。无需模型也可使用以下指令。\n\n节点列表 · 诊断 · 区块库 · 缓存区块 128 · 回放区块 128 · 核验区块库\n预览验证副本 新节点名 安装包ID [高度] · 创建验证副本 新节点名 安装包ID [高度] · 副本报告 · 区块库巡检记录 · 巡检区块库\n启用自动缓存 512 · 关闭自动缓存 · 设置区块库见证 节点名 · 解除区块库见证\n区块库补验进度 · 补验区块库 [高度] · 启动区块库补验 [高度] · 停止区块库补验\n共识状态 · 共识概览 · 签名巡检 · 共识签名 8 · 区块高度 · 日志 30 · 日志 80 error\n插件列表 · 版本列表 · 支持的角色 · 链上身份 · 委员会 · 治理概览\n巡检来源 · 设置巡检来源 节点名 · 解除巡检来源 · 设置身份见证 节点名 · 解除身份见证\n身份监控 · 关注身份 committee 压缩公钥 · 取消身份关注 编号 · 巡检身份 · 钱包 · 签名器 · 余额 地址 · 交易回执\n绑定钱包 档案ID · 解绑钱包 · 绑定签名器 后端ID 密钥ID · 解绑签名器\n转账 · 投票 · 撤票 · 注册候选人 · 注销候选人 · 自动恢复策略 · 只读路由\nNeoFS 状态 · 诊断 NeoFS storage-a · 添加 NeoFS 监控 storage-a storage 9191 · 移除 NeoFS 监控 storage-a\n检查 NeoFS storage-a · 启动 NeoFS storage-a · 重启 NeoFS storage-a · 停止 NeoFS storage-a · NeoFS 日志 storage-a 30\n创建节点 名称 neox-geth testnet 安装包ID\n切换路由 路由名 新目标 · 恢复路由 路由名 见证节点 新目标\n创建保护路由 路由名 见证节点 [备用节点] · 预览保护切换 路由名 新目标 · 切换保护路由 路由名 新目标\n事件记录 · 事件记录 50 · 告警投递 · 暂停告警投递 · 恢复告警投递\n设置告警级别 warning · 设置告警类型 共识 升级 节点健康 · 设置告警节点 节点ID（类型或节点可单独指定「全部」）\n启用路由保护 路由名 见证节点 [备用节点] · 关闭路由保护 路由名\n路由查询 路由名 getblockcount · 路由异常 路由名\n路由余额 路由名 [地址] · 路由治理 路由名 · 路由回执 路由名\n核验进度 · 立即补验 副本名 · 分歧记录 · 对比 节点名 · 核验区间 100 120 副本名 · 核验交易 105 8 副本名 · 定位执行分歧 105 0 副本名\nRPC getblockcount · RPC eth_getBlockByNumber [\"latest\",false]\n启动 · 停止 · 重启 · 暂停自动重启 · 恢复自动重启\n安装插件 RpcServer · 启用插件 ApplicationLogs · 禁用插件 ApplicationLogs\n定时升级策略 · 启用定时升级 目录ID 60 1 02:00-04:00 30 · 暂停定时升级\n检查运行包 · 版本历史 · 升级验收 · 更换升级见证 同网节点名 · 放弃升级验收 · 预览版本切换 安装包ID · 升级到 安装包ID · 预览版本回退 · 回退版本 · 锁定版本 · 解除版本锁定\n关闭节点 RPC · 设置 RPC 端口 20332 · 设置 P2P 端口 20333\n设置角色 observer · 设置角色 核验 · 设置角色 oracle · 创建私链 4 安装包ID\n私链状态 · 启动私链 · 停止私链 · 添加私链副本 安装包ID\n\n变更需要确认。模型不能指定目标节点、执行任意终端命令或批准签名。";

pub(super) fn check_message(text: &str) -> Result<()> {
    ensure!(
        !text.is_empty() && text.len() <= 2048 && !text.chars().any(char::is_control),
        "请输入一行简短的操作或问题。"
    );
    let lower = text.to_ascii_lowercase();
    let sensitive = [
        "私钥",
        "助记词",
        "密码",
        "口令",
        "private key",
        "password",
        "mnemonic",
        "seed phrase",
        "bearer ",
        "https://",
        "http://",
        "wif ",
    ]
    .iter()
    .any(|word| lower.contains(word))
        || lower.match_indices("sk-").any(|(i, _)| {
            // Allow ordinary names like disk-1, while still catching long
            // key-like strings pasted directly after a label.
            !lower[..i].ends_with(|c: char| c.is_ascii_alphanumeric())
                || lower[i + 3..]
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    .nth(15)
                    .is_some()
        })
        || text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|token| {
                ((token.len() == 51 || token.len() == 52) && token.starts_with(['K', 'L', '5']))
                    || (token.trim_start_matches("0x").len() == 64
                        && token
                            .trim_start_matches("0x")
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit()))
            });
    ensure!(
        !sensitive
            && redact_sensitive_text(text) == text.split_whitespace().collect::<Vec<_>>().join(" "),
        "输入可能含有敏感信息。请清除凭据后重试。"
    );
    Ok(())
}

pub(super) fn parse(text: &str) -> Result<Intent> {
    check_message(text)?;
    // Reserve this literal before natural-language normalization and any model fallback.
    let preview = crate::web::node_diagnosis::INTENT;
    if text.to_ascii_lowercase().contains(preview) {
        ensure!(text == preview, "请单独输入 node.diagnose。");
        return Ok(Intent {
            action: Action::PreviewNodeDiagnosis,
            value: String::new(),
        });
    }
    let text = text.trim_end_matches(['。', '？', '?', '！', '!']).trim();
    let text = text.strip_prefix("请").unwrap_or(text).trim();
    let text = text.strip_prefix("帮我").unwrap_or(text).trim();
    let lower = text.to_ascii_lowercase();
    use Action::*;
    let action = match lower.as_str() {
        "巡检来源" | "查看巡检来源" | "inspection source" => InspectionSource,
        "解除身份见证" | "clear identity witness" => ClearIdentityWitness,
        "解除巡检来源" | "clear inspection source" => ClearInspectionSource,
        "帮助" | "help" | "你能做什么" => Help,
        "节点列表" | "所有节点" | "查看所有节点" | "列出节点" | "fleet" | "list nodes" => {
            Fleet
        }
        "诊断"
        | "诊断节点"
        | "诊断这个节点"
        | "节点状态"
        | "共识状态"
        | "状态"
        | "分析问题"
        | "为什么不出块"
        | "节点为什么不同步"
        | "diagnose"
        | "status"
        | "consensus" => Diagnose,
        "定时升级策略" | "升级计划" | "upgrade schedule" => UpgradeSchedule,
        "暂停定时升级" | "停用定时升级" | "pause scheduled upgrades" => PauseSchedule,
        "升级验收" | "升级检查" | "升级状态" | "upgrade review" => UpgradeReview,
        "放弃升级验收" | "放弃验收" | "abandon upgrade review" => AbandonUpgradeReview,
        "检查运行包" | "检测运行包" | "inspect runtime" => InspectRuntime,
        "版本历史" | "版本切换记录" | "version history" => VersionHistory,
        "预览版本回退" | "预览回退版本" | "plan rollback" => PlanRollback,
        "锁定版本" | "暂停自动升级" | "pin version" => PinVersion,
        "解除版本锁定" | "解锁版本" | "恢复自动升级" | "unpin version" => {
            UnpinVersion
        }
        "回退版本" | "回滚版本" | "撤销版本切换" | "rollback version" => Rollback,
        "版本列表" | "已安装版本" | "列出版本" | "查看版本" | "versions" | "runtimes" => {
            Runtimes
        }
        "查看插件" | "插件列表" | "插件" | "plugins" | "list plugins" => Plugins,
        "角色" | "支持的角色" | "节点角色" | "roles" | "duties" => Roles,
        "转账" | "transfer" | "准备转账" => Transfer,
        "投票" | "治理投票" | "vote" => Vote,
        "撤票" | "撤销投票" | "unvote" => Unvote,
        "注册候选人" | "register candidate" => RegisterCandidate,
        "注销候选人" | "取消候选人" | "unregister candidate" => UnregisterCandidate,
        "钱包" | "钱包列表" | "wallets" => Wallets,
        "签名器" | "签名器列表" | "signers" => Signers,
        "解除钱包绑定" | "解绑钱包" | "unbind wallet" => UnbindWallet,
        "解除签名器绑定" | "解绑签名器" | "unbind signer" => UnbindSigner,
        "交易回执" | "查询交易" | "receipt" => Receipt,
        "自动恢复策略" | "自动恢复" | "监控策略" | "policy" | "watchdog" => Policy,
        "区块高度" | "当前高度" | "高度" | "height" => Height,
        "链上身份" | "身份核验" | "查看链上身份" | "identity" | "check identity" => {
            Identity
        }
        "neofs" | "neofs 状态" | "neofs状态" | "neofs status" => NeoFs,
        "私链状态" | "私链列表" | "labs" | "lab status" => Labs,
        "共识概览" | "共识余量" | "consensus overview" => ConsensusOverview,
        "签名巡检" | "共识巡检" | "consensus monitor" | "dbft monitor" => ConsensusMonitor,
        "区块库补验进度" | "cache backfill" => CacheBackfill,
        "停止区块库补验" | "stop cache backfill" => StopBackfill,
        "解除区块库见证" | "clear cache witness" => ClearCacheWitness,
        "区块库见证" | "cache witness" | "区块库" | "共享区块库" | "区块缓存" | "block cache" => {
            BlockCache
        }
        "关闭自动缓存" | "unfollow blocks" => UnfollowCache,
        "身份监控" | "身份巡检记录" | "identity monitor" => IdentityMonitor,
        "巡检身份" | "run identity check" => CheckIdentity,
        "区块库巡检记录" | "区块库巡检" | "cache review" => CacheReview,
        "副本报告" | "验证副本报告" | "replica report" => ReplicaReport,
        "巡检区块库" | "run cache review" => RunCacheReview,
        "启动私链" | "start lab" => StartLab,
        "停止私链" | "stop lab" => StopLab,
        "委员会" | "委员会成员" | "committee" => Committee,
        "治理概览" | "候选人票数" | "governance" => Governance,
        "暂停告警投递" | "pause alerts" => PauseAlerts,
        "恢复告警投递" | "启用告警投递" | "resume alerts" => ResumeAlerts,
        "告警投递" | "告警覆盖" | "投递诊断" | "alert delivery" | "alert status" => {
            AlertStatus
        }
        "事件记录" | "异常报警" | "journal" | "events" => Events,
        "只读路由" | "路由列表" | "routes" => Routes,
        "分歧记录" | "未解决分歧" | "disputes" => Disputes,
        "核验进度" | "补验进度" | "audit progress" => AuditProgress,
        "启动" | "启动节点" | "启动这个节点" | "start" | "start node" => Start,
        "停止" | "停止节点" | "停止这个节点" | "stop" | "stop node" => Stop,
        "关闭节点 rpc" | "关闭 rpc" | "关闭rpc" | "disable rpc" => RpcOff,
        "重启" | "重启节点" | "重启这个节点" | "restart" | "restart node" => Restart,
        "暂停自动重启" | "hold restarts" => Hold,
        "恢复自动重启" | "release restarts" => Release,
        _ => {
            for (prefix, action) in [
                ("事件记录", Events),
                ("异常报警", Events),
                ("journal", Events),
                ("events", Events),
                ("查看日志", Logs),
                ("绑定钱包", BindWallet),
                ("bind wallet", BindWallet),
                ("绑定签名器", BindSigner),
                ("bind signer", BindSigner),
                ("余额", Balance),
                ("查询余额", Balance),
                ("balance", Balance),
                ("日志", Logs),
                ("logs", Logs),
                ("show logs", Logs),
                ("安装插件", InstallPlugin),
                ("install plugin", InstallPlugin),
                ("启用插件", Enable),
                ("enable plugin", Enable),
                ("禁用插件", Disable),
                ("disable plugin", Disable),
                ("更换升级见证", ChangeUpgradeWitness),
                ("replace upgrade witness", ChangeUpgradeWitness),
                ("设置告警级别", SetAlertSeverity),
                ("设置告警类型", SetAlertKinds),
                ("设置告警节点", SetAlertNodes),
                ("set alert severity", SetAlertSeverity),
                ("set alert kinds", SetAlertKinds),
                ("set alert nodes", SetAlertNodes),
                ("启用定时升级", SetSchedule),
                ("设置定时升级", SetSchedule),
                ("schedule upgrades", SetSchedule),
                ("预览版本切换", PlanUpgrade),
                ("预览升级", PlanUpgrade),
                ("plan upgrade", PlanUpgrade),
                ("升级到", Upgrade),
                ("切换版本", Upgrade),
                ("upgrade to", Upgrade),
                ("upgrade", Upgrade),
                ("设置 rpc 端口", RpcPort),
                ("设置rpc端口", RpcPort),
                ("开启 rpc", RpcPort),
                ("set rpc port", RpcPort),
                ("设置 p2p 端口", P2pPort),
                ("设置p2p端口", P2pPort),
                ("set p2p port", P2pPort),
                ("启动区块库补验", StartBackfill),
                ("start cache backfill", StartBackfill),
                ("补验区块库", RunBackfill),
                ("backfill cache", RunBackfill),
                ("设置区块库见证", SetCacheWitness),
                ("set cache witness", SetCacheWitness),
                ("设置身份见证", SetIdentityWitness),
                ("set identity witness", SetIdentityWitness),
                ("设置巡检来源", SetInspectionSource),
                ("set inspection source", SetInspectionSource),
                ("设置角色", Duty),
                ("set role", Duty),
                ("添加私链副本", AddReplica),
                ("add lab replica", AddReplica),
                ("创建私链", Lab),
                ("create lab", Lab),
                ("检查 neofs", CheckFs),
                ("诊断 neofs", DiagnoseFs),
                ("diagnose neofs", DiagnoseFs),
                ("check neofs", CheckFs),
                ("启动 neofs", StartFs),
                ("start neofs", StartFs),
                ("停止 neofs", StopFs),
                ("stop neofs", StopFs),
                ("重启 neofs", RestartFs),
                ("restart neofs", RestartFs),
                ("neofs 日志", LogsFs),
                ("neofs logs", LogsFs),
                ("添加 neofs 监控", WatchFs),
                ("watch neofs", WatchFs),
                ("移除 neofs 监控", UnwatchFs),
                ("unwatch neofs", UnwatchFs),
                ("创建节点", Create),
                ("create node", Create),
                ("切换路由", Switch),
                ("创建保护路由", CreateGuardedRoute),
                ("create guarded route", CreateGuardedRoute),
                ("预览保护切换", PlanHandoff),
                ("plan route handoff", PlanHandoff),
                ("切换保护路由", Handoff),
                ("handoff route", Handoff),
                ("路由查询", RouteQuery),
                ("路由余额", RouteBalance),
                ("route balance", RouteBalance),
                ("路由治理", RouteGovernance),
                ("route governance", RouteGovernance),
                ("路由回执", RouteReceipt),
                ("route receipt", RouteReceipt),
                ("route rpc", RouteQuery),
                ("路由异常", RouteIncidents),
                ("route incidents", RouteIncidents),
                ("switch route", Switch),
                ("恢复路由", Recover),
                ("recover route", Recover),
                ("启用路由保护", Guard),
                ("guard route", Guard),
                ("关闭路由保护", Unguard),
                ("unguard route", Unguard),
                ("对比", Compare),
                ("核验区间", AuditBlocks),
                ("共识签名", ConsensusWitnesses),
                ("核验共识签名", ConsensusWitnesses),
                ("dbft seals", ConsensusWitnesses),
                ("区块见证", ConsensusWitnesses),
                ("缓存区块", CacheBlocks),
                ("启用自动缓存", FollowCache),
                ("follow blocks", FollowCache),
                ("关注身份", WatchIdentity),
                ("watch identity", WatchIdentity),
                ("取消身份关注", UnwatchIdentity),
                ("unwatch identity", UnwatchIdentity),
                ("核验区块库", VerifyCache),
                ("verify block cache", VerifyCache),
                ("cache blocks", CacheBlocks),
                ("回放区块", ReplayBlocks),
                ("创建验证副本", CreateVerifiedReplica),
                ("create verified replica", CreateVerifiedReplica),
                ("预览验证副本", PlanVerifiedReplica),
                ("plan verified replica", PlanVerifiedReplica),
                ("replay blocks", ReplayBlocks),
                ("consensus witnesses", ConsensusWitnesses),
                ("立即补验", RunAudit),
                ("run audit", RunAudit),
                ("audit blocks", AuditBlocks),
                ("定位执行分歧", TraceExecution),
                ("trace execution", TraceExecution),
                ("核验交易", AuditTransactions),
                ("audit transactions", AuditTransactions),
                ("compare", Compare),
                ("rpc", Rpc),
            ] {
                if lower == prefix
                    || lower
                        .strip_prefix(prefix)
                        .is_some_and(|r| r.starts_with(' '))
                {
                    return Ok(Intent {
                        action,
                        value: text[prefix.len()..].trim().to_string(),
                    });
                }
            }
            if let Some(lines) = text
                .trim_start_matches("查看")
                .strip_prefix("最近")
                .and_then(|s| s.strip_suffix("行日志"))
            {
                return Ok(Intent {
                    action: Logs,
                    value: lines.trim().into(),
                });
            }
            if let Some(model) = super::model::Local::configured()? {
                return model.interpret(text);
            }
            bail!("无法确定你的意图。可输入「帮助」查看本机指令，或配置本机模型理解自由提问。")
        }
    };
    Ok(Intent {
        action,
        value: String::new(),
    })
}
