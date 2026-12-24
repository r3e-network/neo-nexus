use super::*;

pub(super) enum Scope {
    Checkpoint(Value),
    Indexed(u64),
    Live,
}

pub(super) enum Plan<'a> {
    Checkpoint(&'a str),
    Indexed(u64),
    EvmBlock {
        position: usize,
        number: Option<u64>,
    },
    Live,
}

// Static request checks precede any replica read. Keep parameters untouched
// for the incident fingerprint until both tips have established the pin.
pub(super) fn plan<'a>(method: &'a str, params: &Value) -> Result<Plan<'a>> {
    let args = params.as_array().context("Expected array parameters")?;
    Ok(match method {
        "getblockcount" | "getbestblockhash" | "eth_chainId" | "eth_blockNumber" => {
            ensure!(args.is_empty(), "This method accepts no parameters");
            Plan::Checkpoint(method)
        }
        "getblockhash" | "getstateroot" | "getblock" | "getblockheader" => {
            let verbose = matches!(method, "getblock" | "getblockheader");
            ensure!(
                args.len() == 1 || (verbose && args.len() == 2 && args[1].is_boolean()),
                "Use a numeric block height and optional block verbosity"
            );
            Plan::Indexed(
                args[0]
                    .as_u64()
                    .context("Use an indexed block height on a guarded route")?,
            )
        }
        "eth_getBalance"
        | "eth_getCode"
        | "eth_call"
        | "eth_getTransactionCount"
        | "eth_getBlockByNumber" => {
            let block = method == "eth_getBlockByNumber";
            ensure!(
                (!block && args.len() == 1)
                    || (args.len() == 2 && (!block || args[1].is_boolean())),
                "Expected two parameters including a block identifier"
            );
            let position = usize::from(!block);
            let number = match args.get(position) {
                None => None,
                Some(tag) => match tag.as_str() {
                    Some("latest") => None,
                    Some("earliest") => Some(0),
                    _ => Some(quantity(tag).map_err(|_| {
                        anyhow::anyhow!(
                            "Use latest, earliest or a hex block height for guarded reads"
                        )
                    })?),
                },
            };
            Plan::EvmBlock { position, number }
        }
        "eth_getTransactionReceipt" | "eth_getTransactionByHash" => {
            ensure!(
                args.len() == 1 && hash(&args[0]).is_ok(),
                "Expected one transaction hash"
            );
            Plan::Live
        }
        "getrawtransaction" | "getapplicationlog" | "gettransactionheight" => {
            ensure!(
                args.first().and_then(n3_transaction_id).is_some(),
                "Expected a transaction or block hash"
            );
            Plan::Live
        }
        "getcommittee"
        | "getcandidates"
        | "getnextblockvalidators"
        | "calculatenetworkfee"
        | "getnep17balances"
        | "getunclaimedgas"
        | "validateaddress"
        | "invokefunction"
        | "invokescript" => Plan::Live,
        _ => anyhow::bail!(
            "Node-local or pending data cannot be verified through this route. Use direct node RPC"
        ),
    })
}

impl Plan<'_> {
    pub(super) fn at(self, params: &mut Value, pin: &ReadRoute) -> Result<Scope> {
        let height = match self {
            Self::Checkpoint(method) => {
                return Ok(Scope::Checkpoint(match method {
                    "getblockcount" => {
                        json!(pin.height.checked_add(1).context("Invalid height")?)
                    }
                    "getbestblockhash" => json!(pin.block_hash),
                    "eth_chainId" => json!(format!("0x{:x}", pin.network_id)),
                    _ => json!(format!("0x{:x}", pin.height)),
                }));
            }
            Self::Indexed(height) => height,
            Self::EvmBlock { position, number } => {
                let height = number.unwrap_or(pin.height);
                let args = params.as_array_mut().context("Expected array parameters")?;
                let tag = json!(format!("0x{height:x}"));
                if let Some(slot) = args.get_mut(position) {
                    *slot = tag;
                } else {
                    args.push(tag);
                }
                height
            }
            Self::Live => return Ok(Scope::Live),
        };
        ensure!(
            height <= pin.height,
            "Requested height exceeds the verified checkpoint"
        );
        Ok(Scope::Indexed(height))
    }
}

fn checked_block_hash(value: &Value, h: u64, pin: &ReadRoute) -> Result<String> {
    let block = hash(value)?;
    ensure!(
        (h != pin.height || block == pin.block_hash) && (h != 0 || block == pin.genesis),
        "Unexpected block hash for this checkpoint"
    );
    Ok(block)
}

// Validate the encoding, not the block contents. Decode only the last
// quartet to enforce canonical padding without allocating a second payload.
fn encoded_bytes(raw: &str) -> bool {
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    let bytes = raw.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return false;
    }
    let (body, tail) = bytes.split_at(bytes.len() - 4);
    body.iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
        && STANDARD.decode_slice(tail, &mut [0; 3]).is_ok()
}

