//! Read-only account and receipt queries. Never send a pasted hash to a model.
use super::{html, WebState};
use crate::{
    chain_state::{ChainQueryError, TelemetryProbe},
    core::{
        chain_comparison::{application_gas, chain_identity_while, matches_application_log},
        node_transaction::{
            accounts::{n3_account, n3_balances},
            neox,
        },
    },
    rpc_health::node_rpc_endpoint,
    types::{ChainFamily, NodeConfig},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

fn network(state: &WebState, node: &NodeConfig, current: &dyn Fn() -> bool) -> Result<String> {
    let labs = state.engine_state().repository.lab_groups()?;
    let (id, tip, _) = chain_identity_while(node, labs.get(&node.id).copied(), Some(current))?;
    Ok(format!(
        "{} · {} · 网络 ID {id} · 查询前高度 {tip}",
        node.name, node.network
    ))
}

fn rpc(probe: &TelemetryProbe<'_>, method: &str, params: Value) -> Result<Value> {
    probe
        .console(method, params, Duration::from_secs(5))
        .map_err(|error| match error {
            ChainQueryError::RateLimited { .. } => {
                anyhow::anyhow!("{method} 查询已限流，请稍后重试。")
            }
            _ => anyhow::anyhow!("{method} 查询失败，请核对网络、索引和 RPC 配置。"),
        })
}

fn fixed_hex(value: &str, len: usize) -> bool {
    value
        .strip_prefix("0x")
        .is_some_and(|body| body.len() == len && body.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub(super) fn balance(
    state: &WebState,
    node: &NodeConfig,
    value: &str,
    current: &dyn Fn() -> bool,
) -> Result<String> {
    let endpoint = node_rpc_endpoint(node);
    let probe = TelemetryProbe::new(&endpoint, node.node_type.family(), current);
    match node.node_type.family() {
        ChainFamily::NeoN3 => {
            let (address, hash) = n3_account(&state.engine_state().repository, node, value)?;
            let header = network(state, node, current)?;
            let (neo, gas) = n3_balances(&hash, |params| rpc(&probe, "invokefunction", params))?;
            Ok(format!(
                "{header}\n{address}\n{neo} NEO · {gas} GAS\n余额为逐项读取，可能跨区块。"
            ))
        }
        ChainFamily::NeoX => {
            let value = neox::checked_address(value)?;
            let header = network(state, node, current)?;
            let result = rpc(&probe, "eth_getBalance", json!([value, "latest"]))?;
            let raw = neox::quantity(&result)?;
            Ok(format!(
                "{header}\n{value}\n{} GAS · {raw} wei",
                neox::format_gas(raw)
            ))
        }
    }
}

pub(super) fn receipt_form(id: &str, ticket: &str) -> String {
    format!(
        r#"<form method="post" action="/assistant" class="assistant-compose" autocomplete="off">
        <input type="hidden" name="node" value="{}">
        <input type="hidden" name="lookup_ticket" value="{ticket}">
        <label class="field"><span>公开交易哈希</span><input name="lookup" required pattern="0x[0-9a-fA-F]{{64}}" maxlength="66" placeholder="0x…" autocomplete="off"></label>
        <div class="actions"><button type="submit" class="btn primary">查询交易回执</button>{}</div></form>"#,
        html::escape(id),
        html::pending_marker("正在查询…")
    )
}

pub(super) fn receipt(
    state: &WebState,
    node: &NodeConfig,
    id: &str,
    current: &dyn Fn() -> bool,
) -> Result<String> {
    ensure!(fixed_hex(id, 64), "请提供带 0x 前缀的公开交易哈希。");
    let header = network(state, node, current)?;
    // The identity reads need no transaction hash. Recheck the process
    // before each request that discloses it, including method retries.
    let endpoint = node_rpc_endpoint(node);
    let probe = TelemetryProbe::new(&endpoint, node.node_type.family(), current);
    let read = |method: &str, params| rpc(&probe, method, params);
    let matches = |value: &Value| value.as_str().is_some_and(|s| s.eq_ignore_ascii_case(id));
    let detail = match node.node_type.family() {
        ChainFamily::NeoN3 => {
            let tx = read("getrawtransaction", json!([id, true]))?;
            if tx.is_null() {
                return Ok(format!(
                    "{header}\n交易 {id}\n该节点未找到这笔交易。请核对网络和交易哈希。"
                ));
            }
            ensure!(matches(&tx["hash"]), "节点返回了另一笔交易。");
            let count = match tx.get("confirmations") {
                None if tx["blockhash"].is_null() => 0,
                // The chain may have advanced since the identity check.
                Some(n) => n
                    .as_u64()
                    .filter(|&count| count <= u64::from(u32::MAX) + 1)
                    .context("交易确认次数无效。")?,
                None => anyhow::bail!("节点提供了区块，但缺少确认次数。"),
            };
            if count == 0 {
                ensure!(tx["blockhash"].is_null(), "交易区块与确认次数矛盾。");
                "节点识别了该交易，尚无确认信息。".to_owned()
            } else {
                let block = tx["blockhash"]
                    .as_str()
                    .filter(|v| fixed_hex(v, 64))
                    .context("缺少确认区块。")?;
                // A failed application-log read used to fall back to whatever
                // vmstate the transaction object carried and report success
                // without the consistency checks. The failure is now named and
                // no result is inferred from unverified data.
                let status = match read("getapplicationlog", json!([id])) {
                    Err(error) => format!("执行日志读取失败（{error}），无法确认执行结果"),
                    Ok(log) => {
                        ensure!(
                            matches_application_log(&log, id, block),
                            "应用日志与交易或区块不匹配。"
                        );
                        let [exec] = log["executions"]
                            .as_array()
                            .context("缺少交易执行记录。")?
                            .as_slice()
                        else {
                            anyhow::bail!("交易执行记录数量不符。")
                        };
                        ensure!(exec["trigger"] == "Application", "应用日志不属于交易执行。");
                        // Older nodes omit these details on a simple status read.
                        ensure!(
                            exec.get("stack").is_none_or(Value::is_array)
                                && exec.get("notifications").is_none_or(Value::is_array)
                                && exec
                                    .get("gasconsumed")
                                    .is_none_or(|v| application_gas(v).is_some()),
                            "应用日志的执行详情无效，无法确认执行结果。"
                        );
                        ensure!(
                            exec["vmstate"] != "HALT" || exec["exception"].is_null(),
                            "执行成功标记与异常信息矛盾。"
                        );
                        ensure!(
                            tx.get("vmstate").is_none_or(|s| s == &exec["vmstate"]),
                            "交易状态与执行日志矛盾。"
                        );
                        match exec["vmstate"].as_str() {
                            Some("HALT") => "执行成功".to_string(),
                            Some("FAULT") => "执行失败".to_string(),
                            _ => "缺少执行结果，请检查 ApplicationLogs".to_string(),
                        }
                    }
                };
                format!(
                    "单节点报告已确认 {count} 次 · {status}\n区块 {block}\n未独立核验区块归属。"
                )
            }
        }
        ChainFamily::NeoX => {
            let tx = read("eth_getTransactionReceipt", json!([id]))?;
            if tx.is_null() {
                "该节点暂无交易回执。请检查网络和交易是否已被打包。".to_owned()
            } else {
                ensure!(matches(&tx["transactionHash"]), "回执与请求的交易不匹配。");
                let block = tx["blockHash"]
                    .as_str()
                    .filter(|v| fixed_hex(v, 64))
                    .context("缺少回执区块。")?;
                let status = match tx["status"].as_str() {
                    Some("0x1") => "执行成功",
                    Some("0x0") => "执行失败",
                    _ => "缺少执行结果",
                };
                format!("{status}\n区块 {block}")
            }
        }
    };
    Ok(format!("{header}\n交易 {id}\n{detail}"))
}
