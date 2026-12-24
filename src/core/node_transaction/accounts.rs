//! Shared account validation for direct and witnessed read-only queries.
use super::*;
use crate::repository::Repository;

pub(crate) fn n3_account(
    repo: &Repository,
    node: &NodeConfig,
    address: &str,
) -> Result<(String, String)> {
    let address = if address.is_empty() {
        let id = repo
            .load_node_wallet(&node.id)?
            .context("请指定 N3 地址或先为读取目标绑定钱包档案。")?;
        repo.list_neo_wallet_profiles()?
            .into_iter()
            .find(|p| p.id == id)
            .context("找不到绑定的钱包档案。")?
            .primary_address
    } else {
        address.to_owned()
    };
    let payload =
        crate::wallet::crypto::neo_address_payload(&address).context("无效的 N3 地址。")?;
    let hash = format!(
        "0x{}",
        hex_encode(&payload[1..].iter().rev().copied().collect::<Vec<_>>())
    );
    Ok((address, hash))
}

pub(crate) fn n3_balances(
    account: &str,
    read: impl Fn(Value) -> Result<Value>,
) -> Result<(String, String)> {
    let balance = |asset: Asset| -> Result<String> {
        let result =
            read(json!([asset.contract(),"balanceOf",[{"type":"Hash160","value":account}]]))?;
        ensure!(
            result["error"].is_null()
                && result["state"] == "HALT"
                && result["exception"].is_null()
                && result["stack"].as_array().is_some_and(|s| s.len() == 1)
                && result["stack"][0]["error"].is_null()
                && result["stack"][0]["type"] == "Integer",
            "余额查询未返回有效整数。"
        );
        let value = result["stack"][0]["value"]
            .as_str()
            // The decimal parser checks the remaining digits but accepts a leading sign.
            .filter(|s| s.as_bytes().first().is_some_and(u8::is_ascii_digit))
            .and_then(|s| s.parse::<i64>().ok())
            .context("余额超出范围。")?;
        Ok(format_amount(asset, value))
    };
    Ok((balance(Asset::Neo)?, balance(Asset::Gas)?))
}
