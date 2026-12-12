use super::*;

pub(super) enum Scope {
    Checkpoint(Value),
    Indexed(u64),
    Live,
}

pub(super) fn plan(method: &str, params: &mut Value, pin: &ReadRoute) -> Result<Scope> {
    let args = params.as_array_mut().context("Expected array parameters")?;
    let height = match method {
        "getblockcount" | "getbestblockhash" | "eth_chainId" | "eth_blockNumber" => {
            ensure!(args.is_empty(), "This method accepts no parameters");
            return Ok(Scope::Checkpoint(match method {
                "getblockcount" => json!(pin.height.checked_add(1).context("Invalid height")?),
                "getbestblockhash" => json!(pin.block_hash),
                "eth_chainId" => json!(format!("0x{:x}", pin.network_id)),
                _ => json!(format!("0x{:x}", pin.height)),
            }));
        }
        "getblockhash" | "getstateroot" | "getblock" | "getblockheader" => {
            let verbose = matches!(method, "getblock" | "getblockheader");
            ensure!(
                args.len() == 1 || (verbose && args.len() == 2 && args[1].is_boolean()),
                "Use a numeric block height and optional block verbosity"
            );
            args[0]
                .as_u64()
                .context("Use an indexed block height on a guarded route")?
        }
        "eth_getBalance"
        | "eth_getCode"
        | "eth_call"
        | "eth_getTransactionCount"
        | "eth_getBlockByNumber" => {
            let block = method == "eth_getBlockByNumber";
            if !block && args.len() == 1 {
                args.push(json!("latest"));
            }
            ensure!(
                args.len() == 2 && (!block || args[1].is_boolean()),
                "Expected two parameters including a block identifier"
            );
            let tag = &mut args[usize::from(!block)];
            let h = match tag.as_str() {
                Some("latest") => pin.height,
                Some("earliest") => 0,
                _ => quantity(tag).map_err(|_| {
                    anyhow::anyhow!("Use latest, earliest or a hex block height for guarded reads")
                })?,
            };
            *tag = json!(format!("0x{h:x}"));
            h
        }
        "eth_getTransactionReceipt" | "eth_getTransactionByHash" => {
            ensure!(
                args.len() == 1 && hash(&args[0]).is_ok(),
                "Expected one transaction hash"
            );
            return Ok(Scope::Live);
        }
        "getcommittee"
        | "getcandidates"
        | "getnextblockvalidators"
        | "getrawtransaction"
        | "getapplicationlog"
        | "gettransactionheight"
        | "calculatenetworkfee"
        | "getnep17balances"
        | "getunclaimedgas"
        | "validateaddress"
        | "invokefunction"
        | "invokescript" => return Ok(Scope::Live),
        _ => anyhow::bail!(
            "Node-local or pending data cannot be verified through this route. Use direct node RPC"
        ),
    };
    ensure!(
        height <= pin.height,
        "Requested height exceeds the verified checkpoint"
    );
    Ok(Scope::Indexed(height))
}

pub(super) fn validate(method: &str, v: &mut Value, h: u64, pin: &ReadRoute) -> Result<()> {
    let check_hash = |value: &Value| -> Result<String> {
        let block = hash(value)?;
        ensure!(
            (h != pin.height || block == pin.block_hash) && (h != 0 || block == pin.genesis),
            "Unexpected block hash for this checkpoint"
        );
        Ok(block)
    };
    let check_root = |value: &Value| -> Result<String> {
        let root = hash(value)?;
        ensure!(
            h != pin.height || root == pin.state_root,
            "Unexpected state root for this checkpoint"
        );
        Ok(root)
    };
    match method {
        "getblockhash" => *v = json!(check_hash(v)?),
        "getstateroot" => {
            ensure!(
                v["index"].as_u64() == Some(h),
                "Unexpected state root height"
            );
            v["roothash"] = json!(check_root(&v["roothash"])?);
        }
        "eth_getBlockByNumber" => {
            ensure!(quantity(&v["number"])? == h, "Unexpected EVM block number");
            check_hash(&v["hash"])?;
            check_root(&v["stateRoot"])?;
        }
        "getblock" | "getblockheader" if !v.is_string() => {
            ensure!(v["index"].as_u64() == Some(h), "Unexpected block height");
            check_hash(&v["hash"])?;
        }
        _ => {}
    }
    Ok(())
}

