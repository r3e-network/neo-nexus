use super::*;

pub(super) fn read(
    nodes: [&NodeConfig; 2],
    id: &str,
    pin: &ReadRoute,
    rpc: &Call<'_>,
) -> Result<(Sample, Sample)> {
    let [a, b] = nodes;
    match a.node_type.family() {
        ChainFamily::NeoN3 => Ok((n3(a, id, pin, rpc)?, n3(b, id, pin, rpc)?)),
        ChainFamily::NeoX => {
            let method = "eth_getTransactionReceipt";
            let args = json!([id]);
            let left = rpc(a, method, args.clone())?;
            let right = rpc(b, method, args.clone())?;
            if !left.is_null() && left == right {
                compare::confirm_transaction(nodes, method, &args, &left, pin, rpc)?;
            }
            Ok((evm(left, id, pin)?, evm(right, id, pin)?))
        }
    }
}

fn absent() -> Sample {
    Sample::new(
        json!({"status":"not_found"}),
        "两台节点均未返回回执。请检查网络和打包进度，暂时无法判断交易结果。".into(),
    )
}

fn confirmed(
    id: &str,
    height: u64,
    index: usize,
    block: &str,
    pin: &ReadRoute,
    (success, gas, events): (bool, u64, usize),
) -> Result<Sample> {
    let count = pin
        .height
        .checked_sub(height)
        .and_then(|n| n.checked_add(1))
        .context("交易高度超出核验范围。")?;
    let (status, label) = if success {
        ("success", "执行成功")
    } else {
        ("failed", "执行失败")
    };
    Ok(Sample{
        data:json!({"status":status,"transactionHash":id,"blockNumber":height,"blockHash":block,
            "transactionIndex":index,"confirmations":count,"gasUsed":gas.to_string(),"eventCount":events}),
        execution:None,
        summary:format!("{label} · 已确认 {count} 次 · 事件 {events} 条\n区块 {height} · 交易索引 {index}\n区块哈希 {block}")
    })
}

fn n3(node: &NodeConfig, id: &str, pin: &ReadRoute, rpc: &Call<'_>) -> Result<Sample> {
    let tx = rpc(node, "getrawtransaction", json!([id, true]))?;
    if tx.is_null() {
        return Ok(absent());
    }
    ensure!(hash(&tx["hash"])? == id, "节点返回了另一笔交易。");
    if tx["blockhash"].is_null()
        && tx
            .get("confirmations")
            .is_none_or(|n| n.as_u64() == Some(0))
    {
        return Ok(Sample::new(
            json!({"status":"unconfirmed"}),
            "两台节点均识别了交易，尚无区块确认。".to_owned(),
        ));
    }
    let block = hash(&tx["blockhash"])?;
    // A fixed tip and a positive confirmation count imply one possible height.
    let expected_height = tx["confirmations"]
        .as_u64()
        .and_then(|count| count.checked_sub(1))
        .and_then(|distance| pin.height.checked_sub(distance))
        .context("确认次数与核验高度不符。")?;
    let h = rpc(node, "gettransactionheight", json!([id]))?
        .as_u64()
        .context("缺少交易高度。")?;
    ensure!(h == expected_height, "确认次数与核验高度不符。");
    let (canonical, _) = block_at(node, h, rpc, false)?;
    ensure!(
        block == canonical
            && (h != pin.height || block == pin.block_hash)
            && (h != 0 || block == pin.genesis),
        "交易区块不属于核验链。"
    );
    let root = n3_root_at(node, h, rpc)?.context("缺少交易区块的状态根。")?;
    ensure!(
        h != pin.height || root == pin.state_root,
        "交易区块不属于核验链。"
    );
    let body = rpc(node, "getblock", json!([h, true]))?;
    ensure!(
        body["index"].as_u64() == Some(h) && hash(&body["hash"])? == block,
        "交易区块与索引不符。"
    );
    let txs = body["tx"].as_array().context("缺少区块交易列表。")?;
    let mut found = None;
    for (index, item) in txs.iter().enumerate() {
        if hash(item.get("hash").unwrap_or(item))? == id {
            ensure!(found.replace(index).is_none(), "区块重复列出同一交易。");
        }
    }
    let index = found.context("区块没有包含指定交易。")?;
    let log = rpc(node, "getapplicationlog", json!([id]))
        .context("无法读取执行信息，请检查 ApplicationLogs。")?;
    let result = execution::n3(log, id, &block).context("交易执行信息不完整或与请求不符。")?;
    let state = if result.success { "HALT" } else { "FAULT" };
    ensure!(
        tx.get("vmstate").is_none_or(|s| s == state),
        "交易状态与执行日志矛盾。"
    );
    let events = result.events.as_array().context("缺少执行事件。")?.len();
    let mut sample = confirmed(
        id,
        h,
        index,
        &block,
        pin,
        (result.success, result.gas, events),
    )?;
    sample.execution = Some(json!({"stack":result.stack,"logs":result.events}));
    sample.data["stateRoot"] = json!(root);
    Ok(sample)
}

fn evm(value: Value, id: &str, pin: &ReadRoute) -> Result<Sample> {
    if value.is_null() {
        return Ok(absent());
    }
    let h = quantity(&value["blockNumber"])?;
    let index = usize::try_from(quantity(&value["transactionIndex"])?)?;
    let block = hash(&value["blockHash"])?;
    let exec = execution::receipt_fields(&value, id, h, &block, index)
        .context("Neo X 交易回执或事件无效，请核对交易、区块和日志索引。")?;
    let mut sample = confirmed(id, h, index, &block, pin, exec)?;
    // Preserve all EVM receipt fields for strict comparison, including
    // cumulative gas and contract address. Never display raw log payloads.
    sample.execution = Some(value);
    Ok(sample)
}
