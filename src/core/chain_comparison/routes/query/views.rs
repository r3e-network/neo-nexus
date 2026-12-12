//! One verified boundary and one journal decision for an entire account,
//! governance or transaction query. No fallback to a single node.
use super::*;
use crate::core::node_transaction::{
    accounts::{n3_account, n3_balances},
    neox,
};
mod receipts;

pub(crate) enum RouteView<'a> {
    Balance(&'a str),
    Governance,
    Receipt {
        hash: &'a str,
        expected: Option<&'a ReadRoute>,
    },
}

struct Sample {
    data: Value,
    // Execution stack and event contents are compared locally only.
    execution: Option<Value>,
    summary: String,
}

impl Sample {
    fn new(data: Value, summary: String) -> Self {
        Self {
            data,
            summary,
            execution: None,
        }
    }
}

pub(crate) fn protected_view(repo: &Repository, name: &str, view: RouteView<'_>) -> Result<Value> {
    let prior = repo.read_route(name)?.context("未找到只读路由。")?;
    let guard = prior
        .guard
        .as_ref()
        .context("此查询需要双节点保护。请先添加独立见证节点。")?;
    let nodes = repo.list_nodes()?;
    let find = |id: &str| {
        nodes
            .iter()
            .find(|n| n.id == id)
            .context("保护成员缺失，请检查路由。")
    };
    let current = find(&prior.node_id)?;
    let witness = find(&guard.witness_id)?;
    let pair = [current, witness];
    let family = current.node_type.family();
    let (method, subject, account) = match view {
        RouteView::Balance(address) => match family {
            ChainFamily::NeoN3 => {
                let (address, hash) = n3_account(repo, current, address)?;
                ("route_balance", address, Some(hash))
            }
            ChainFamily::NeoX => ("route_balance", neox::checked_address(address)?, None),
        },
        RouteView::Governance => {
            ensure!(family == ChainFamily::NeoN3, "治理概览仅适用于 N3。");
            ("route_governance", String::new(), None)
        }
        RouteView::Receipt { hash: id, expected } => {
            if let Some(start) = expected {
                ensure!(
                    start.name == prior.name
                        && start.node_id == prior.node_id
                        && start.guard == prior.guard
                        && start.network_id == prior.network_id
                        && start.genesis == prior.genesis
                        && prior.height >= start.height,
                    "路由成员或网络已变化，请重新打开回执表单。"
                );
            }
            ensure!(
                id.starts_with("0x") && id.len() == 66,
                "请提供带 0x 前缀的公开交易哈希。"
            );
            ("route_receipt", hash(&json!(id))?, None)
        }
    };
    let (pin, witness_tip, audits) = verified_pin(repo, &prior, pair)?;
    let live = !(family == ChainFamily::NeoX && matches!(view, RouteView::Balance(_)));
    ensure!(
        !live || witness_tip == pin.height,
        "该查询要求目标与见证同高，请在同步后重试。"
    );
    let rpc = bounded_rpc(Duration::from_secs(12));
    let (left, right) = match view {
        RouteView::Balance(_) => {
            let read = |node| balance(node, &subject, account.as_deref(), pin.height, &rpc);
            (read(current)?, read(witness)?)
        }
        RouteView::Governance => (governance(current, &rpc)?, governance(witness, &rpc)?),
        RouteView::Receipt { .. } => receipts::read(pair, &subject, &pin, &rpc)?,
    };
    recheck(&pin, pair, live, &rpc)?;
    let delta = if left.data != right.data {
        Some(first_difference(&left.data, &right.data))
    } else if left.execution != right.execution {
        Some(first_difference(
            &left.execution.unwrap_or_default(),
            &right.execution.unwrap_or_default(),
        ))
    } else {
        None
    };
    let request_id = Sha256::digest(serde_json::to_vec(&(
        &current.id,
        &witness.id,
        method,
        &subject,
    ))?);
    repo.finish_route_read(
        &prior,
        &pin,
        pair,
        &audits,
        (method, &request_id, delta.as_deref()),
    )?;
    if let Some(field) = delta {
        anyhow::bail!(
            "路由 {name} 在高度 {} 的 {field} 结果不一致，已拒绝返回。请查看「路由异常 {name}」。",
            pin.height
        );
    }
    let summary = format!(
        "双节点核验通过 · {name} · 网络 {} · 高度 {}\n读取 {}（{}） · 见证 {}（{}）\n{}",
        pin.network_id,
        pin.height,
        current.name,
        current.node_type,
        witness.name,
        witness.node_type,
        left.summary
    );
    Ok(
        json!({"route":name,"target":current.id,"witness":witness.id,"network_id":pin.network_id,
        "checkpoint":pin.height,"block_hash":pin.block_hash,"state_root":pin.state_root,
        "assurance":if live{"paired_stable_tip"}else{"paired_indexed"},
        "method":method,"result":left.data,"summary":summary}),
    )
}

fn balance(
    node: &NodeConfig,
    address: &str,
    account: Option<&str>,
    height: u64,
    rpc: &Call<'_>,
) -> Result<Sample> {
    if let Some(account) = account {
        let (neo, gas) = n3_balances(account, |params| rpc(node, "invokefunction", params))?;
        Ok(Sample::new(
            json!({"address":address,"neo":neo,"gas":gas}),
            format!("{address}\n{neo} NEO · {gas} GAS"),
        ))
    } else {
        let raw = neox::quantity(&rpc(
            node,
            "eth_getBalance",
            json!([address, format!("0x{height:x}")]),
        )?)?;
        let gas = neox::format_gas(raw);
        Ok(Sample::new(
            json!({"address":address,"wei":raw.to_string(),"gas":gas}),
            format!("{address}\n{gas} GAS · {raw} wei"),
        ))
    }
}

fn governance(node: &NodeConfig, rpc: &Call<'_>) -> Result<Sample> {
    use crate::chain_state::{parse_candidates, public_key_list, GovernanceSnapshot};
    let keys = |method| {
        public_key_list(&rpc(node, method, json!([]))?, method)
            .map_err(|e| anyhow::anyhow!("{}", e.message()))
    };
    let committee = keys("getcommittee")?;
    let next_validators = keys("getnextblockvalidators")?;
    let votes = rpc(node, "getcandidates", json!([]))?;
    ensure!(
        votes
            .as_array()
            .is_some_and(|xs| xs.iter().all(|c| c.get("votes").is_some())),
        "候选人缺少票数，无法交叉核验。"
    );
    let mut candidates =
        parse_candidates(&votes).map_err(|e| anyhow::anyhow!("{}", e.message()))?;
    candidates.sort_by(|a, b| {
        b.votes
            .cmp(&a.votes)
            .then_with(|| a.public_key.cmp(&b.public_key))
    });
    let snapshot = GovernanceSnapshot {
        committee,
        next_validators,
        candidates,
    };
    Ok(Sample::new(
        json!(snapshot),
        crate::core::identity::governance_summary(&snapshot),
    ))
}