/// Called on equal replies only. Disagreements still go through the
/// checkpoint recheck and the incident journal, even for malformed replies.
pub(super) fn validate_agreement(
    method: &str,
    params: &Value,
    value: &Value,
    pin: &ReadRoute,
) -> Result<()> {
    match method {
        "getnep17balances" => validate_nep17_balances(value, &params[0], pin.height)?,
        "getblock" | "getblockheader" | "getrawtransaction" => {
            validate_n3_object(method, params, value, pin)?;
        }
        "gettransactionheight" => ensure!(
            value
                .as_u64()
                .is_some_and(|height| height <= pin.height && u32::try_from(height).is_ok()),
            "Invalid transaction height at this checkpoint"
        ),
        "getapplicationlog" => {
            let requested =
                n3_transaction_id(&params[0]).context("Invalid application log identifier")?;
            // A transaction can also carry its containing block. Check both
            // identifiers, but only a block-only log can match by block hash.
            let transaction = log_hash(value, "txid", "txId")?;
            let block = log_hash(value, "blockhash", "blockHash")?;
            ensure!(
                transaction
                    .or(block)
                    .is_some_and(|id| id.eq_ignore_ascii_case(requested))
                    && value["error"].is_null()
                    && value["executions"].as_array().is_some_and(|items| {
                        items
                            .iter()
                            .all(|entry| entry.is_object() && entry["error"].is_null())
                    }),
                "Invalid application log or unexpected identifier"
            );
        }
        "invokefunction" | "invokescript" => ensure!(
            value["error"].is_null()
                && (value["state"] == "FAULT"
                    || (value["state"] == "HALT" && value["exception"].is_null()))
                && value["stack"].is_array(),
            "Invalid invocation result"
        ),
        _ => {}
    }
    Ok(())
}

fn log_hash<'a>(value: &'a Value, key: &str, alias: &str) -> Result<Option<&'a str>> {
    if value.get(key).is_none() && value.get(alias).is_none() {
        return Ok(None);
    }
    let id = n3_transaction_id(&value[key]).context("Invalid application log hash")?;
    ensure!(
        value.get(alias).is_none_or(
            |other| n3_transaction_id(other).is_some_and(|h| h.eq_ignore_ascii_case(id))
        ),
        "Conflicting application log hashes"
    );
    Ok(Some(id))
}

fn validate_n3_object(method: &str, params: &Value, value: &Value, pin: &ReadRoute) -> Result<()> {
    if let Some(raw) = value.as_str() {
        // N3's transaction verbosity flag also accepts JSON values with
        // C# boolean coercion. In particular the string "false" is truthy.
        let raw_allowed = params.get(1).is_none_or(|v| match v {
            Value::Null => true,
            Value::Bool(flag) => !flag,
            Value::Number(n) => n.as_f64() == Some(0.0),
            Value::String(s) => s.is_empty(),
            _ => false,
        });
        ensure!(
            raw_allowed && encoded_bytes(raw),
            "Invalid raw or unexpected non-verbose N3 response"
        );
        return Ok(());
    }
    ensure!(
        value.is_object() && value["error"].is_null(),
        "Invalid N3 response"
    );
    if method == "getrawtransaction" {
        ensure!(
            n3_transaction_id(&params[0])
                .zip(n3_transaction_id(&value["hash"]))
                .is_some_and(|(requested, returned)| requested.eq_ignore_ascii_case(returned)),
            "Unexpected transaction hash"
        );
    } else {
        let h = params[0].as_u64().context("Missing block height")?;
        ensure!(
            value["index"].as_u64() == Some(h),
            "Unexpected block height"
        );
        checked_block_hash(&value["hash"], h, pin)?;
    }
    Ok(())
}

pub(super) fn validate(method: &str, v: &mut Value, h: u64, pin: &ReadRoute) -> Result<()> {
    let check_root = |value: &Value| -> Result<String> {
        let root = hash(value)?;
        ensure!(
            h != pin.height || root == pin.state_root,
            "Unexpected state root for this checkpoint"
        );
        Ok(root)
    };
    match method {
        "getblockhash" => *v = json!(checked_block_hash(v, h, pin)?),
        "getstateroot" => {
            ensure!(
                v["index"].as_u64() == Some(h),
                "Unexpected state root height"
            );
            v["roothash"] = json!(check_root(&v["roothash"])?);
        }
        "eth_getBlockByNumber" => {
            ensure!(quantity(&v["number"])? == h, "Unexpected EVM block number");
            checked_block_hash(&v["hash"], h, pin)?;
            check_root(&v["stateRoot"])?;
        }
        _ => {}
    }
    Ok(())
}

// The public read accepts either a Base58 N3 address or its display hash.
// Compare the decoded account bytes, never a textual address prefix.
fn nep17_account(value: &Value) -> Option<[u8; 20]> {
    let text = value.as_str()?;
    if text.len() == 34 {
        return crate::wallet::crypto::neo_address_payload(text)?[1..]
            .try_into()
            .ok();
    }
    let hash = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    if hash.len() != 40 {
        return None;
    }
    let mut bytes = crate::wallet::crypto::hex_bytes(hash)?;
    bytes.reverse();
    bytes.try_into().ok()
}

/// Equal malformed replies cannot close a recorded balance dispute. Keep
/// amounts as decimal digits so balances larger than u64 survive unchanged.
fn validate_nep17_balances(result: &Value, requested: &Value, height: u64) -> Result<()> {
    if let Some(address) = result.get("address") {
        ensure!(
            nep17_account(requested)
                .is_some_and(|expected| nep17_account(address) == Some(expected)),
            "Invalid or different account in NEP-17 balance response"
        );
    }
    let valid = result["error"].is_null()
        && result["balance"].as_array().is_some_and(|balances| {
            balances.iter().all(|entry| {
                let amount = &entry["amount"];
                entry["error"].is_null()
                    && (amount.is_u64()
                        || amount.as_str().is_some_and(|s| {
                            !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
                        }))
                    && entry.get("lastupdatedblock").is_none_or(|block| {
                        block
                            .as_u64()
                            .is_some_and(|n| n <= height && n <= u64::from(u32::MAX))
                    })
            })
        });
    ensure!(
        valid,
        "Invalid NEP-17 balance response at the verified checkpoint"
    );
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
