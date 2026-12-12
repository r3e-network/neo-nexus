use super::*;

pub(super) fn prepare(
    state: &WebState,
    node: &NodeConfig,
    intent: &Intent,
) -> Result<(Operation, String)> {
    let v = intent.value.trim();
    let change = match intent.action {
        RunBackfill | StartBackfill | StopBackfill => {
            use crate::core::block_cache::backfill::{Action, Plan};
            let action = match intent.action {
                RunBackfill => Action::Run,
                StartBackfill => Action::Start,
                _ => Action::Stop,
            };
            let limit = if v.is_empty() {
                None
            } else {
                Some(
                    v.parse()
                        .context("请输入目标高度，例如「补验区块库 128」。")?,
                )
            };
            let plan = Plan::prepare(&state.engine_state().repository, node, action, limit)?;
            let text = plan.summary(node);
            (Operation::Backfill(Box::new(plan)), text)
        }
        RunCacheReview => {
            ensure!(v.is_empty(), "巡检区块库无需参数。");
            ensure!(
                node.status.is_running() && node.rpc_port != 0,
                "请先启动待巡检节点并启用 RPC。"
            );
            let tip = crate::core::block_cache::status(&state.engine_state().repository, node)?
                .context("当前网络没有缓存。")?;
            (Operation::RunCacheReview(tip.magic),format!("复核网络 {} 上至多 8 个已保存检查点，优先复查历史异常。将更新巡检记录和异常限制，不切换路由。",tip.magic))
        }
        SetCacheWitness | ClearCacheWitness => {
            let set = intent.action == SetCacheWitness;
            let repo = state.engine_state().repository;
            ensure!(
                repo.backfill_job(crate::core::block_cache::network(&repo, node)?)?
                    .is_none(),
                "请先停止区块库补验，再调整见证。"
            );
            ensure!(set || v.is_empty(), "解除区块库见证无需参数。");
            let change = crate::core::block_cache::admission::Change::prepare(
                &state.engine_state().repository,
                node,
                set.then_some(v),
            )?;
            let text = change.summary(node);
            (Operation::CacheWitness(Box::new(change)), text)
        }
        FollowCache | UnfollowCache => {
            let mib = if intent.action == FollowCache {
                Some(
                    v.parse()
                        .context("请输入原始区块容量上限，例如「启用自动缓存 512」。")?,
                )
            } else {
                ensure!(v.is_empty(), "关闭自动缓存无需参数。");
                None
            };
            let policy = crate::core::block_cache::PolicyChange::prepare(
                &state.engine_state().repository,
                node,
                mib,
            )?;
            let text = policy.summary();
            (Operation::FollowCache(Box::new(policy)), text)
        }
        CacheBlocks => {
            ensure!(
                node.status.is_running() && node.rpc_port != 0,
                "请先启动源节点并启用 RPC。"
            );
            let count = if v.is_empty() {
                128
            } else {
                v.parse().context("例如「缓存区块 128」。")?
            };
            ensure!((1..=4096).contains(&count), "每轮可追加 1 至 4096 块。");
            let tip = crate::core::block_cache::status(&state.engine_state().repository, node)?;
            let start = tip.as_ref().map_or(0, |t| t.height);
            let repo = state.engine_state().repository;
            let w = repo.cache_witness(crate::core::block_cache::network(&repo, node)?)?;
            let hint = match &w {
                Some(w) => {
                    ensure!(
                        w.node_id != node.id,
                        "本节点是区块库见证，请选择另一节点作为来源。"
                    );
                    let peer = repo.node_by_name_or_id(&w.node_id)?;
                    ensure!(peer.status.is_running(), "区块库见证已停止，请先恢复见证。");
                    format!("逐块与 {} 核对区块哈希和状态根。", peer.name)
                }
                None => "当前使用单节点追加。".into(),
            };
            (Operation::CacheBlocks(count,tip,w.map(Box::new)),format!("从高度 {start} 继续向工作区共享区块库追加至多 {count} 块。读取本节点 RPC，逐块检查签名、链接和交易 Merkle 根。每批独立保存，可重复执行。{hint}"))
        }

        _ => bail!("不支持的区块库操作。"),
    };
    Ok(change)
}