// Identical replies could both be stale, pending, or for a different
// transaction. Bind the request and its index to each canonical block.
pub(super) fn confirm_transaction(
    nodes: [&NodeConfig; 2],
    method: &str,
    params: &Value,
    value: &Value,
    pin: &ReadRoute,
    rpc: &Call<'_>,
) -> Result<()> {
    let requested = hash(&params[0])?;
    let receipt = method == "eth_getTransactionReceipt";
    let key = if receipt { "transactionHash" } else { "hash" };
    ensure!(
        hash(&value[key])? == requested,
        "Reply for a different transaction"
    );
    ensure!(
        !receipt || matches!(value["status"].as_str(), Some("0x0" | "0x1")),
        "Invalid transaction status"
    );
    let h = quantity(&value["blockNumber"]).context("Expected a confirmed transaction")?;
    let index = usize::try_from(quantity(&value["transactionIndex"])?)?;
    let block = hash(&value["blockHash"])?;
    ensure!(
        h <= pin.height
            && (h != pin.height || block == pin.block_hash)
            && (h != 0 || block == pin.genesis),
        "Transaction outside the verified chain"
    );
    let mut root = None;
    for node in nodes {
        let body = rpc(
            node,
            "eth_getBlockByNumber",
            json!([format!("0x{h:x}"), false]),
        )?;
        let state = hash(&body["stateRoot"])?;
        ensure!(
            quantity(&body["number"])? == h
                && hash(&body["hash"])? == block
                && hash(&body["transactions"][index])? == requested
                && (h != pin.height || state == pin.state_root)
                && root.as_ref().is_none_or(|prior| prior == &state),
            "Cannot confirm transaction inclusion on both nodes"
        );
        root = Some(state);
    }
    Ok(())
}

// Never copy arbitrary keys or values into journal entries.
pub(super) fn first_difference(mut a: &Value, mut b: &Value) -> String {
    let mut path = "$".to_owned();
    for _ in 0..8 {
        match (a, b) {
            (Value::Array(l), Value::Array(r)) => {
                let Some(i) = l.iter().zip(r).position(|(x, y)| x != y) else {
                    path.push_str(".length");
                    break;
                };
                path.push_str(&format!("[{i}]"));
                a = &l[i];
                b = &r[i];
            }
            (Value::Object(l), Value::Object(r)) => {
                let Some(k) = l
                    .keys()
                    .chain(r.keys())
                    .find(|key| l.get(*key) != r.get(*key))
                else {
                    break;
                };
                path.push('.');
                path.push_str(match k.as_str() {
                    "balance" | "amount" | "asset" | "assethash" | "lastupdatedblock" | "stack"
                    | "value" | "state" | "vmstate" | "gasconsumed" | "gasUsed" | "executions"
                    | "notifications" | "eventname" | "result" | "status" | "logs" | "data"
                    | "topics" | "transactionHash" | "transactions" | "blockHash"
                    | "blockNumber" | "hash" | "roothash" | "stateRoot" | "index" | "type"
                    | "exception" | "address" | "confirmations" | "tx" | "neo" | "gas" | "wei"
                    | "committee" | "candidates" | "next_validators" | "votes" | "public_key"
                    | "transactionIndex" | "eventCount" => k,
                    _ => "*",
                });
                let (Some(x), Some(y)) = (l.get(k), r.get(k)) else {
                    break;
                };
                a = x;
                b = y;
            }
            _ => break,
        }
    }
    path
}
