use super::{
    intent::{Action::*, Intent, HELP},
    model::Local,
};
use crate::{
    catalog::PluginCatalog,
    core::chain_comparison,
    roles::{node_launch_support, role_availability, NodeRole},
    types::{ChainFamily, NodeConfig},
    web::WebState,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

/// Bind a named read to its actual primary, even when started in the workspace.
pub(super) fn named_route(
    state: &WebState,
    selected: Option<&NodeConfig>,
    intent: &Intent,
    active: &dyn Fn() -> bool,
) -> Result<(super::Target, String)> {
    use chain_comparison::{RouteRequest, RouteView};

    let repo = state.engine_state().repository;
    let value = intent.value.trim();
    let (name, args) = value.split_once(char::is_whitespace).unwrap_or((value, ""));
    let args = args.trim();
    let view = match intent.action {
        RouteBalance => {
            ensure!(
                !name.is_empty() && args.split_whitespace().count() <= 1,
                "用法为「路由余额 路由名 [地址]」。"
            );
            Some(RouteView::Balance(args))
        }
        RouteGovernance => {
            ensure!(
                !name.is_empty() && args.is_empty(),
                "用法为「路由治理 路由名」。"
            );
            Some(RouteView::Governance)
        }
        RouteQuery => {
            ensure!(
                !name.is_empty() && !args.is_empty(),
                "用法为「路由查询 路由名 方法 [参数数组]」。"
            );
            None
        }
        _ => anyhow::bail!("需要只读路由查询。"),
    };
    let source = repo.bound_route(name, selected)?;
    let mut target = super::Target::receipt(&source.primary);
    target.receipt_mark = Some(source.mark);
    target.witness = source
        .witness
        .as_ref()
        .map(|node| (node.id.clone(), node.into()));
    let request = RouteRequest::session(active);
    let reply = if let Some(view) = view {
        source.view(&repo, view, request)?["summary"]
            .as_str()
            .context("缺少查询摘要。")?
            .to_owned()
    } else {
        let (method, params) = args.split_once(' ').unwrap_or((args, "[]"));
        let params = serde_json::from_str(params).context("RPC 参数应为 JSON 数组。")?;
        serde_json::to_string_pretty(&source.query(&repo, method, params, request)?)?
    };
    Ok((target, reply))
}

pub(super) fn read(
    state: &WebState,
    selected: Option<&NodeConfig>,
    intent: &Intent,
    active: &dyn Fn() -> bool,
) -> Result<Option<String>> {
    let ws = &state.workspace;
    let repo = state.engine_state().repository;
    let node = || selected.context("请先在下方选择目标节点。");
    let value = intent.value.trim();
    let reply = match intent.action {
        NeoFs => crate::neofs::report(&state.engine_state())?,
        LogsFs => crate::neofs::logs(&state.engine_state(), value)?,
        DiagnoseFs => crate::neofs::diagnose(&state.engine_state(), value)?,
        Help => HELP.into(),
        Labs | ConsensusOverview => {
            use crate::core::consensus::quorum;
            let nodes = ws.list_nodes()?;
            let now = crate::web::time::now_unix();
            let mut readings = std::collections::BTreeMap::new();
            let reports = quorum::display_overview(
                &repo,
                &nodes,
                now,
                (intent.action == Labs).then_some(&mut readings),
            )?;
            if reports.is_empty() {
                return Ok(Some(
                    "尚无托管私链。可输入「创建私链 1」「创建私链 4」或「创建私链 7」。".into(),
                ));
            }
            if intent.action == ConsensusOverview {
                let mut lines = reports.values().map(|r| r.details()).collect::<Vec<_>>();
                lines.push("仅统计托管私链的验证人。进程余量为运行数减门槛，高度按相差至多一块的最大分组统计。两者都不能证明签名或出块正常。选中成员后可用「共识签名 8」核验区块。".into());
                return Ok(Some(crate::redaction::hide_model_locations(&lines.join("\n\n"))));
            }
            let roles = ws.list_node_roles()?;
            let mut batches = std::collections::BTreeMap::<u32, Vec<String>>::new();
            for node in &nodes {
                let Some(member) = readings.get(&node.id) else { continue; };
                let metrics = match &member.reading {
                    Err(reason) => format!("无当前采样 · {reason}"),
                    Ok(sample) => {
                        let peers = sample.peers.map_or_else(|| "未知".into(), |n| n.to_string());
                        let kind = if reports[&member.magic].monitor_enabled { "采样高度" } else { "监控已关闭 · 历史采样高度" };
                        format!("{kind} {} · 连接 {peers} · {} 秒前", sample.height, now - sample.sampled_at_unix)
                    }
                };
                let role = roles.get(&node.id).map_or("unknown", |r| r.slug());
                let rpc = if node.rpc_port == 0 { "未启用" } else { "已启用" };
                batches.entry(member.magic).or_default().push(format!(
                    "{} · {role} · {} · {} · RPC {rpc} · {metrics}",
                    node.name, node.runtime_version, node.status
                ));
            }
            let mut rows = batches
                .into_iter()
                .map(|(magic, lines)| {
                    format!(
                        "{} · {} 个成员\n{}",
                        reports
                            .get(&magic)
                            .map_or_else(|| format!("私链 {magic}"), |r| r.summary()),
                        lines.len(),
                        lines.join("\n")
                    )
                })
                .collect::<Vec<_>>();
            rows.push(
                "选择该组任一成员后，可用「启动私链」「停止私链」或「添加私链副本 安装包ID」。"
                    .into(),
            );
            crate::redaction::hide_model_locations(&rows.join("\n\n"))
        }
        Fleet => {
            let roles = ws.list_node_roles()?;
            let labs = repo.lab_groups()?;
            // This compact list has no sample window or process boundaries.
            // Keep assessments explicitly historical instead of inferring current health.
            let now = crate::web::time::now_unix();
            let health = repo.with_health_snapshot(|view| view.display_health(None))?.into_iter()
                .filter(|h| h.since_unix <= h.evaluated_at_unix && h.evaluated_at_unix <= now)
                .map(|h| (h.node_id, h.state))
                .collect::<std::collections::HashMap<_, _>>();
            let rows = ws
                .list_nodes()?
                .iter()
                .map(|n| {
                    let duty = roles.get(&n.id).map_or("ordinary", |r| r.slug());
                    let chain = labs
                        .get(&n.id)
                        .map_or_else(|| n.network.to_string(), |magic| format!("private {magic}"));
                    let (prefix, seen) = health.get(&n.id)
                        .filter(|&&state| {
                            n.status.is_running() || state != crate::observe::HealthState::Healthy
                        })
                        .map_or(("", "暂无有效评估"), |state| ("历史评估 ", state.label()));
                    format!(
                        "{} · {chain} · {} {} · {duty} · {} · {prefix}{seen}",
                        n.name, n.node_type, n.runtime_version, n.status
                    )
                })
                .collect::<Vec<_>>();
            if rows.is_empty() {
                "工作区尚无节点。请先安装运行版本并创建节点或私链。".into()
            } else {
                crate::redaction::hide_model_locations(&rows.join("\n"))
            }
        }
        Diagnose => {
            let n = node()?;
            let mut v = crate::web::api::diagnosis::diagnose(state, n, active)?;
            let records = repo.chain_progress(Some(&n.id))?;
            let now = crate::web::time::now_unix();
            let disputes = records.iter().filter(|r| r.disputed.is_some()).count();
            let pending = records.iter().filter(|r| r.remaining > 0).count();
            let regressed = records
                .iter()
                .filter(|r| r.last_height < r.high_water)
                .count();
            let monitor = ws.load_rpc_health_monitor_policy()?;
            v["audit"] = json!({
                "sampled_pairs":records.len(),"pairs_with_disputes":disputes,
                "pairs_with_gaps":pending,"pairs_below_high_water":regressed,
                "monitor_enabled":monitor.enabled,
                "execution_reviews":records.iter().filter_map(|r|r.execution_review.as_ref()).take(3).map(|p|json!({"height":p.height,"transaction_index":p.difference_at,"fields":p.fields,"resume_at":p.resume_at})).collect::<Vec<_>>(),
                "oldest_sample_seconds":records.iter().map(|r|now.saturating_sub(r.sampled_at)).max(),
            });
            let mut result = String::new();
            if let Some(last) = repo.node_route_differences(&n.id)? {
                let age = now.saturating_sub(last.observed);
                v["route_differences"] = json!({"unresolved":last.total,"latest_age_seconds":age});
                result.push_str(&format!("路由查询有 {} 项差异待复核，其中 {} 项涉及 {}。最近一次发生在 {age} 秒前，检查点 {}，{} 的 {} 不一致。\n",last.total,last.on_route,last.route,last.height,last.method,last.field));
                let hint = match last.method.as_str() {
                    "route_governance"=>"请对照委员名单、候选票数和下一轮验证人，并复核两端的治理插件配置。",
                    "route_balance" | "getnep17balances" | "getunclaimedgas" => {
                        "请核对资产索引进度和插件版本，在同高时重查。"
                    }
                    "route_receipt" | "eth_getTransactionReceipt"
                    | "eth_getTransactionByHash"
                    | "getapplicationlog"
                    | "getrawtransaction" => {
                        "请核对交易所在区块、交易顺序和执行日志，排查重组或索引滞后。"
                    }
                    "invokefunction" | "invokescript" | "eth_call" => {
                        "请使用相同参数核对合约执行结果、客户端版本和硬分叉配置。"
                    }
                    _ => "请对比对应高度的区块、状态根和客户端输出格式。",
                };
                result.push_str(&format!(
                    "{hint} 输入「路由异常 {}」查看记录。\n",
                    last.route
                ));
            }
            let capacity = crate::core::consensus::quorum::for_node(&repo, &n.id, now)?;
            let review = match crate::core::block_cache::network(&repo, n) {
                Ok(magic) => repo.cache_review(&n.id, magic)?,
                Err(_) => None,
            };
            if let Some(row) = &review {
                v["cache_review"] = row.incident();
            }
            if let Some(report) = &capacity {
                v["lab_capacity"] = report.counts();
            }
            if let Some(local) = Local::configured()? {
                match local.explain(&v) {
                    Ok(reply) => result.push_str(&format!("本机模型分析（供核对）\n{reply}\n\n")),
                    Err(_) => result.push_str("本机模型暂时不可用，以下为本机采样和规则诊断。\n"),
                }
            }
            result.push_str(&format!(
                "{} · {} {} · {} · {}\n",
                n.name, n.node_type, n.runtime_version, n.network, n.status
            ));
            if let Some(report) = capacity {
                result.push_str(&format!(
                    "{}\n输入「共识概览」检查各验证人，或用「共识签名 8」核对近期区块。\n",
                    report.summary()
                ));
            }
            if let Some(row) = review {
                result.push_str(&format!("{}\n", row.summary()));
            }
            if !records.is_empty() {
                result.push_str(&format!("历史核验 · {} 组记录 · {disputes} 组有分歧 · {pending} 组待补验 · {regressed} 组高度回退。请查「核验进度」。\n", records.len()));
                if disputes > 0 {
                    result.push_str("优先检查「分歧记录」。当前链头一致也不能排除历史分歧。\n");
                }
                for p in records.iter().filter_map(|r|r.execution_review.as_ref()).take(3){
                    let peer=if p.nodes[0]==n.id{&p.nodes[1]}else{&p.nodes[0]};
                    result.push_str(&format!("{} 可只读复查「定位执行分歧 {} {} {peer}」。\n",p.summary(),p.height,p.difference_at.unwrap_or(p.resume_at)));
                }
                if (pending > 0 || disputes > 0) && !monitor.enabled {
                    result.push_str("后台监控已关闭。可启用 RPC 监控，或确认「立即补验 副本名」执行一次核验。\n");
                }
            }
            if let Some(actions) = v["recommended_checks"].as_array() {
                for action in actions {
                    // A recommendation is an object naming the tool that
                    // answers it. A bare string is still read, so a report
                    // produced before that shape existed still renders.
                    let Some(text) = action
                        .get("text")
                        .and_then(Value::as_str)
                        .or_else(|| action.as_str())
                    else {
                        continue;
                    };
                    result.push_str(&format!("• {text}\n"));
                }
            }
            result.push_str(&serde_json::to_string_pretty(&json!({"runtime_change":v["runtime_change"],"progress":v["progress"],"health":v["health"],"consensus":v["consensus"],"logs":v["logs"],"role":v["role"],"signer_bound":v["signer_bound"]}))?);
            result
        }
        UpgradeSchedule=>{
            ensure!(value.is_empty(),"定时升级策略无需参数。");
            super::schedule::report(&repo)?
        }
        UpgradeReview=>{
            ensure!(value.is_empty(),"升级验收无需参数。");
            chain_comparison::upgrade::report(&repo,node()?,false)?["summary"].as_str().context("缺少升级验收信息。")?.to_owned()
        }
        VersionHistory | PlanRollback | PlanUpgrade => {
            use crate::core::runtime_change::{history,Plan};
            ensure!(intent.action==PlanUpgrade||value.is_empty(),"版本历史或预览回退无需参数。");
            let output=if intent.action==VersionHistory {history(&repo,node()?,false)?} else {
                Plan::prepare(&repo,node()?,(intent.action==PlanUpgrade).then_some(value))?.preview()?
            };
            output["summary"].as_str().context("缺少版本详情。")?.to_owned()
        }
        Runtimes => {
            let entries = ws
                .list_runtime_installations()?
                .into_iter()
                .map(|r| {
                    format!(
                        "{} · {} {} · {}\nSHA-256 {}",
                        r.package_id,
                        r.node_type,
                        r.version,
                        if r.signature_verified {
                            "已验签"
                        } else {
                            "未验签"
                        },
                        r.sha256
                    )
                })
                .collect::<Vec<_>>();
            if entries.is_empty() {
                "暂无已安装版本，请在 Runtimes 中安装。".into()
            } else {
                entries.join("\n")
            }
        }
        Logs => {
            let n = node()?;
            let (count, filter) = value.split_once(' ').unwrap_or((value, ""));
            let count = if count.is_empty() {
                50
            } else {
                count
                    .parse::<usize>()
                    .context("请使用「日志 30」或「日志 30 error」。")?
            };
            let max_lines = crate::web::api::hermes_tools::MAX_LOG_LINES;
            ensure!(
                (1..=max_lines).contains(&count),
                "请选择 1 至 {max_lines} 行日志。"
            );
            let path = crate::supervisor::log_path_for(state.workspace_child_dir("logs"), n);
            let snapshot = crate::logs::LogReader::redacted_snapshot(path, 65536)
                .map_err(|_| anyhow::anyhow!("无法读取日志，请检查日志目录和读取权限。"))?;
            if !snapshot.exists {
                return Ok(Some("该节点还没有日志文件，无法检索日志。".to_string()));
            }
            if snapshot.holds_no_complete_line() {
                return Ok(Some("最近 64 KiB 窗口内没有完整行：日志最后一行超过窗口大小，无法检索匹配；请在日志页查看或等该行写完后再试。".to_string()));
            }
            if snapshot.lines.is_empty() {
                return Ok(Some("日志文件为空，没有可检索的行。".to_string()));
            }
            let query = filter.trim().to_lowercase();
            let mut lines = snapshot.lines.iter().map(String::as_str)
                .rev()
                .filter(|s| query.is_empty() || s.to_lowercase().contains(&query))
                .take(count)
                .collect::<Vec<_>>();
            lines.reverse();
            let window = if snapshot.truncated {
                "日志较大，仅检索文件末尾 64 KiB；"
            } else {
                ""
            };
            format!(
                "{window}最近 64 KiB 内匹配 {} 行，已脱敏\n{}",
                lines.len(),
                crate::redaction::hide_model_locations(&lines.join("\n"))
            )
        }
        Plugins => {
            let n = node()?;
            let states = ws.list_plugin_states(&n.id)?;
            let packages = ws.list_plugin_installations(&n.id)?;
            let mut rows = Vec::new();
            for p in PluginCatalog.for_node_type(n.node_type) {
                let enabled = states.iter().any(|s| s.plugin_id == p.id && s.enabled);
                let status = if !crate::plugins::plugin_toggle_changes_launch(n.node_type, p.id)
                {
                    if n.rpc_port > 0 {
                        "由 RPC 端口决定 · 当前开启"
                    } else {
                        "由 RPC 端口决定 · 当前关闭"
                    }
                } else if crate::plugins::ensure_plugin_configuration_supported(n.node_type, p.id)
                    .is_err()
                {
                    "由客户端管理"
                } else if enabled {
                    "启用"
                } else {
                    "关闭"
                };
                rows.push(format!("{} · {status} · {}", p.id, p.description));
                if let Some(pkg) = packages.iter().find(|pkg| pkg.plugin_id == p.id) {
                    rows.push(format!(
                        "  已安装 {} 个文件 · 包 SHA-256 {} · 加载状态待核实",
                        pkg.installed_files, pkg.sha256
                    ));
                }
            }
            if rows.is_empty() {
                format!("{} 没有可配置的插件。", n.node_type)
            } else {
                format!("{} 的启动配置\n{}", n.name, rows.join("\n"))
            }
        }
        Roles => {
            let n = node()?;
            let mut rows = vec![format!(
                "{} · 当前职责 {}",
                n.node_type,
                ws.load_node_role(&n.id)?.map_or("普通节点", |r| r.label())
            )];
            for role in NodeRole::ALL {
                let reason = role_availability(n.node_type, role)
                    .reason()
                    .or_else(|| node_launch_support(n, role).reason());
                rows.push(format!(
                    "{} · {}",
                    role.slug(),
                    reason.unwrap_or(if role.requires_signer() {
                        "需要绑定签名身份和链上资格"
                    } else {
                        "可配置"
                    })
                ));
            }
            rows.push("委员会成员由链上选举决定。NeoFS 存储节点需独立客户端，Oracle 访问 NeoFS 不代表提供存储服务。".into());
            rows.join("\n")
        }
        Signers => {
            let registry = state.custody().registry();
            let current = selected
                .map(|n| ws.load_node_signer_key(&n.id))
                .transpose()?
                .flatten();
            let mut rows = vec![current.map_or_else(
                || "未选择节点或未绑定签名器。".to_string(),
                |k| format!("当前绑定 {} / {}", k.backend_id, k.key_id),
            )];
            for profile in registry.profiles() {
                let backend = registry.backend(&profile.id)?;
                let caps = backend.capabilities();
                let ready = backend.signing_ready();
                let mut roles = Vec::new();
                if registry.console_backend_id() == Some(profile.id.as_str()) {
                    roles.push("控制台");
                }
                if registry.relay_backend_id() == Some(profile.id.as_str()) {
                    roles.push("公共中继");
                }
                let route = if roles.is_empty() {
                    "仅显式绑定".to_string()
                } else {
                    roles.join(" + ")
                };
                rows.push(format!(
                    "{} · {} · {} · {} · N3 交易 {} · N3 共识 {} · Neo X 交易 {}{}",
                    profile.id,
                    profile.label,
                    profile.kind,
                    route,
                    ready && caps.neo_n3_transaction,
                    ready && caps.neo_n3_consensus,
                    ready && caps.neox_transaction,
                    if ready { "" } else { " · 签名身份未就绪" }
                ));
            }
            if rows.len() == 1 {
                rows.push("工作台没有配置签名后端。".into());
            } else if selected.is_some_and(|n|n.node_type==crate::types::NodeType::NeoRs){
                rows.push("以上为签名接口能力。neo-rs 0.24.0 可独立加载专用单账户本地钱包执行原生 dBFT 或状态根验证，须先关闭 RPC。输入「支持的角色」检查当前节点。".into());
            }
            rows.join("\n")
        }
        Wallets => {
            let bindings = ws.list_all_node_wallets()?;
            let rows = ws
                .list_neo_wallet_profiles()?
                .into_iter()
                .map(|p| {
                    format!(
                        "{} · {} · {} · 加密账户 {}/{} · {}",
                        p.id,
                        p.label,
                        p.primary_address,
                        p.encrypted_account_count,
                        p.account_count,
                        bindings.iter().find(|(_, id)| id == &p.id).map_or(
                            "未绑定",
                            |(n, _)| if selected.is_some_and(|node| node.id == *n) {
                                "当前节点"
                            } else {
                                n.as_str()
                            }
                        )
                    )
                })
                .collect::<Vec<_>>();
            if rows.is_empty() {
                "暂无钱包档案。".into()
            } else {
                rows.join("\n")
            }
        }
        AlertStatus=>{
            ensure!(value.is_empty(),"告警投递无需参数。");
            crate::web::alert_status::report(&repo,selected.map(|n|n.id.as_str()))?["summary"].as_str().context("缺少投递状态。")?.to_owned()
        }
        Policy => {
            let monitor = ws.load_rpc_health_monitor_policy()?;
            let policy = ws.load_watchdog_policy()?;
            let holds = ws.held_node_ids()?;
            format!("工作区采样 {} · 间隔 {} 秒\n进程退出自动重启 {} · 最多 {} 次 · 延迟 {} 至 {} 秒\n已暂停自动重启的节点数 {}{}",monitor.enabled,monitor.interval_seconds,policy.enabled,policy.max_restart_attempts,policy.base_delay.as_secs(),policy.max_delay.as_secs(),holds.len(),selected.map_or(String::new(),|n|format!("\n{} 暂停状态 {}",n.name,holds.contains(&n.id))))
        }
        Routes => format!(
            "创建保护路由 路由名 见证节点 [备用节点] · 预览保护切换 路由名 新目标 · 切换保护路由 路由名 新目标\n\
             双节点核验可用「路由余额 路由名 [公开地址]」「路由治理 路由名」「路由回执 路由名」。输入「路由异常 路由名」查看差异。\n{}",
            serde_json::to_string_pretty(&repo.read_routes()?)?
        ),
        PlanHandoff=>{
            let args=value.split_whitespace().collect::<Vec<_>>();
            ensure!(args.len()==2,"用法为「预览保护切换 路由名 新目标」。");
            let plan=chain_comparison::ProtectedPlan::handoff(&repo,args[0],node()?,&repo.node_by_name_or_id(args[1])?)?;
            format!("仅预览，尚未实时核验或变更路由。\n{}",plan.summary())
        }
        RouteIncidents => {
            let reports = repo.route_incidents(value)?;
            if reports.is_empty() {
                "这条路由没有待复核的查询差异记录。".into()
            } else {
                format!(
                    "{} 条查询差异待复核。请检查节点版本与索引，核验对应区块，并重试相同查询。\n{}",
                    reports.len(),
                    serde_json::to_string_pretty(&reports)?
                )
            }
        }
        PlanVerifiedReplica => {
            crate::core::block_cache::replica::Replica::parse(&repo, node()?, value)?.summary()
        }
        ReplicaReport => crate::core::block_cache::replica::report(&repo, node()?)?["summary"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        CacheReview => {
            let n = node()?;
            let magic = crate::core::block_cache::network(&repo, n)?;
            let review=repo.cache_review(&n.id,magic)?;
            let mut text=review.as_ref().map(|r|r.summary()).unwrap_or_else(||"当前节点没有区块库巡检记录。缓存区块后可输入「巡检区块库」。".into());
            if let Some(pin)=repo.cache_conflict(magic)?{
                text.push_str(&format!("\n{}",pin.summary()));
            }
            if let Some(value)=crate::core::block_cache::review::combined(&repo,magic,review.as_ref())?{
                text.push_str(&format!("\n{}",serde_json::to_string_pretty(&value)?));
            }
            text
        }
        VerifyCache => {
            let height = if value.is_empty() {
                None
            } else {
                Some(value.parse().context("请输入检查点高度。")?)
            };
            crate::core::block_cache::verify(&repo, node()?, height)?.summary()
        }
        CacheBackfill=>{
            ensure!(value.is_empty(),"查看区块库补验进度无需参数。");
            crate::core::block_cache::backfill::overview(&repo,node()?)?["summary"].as_str().context("缺少补验进度。")?.to_owned()
        }
        BlockCache => {
            let policy = crate::core::block_cache::Follow::describe(&repo, node()?)?;
            let summary=match crate::core::block_cache::status(&repo,node()?)? {
                Some(tip)=>format!("{}\n可用「缓存区块 128」继续追加。用「预览验证副本 新节点名 安装包ID」查看一次性创建与核验方案。在同网络的空白 neo-go 或 neo-rs 节点上用「回放区块 {}」离线导入。Rust 节点请先启用 State 角色。启动后输入「核验区块库」检查区块和状态根。",tip.summary(),tip.height),
                None=>"当前网络没有缓存。选择运行中的 N3 节点，输入「缓存区块 128」。".into()
            };
            let verification=crate::core::block_cache::admission::overview(&repo,node()?)?;
            let witness=verification["summary"].as_str().context("缺少见证说明。")?;
            format!("{summary}\n{policy}\n{witness}\n用「区块库补验进度」查看逐块补验，用「区块库巡检记录」查看后台检查结果，或用「巡检区块库」立即复核。")
        }
        InspectionSource=>{
            ensure!(value.is_empty(),"请先选择节点，再输入「巡检来源」。");
            crate::core::inspection::overview(&repo,node()?)?["summary"].as_str().context("缺少巡检来源摘要。")?.to_owned()
        }
        ConsensusMonitor => {
            ensure!(value.is_empty(),"请选择目标后输入「签名巡检」。");
            let report=crate::core::consensus::monitor::status(&repo,node()?,crate::web::time::now_unix())?;
            report["summary"].as_str().context("缺少签名巡检摘要。")?.to_owned()
        }
        ConsensusWitnesses => {
            let mut args = value.split_whitespace();
            let usage =
                "示例「共识签名 8」或「共识签名 8 500」。仅核验已出块的见证，数量 1 至 16。";
            let count = args
                .next()
                .map(str::parse)
                .transpose()
                .context(usage)?
                .unwrap_or(8);
            let end = args.next().map(str::parse).transpose().context(usage)?;
            ensure!(args.next().is_none(), "{usage}");
            match crate::web::api::diagnosis::consensus_witnesses(state, node()?, count, end){
                Ok(report)=>format!("{}\n{}",report.summary(),serde_json::to_string_pretty(&report)?),
                Err(e) if e.is::<crate::core::consensus::monitor::WaitingForBlock>()=>e.to_string(),
                Err(e)=>return Err(e),
            }
        }
        AuditProgress => {
            let monitor = ws.load_rpc_health_monitor_policy()?;
            let records = repo.chain_progress(selected.map(|n| n.id.as_str()))?;
            let nodes = repo.list_nodes()?;
            let now = crate::web::time::now_unix();
            let mut lines = vec![if monitor.enabled {
                format!("RPC 监控已开启 · 采样间隔 {} 秒。显示最多 100 组已采样记录，不代表整条链已经验证。", monitor.interval_seconds)
            } else {
                "RPC 监控已关闭，补验暂停。以下为最后保存的历史记录。".to_owned()
            }];
            if records.is_empty() {
                lines.push(
                    "尚无采样记录。请检查监督服务、RPC 监控和同一网络上的两个运行节点。".to_owned(),
                );
            }
            for record in records {
                let [a, b] = &record.nodes;
                let first = nodes.iter().find(|n| n.id == *a);
                let second = nodes.iter().find(|n| n.id == *b);
                let age = now.saturating_sub(record.sampled_at);
                lines.push(format!("{} ↔ {} · 网络 {} · {} 秒前 · 共同高度 {} · 历史最高 {} · 上轮补验 {} · 待补验 {}",
                    first.map_or(a.as_str(),|n|&n.name),second.map_or(b.as_str(),|n|&n.name),
                    record.network_id,age,record.last_height,record.high_water,record.last_retried,record.remaining));
                if ![first, second]
                    .into_iter()
                    .all(|n| n.is_some_and(|n| n.status.is_running() && n.rpc_port > 0))
                {
                    lines.push("暂停。请确认两个节点都在运行且已启用 RPC。".into());
                } else if monitor.enabled
                    && age > monitor.interval_seconds.saturating_mul(3).max(30)
                {
                    lines.push("采样记录较旧。请检查事件记录、监督服务和当前网络。".into());
                }
                if record.last_height < record.high_water {
                    lines.push("共同高度回退。请检查链重组或同步进度，等待两端追平。".into());
                }
                if record.last_missing > 0 {
                    lines.push(format!(
                        "上轮 {} 个高度证据不足。请检查状态服务、历史保留和 RPC 超时。",
                        record.last_missing
                    ));
                }
                if let Some(span) = record.disputed {
                    lines.push(format!(
                        "{}–{} 存在未解决的历史分歧，请查「分歧记录」。",
                        span.from, span.through
                    ));
                }
                if let Some(check) = &record.execution_review {
                    lines.push(check.summary());
                    if record.execution_reviews_pending > 1 {
                        lines.push(format!("另有 {} 项执行结果待复核，巡检将按高度逐项处理。",record.execution_reviews_pending - 1));
                    }
                }
                if let Some(gap) = record.next_range {
                    let (source, peer) = if selected.is_some_and(|n| &n.id == b) {
                        (b, a)
                    } else {
                        (a, b)
                    };
                    if gap.from <= record.last_height {
                        lines.push(format!("首段 {}–{}。选择 {source} 后可只读检查「核验区间 {} {} {peer}」，或确认「立即补验 {peer}」推进核验。",
                            gap.from,gap.through,gap.from,gap.through.min(record.last_height).min(gap.from.saturating_add(63))));
                    } else {
                        lines.push(format!(
                            "首段 {}–{} 超出当前共同高度，等待两端同步。",
                            gap.from, gap.through
                        ));
                    }
                }
            }
            lines.join("\n")
        }
        Disputes => {
            let records = repo.open_chain_disputes(selected.map(|n| n.id.as_str()))?;
            if records.is_empty() {
                "当前范围没有待复核的后台分歧记录。请同时核对监控开关、采样时间和事件记录。".into()
            } else {
                let mut lines = vec![
                    "以下为最近更新的待复核分歧，最多显示 20 组。后台监控会在复查通过后更新记录。"
                        .to_owned(),
                ];
                for record in &records {
                    let height = record.height;
                    if let Some(check) = &record.execution_review {
                    lines.push(check.summary());
                    if record.execution_reviews_pending > 1 {
                        lines.push(format!("另有 {} 项执行结果待复核，巡检将按高度逐项处理。",record.execution_reviews_pending - 1));
                    }
                }
                    let end = record.review_end();
                    let [a, b] = &record.nodes;
                    let (source, peer) = if selected.is_some_and(|n| &n.id == b) {
                        (b, a)
                    } else {
                        (a, b)
                    };
                    lines.push(format!(
                        "网络 {} · 待复核至 {} · 起始高度 {height} · 选择 {source} 后输入「核验区间 {height} {end} {peer}」",record.network_id,record.through
                    ));
                }
                lines.push(serde_json::to_string_pretty(&records)?);
                lines.join("\n")
            }
        }
        IdentityMonitor => crate::core::identity::status(&repo, node()?)?["summary"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        Identity => identity_summary(crate::web::api::diagnosis::inspect_identity(state, node()?, chain_comparison::RouteRequest::session(active))?)?,
        Events => {
            use crate::web::pages::events::journal_text;
            let limit = if value.trim().is_empty() {
                20
            } else {
                let limit = value
                    .trim()
                    .parse::<usize>()
                    .context("请使用「事件记录」或「事件记录 50」。")?;
                ensure!((1..=100).contains(&limit), "请选择 1 至 100 条事件记录。");
                limit
            };
            let mut filter = crate::events::RuntimeEventFilter::new(None, "", limit);
            filter.node_id = selected.map(|n| n.id.clone());
            let rows = ws
                .list_events(filter)?
                .into_iter()
                .map(|e| {
                    format!(
                        "#{} · {} · {} · {}\n{}",
                        e.id,
                        e.severity.label(),
                        e.kind.label(),
                        journal_text(e.node_name.as_deref().unwrap_or("workspace")),
                        journal_text(&e.message)
                    )
                })
                .collect::<Vec<_>>();
            if rows.is_empty() {
                "未找到事件。".into()
            } else {
                rows.join("\n")
            }
        }
        AuditBlocks | AuditTransactions | TraceExecution => {
            let mut args = value.split_whitespace();
            let usage =
                "示例「核验区间 100 120 副本名」、「核验交易 105 8 副本名」或「定位执行分歧 105 0 副本名」。交易从索引 0 开始。";
            let from = args.next().context(usage)?.parse::<u64>().context(usage)?;
            let second = args.next().context(usage)?;
            let peer = args.collect::<Vec<_>>().join(" ");
            ensure!(!peer.is_empty(), "{usage}");
            let (through, offset) = if intent.action == AuditBlocks {
                (second.parse().context(usage)?, None)
            } else {
                (from, Some(second.parse().context(usage)?))
            };
            let window = chain_comparison::Window::selection(from,through,offset,intent.action==TraceExecution)?;
            let report = chain_comparison::InteractivePair {
                repo: &repo,
                labs: &repo.lab_groups()?,
                nodes: &repo.list_nodes()?,
                left: node()?,
                right: &repo.node_by_name_or_id(&peer)?,
                request: chain_comparison::RouteRequest::session(active),
            }.audit(window)?;
            format!(
                "{}\n{}",
                report.summary(),
                serde_json::to_string_pretty(&report.json()?)?
            )
        }
        Compare => {
            let other = repo.node_by_name_or_id(value)?;
            let report = chain_comparison::InteractivePair {
                repo: &repo,
                labs: &repo.lab_groups()?,
                nodes: &[],
                left: node()?,
                right: &other,
                request: chain_comparison::RouteRequest::session(active),
            }.compare(None)?;
            format!(
                "{}\n{}",
                report.summary(),
                serde_json::to_string_pretty(&report)?
            )
        }
        Governance => crate::core::identity::governance(&repo, node()?, active)?,
        Rpc | Height | Committee => {
            let n = node()?;
            ensure!(
                n.status.is_running() && n.rpc_port != 0,
                "请先启动节点并启用 RPC。"
            );
            let (method, params) = match intent.action {
                Height if n.node_type.family() == ChainFamily::NeoX => ("eth_blockNumber", "[]"),
                Height => ("getblockcount", "[]"),
                Committee => ("getcommittee", "[]"),
                _ => value.split_once(' ').unwrap_or((value, "[]")),
            };
            use crate::core::node_chain::{ChainQueryError, ConsoleReply, TelemetryProbe};
            let endpoint = crate::rpc_health::node_rpc_endpoint(n);
            let current = chain_comparison::RouteRequest::session(active).guarding(repo.node_verifier(n)?);
            let probe = TelemetryProbe::new(&endpoint, n.node_type.family(), &current);
            let failure = |err| match err {
                ChainQueryError::RateLimited { .. } => anyhow::anyhow!("RPC 已限流，请稍后重试。"),
                ChainQueryError::Unreachable(_) => anyhow::anyhow!("无法连接节点，请检查 RPC 状态。"),
                ChainQueryError::Unexpected(_) => anyhow::anyhow!("没有可用的 RPC 回复，请检查只读方法和参数。"),
            };
            let response = probe.console(
                method, serde_json::from_str(params).context("RPC 参数应为 JSON 数组。")?,
                Duration::from_secs(5),
            );
            ensure!(current(), "目标节点或会话已变化，请重新查询。");
            let mut result = response.map_err(failure)?;
            if intent.action == Committee {
                result = json!(crate::chain_state::public_key_list(&result, "getcommittee")
                    .map_err(failure)?);
            }
            if intent.action == Height {
                let height = if n.node_type.family() == ChainFamily::NeoX {
                    crate::observe::neox::hex_quantity(&result)
                } else {
                    let count = crate::observe::neo_n3::block_count(&result);
                    if crate::observe::neo_n3::saturated_count(n.node_type, count.as_ref()) {
                        return Ok(Some("neo-rs 的区块计数已饱和，无法确定最新区块索引。请按区块哈希核对链头。".into()));
                    }
                    crate::web::node_diagnosis::block_index_from_count(n, count.as_ref())
                }
                .context("无法判断当前区块高度。")?;
                format!("{} · 最新区块高度 {height}（本地读数，未核验网络）", n.name)
            } else {
                ConsoleReply::render_chat(method, result, super::ANSWER_CHARS).map_err(failure)?
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(reply))
}

fn identity_summary(mut data: Value) -> Result<String> {
    let mut lines = Vec::new();
    if let Some(height) = data["height"].as_u64() {
        let mode = match (
            data["paired"].as_bool(),
            data["state_root_verified"].as_bool(),
        ) {
            (Some(true), Some(true)) => "双节点核验通过，区块、名单和状态根一致。",
            (Some(true), _) => "两端区块和名单一致，未取得完整的状态根证据。",
            _ => "本次使用单个来源。可用「设置身份见证 节点名」交叉核验。",
        };
        lines.push(format!("N3 链上身份 · 高度 {height}。{mode}"));
        if let Some(source) = data.get_mut("source").and_then(Value::as_object_mut) {
            source.remove("stamp");
            source.remove("generation");
        }
        let describe = |label: &str, value: &Value| {
            let count = value["count"]
                .as_u64()
                .map_or_else(|| "名单不可用".to_owned(), |n| format!("{n} 个成员"));
            let status = match value["includes_bound_key"].as_bool() {
                Some(true) => "绑定公钥在列",
                Some(false) => "绑定公钥未在列",
                None => "无法确认绑定身份",
            };
            format!("{label} · {count} · {status}")
        };
        lines.push(describe("委员会", &data["committee"]));
        lines.push(describe("下一轮验证人", &data["validators"]));
        if let Some(roles) = data["designations"].as_object() {
            for (role, value) in roles {
                lines.push(describe(role, value));
            }
        }
        lines.push("成员资格无法证明本机已签名或服务正常。本次查询不更新巡检记录。".into());
    } else if let Some(height) = data["initial_height"].as_u64() {
        lines.push(format!(
            "Neo X 链上身份 · 高度 {height}。已核对网络和创世块。验证人资格需要另外核验。"
        ));
    }
    lines.push(serde_json::to_string_pretty(&data)?);
    Ok(lines.join("\n"))
}
