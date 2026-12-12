use super::*;
use crate::core::chain_comparison;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Sample {
    pub height: u64,
    pub genesis: String,
    pub block: String,
    pub transfer: Transfer,
    pub balance: u128,
    pub base: u128,
    pub contract: Option<String>,
    pub output: String,
}

pub(crate) fn quantity(value: &Value) -> Result<u128> {
    let digits = value
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .filter(|s| {
            !s.is_empty()
                && (s.len() == 1 || !s.starts_with('0'))
                && s.bytes().all(|b| b.is_ascii_hexdigit())
        })
        .context("Neo X RPC 返回了无效数量。")?;
    u128::from_str_radix(digits, 16).context("Neo X 数量超出可表示范围。")
}

fn hash(value: &Value) -> Result<String> {
    let text = value.as_str().context("缺少区块哈希。")?;
    ensure!(
        text.strip_prefix("0x")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
        "区块哈希无效。"
    );
    Ok(text.to_ascii_lowercase())
}

fn code_hash(value: &Value) -> Result<Option<String>> {
    let hex = value
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .context("缺少 Neo X 代码或执行结果。")?;
    if hex.is_empty() {
        return Ok(None);
    }
    ensure!(
        hex.bytes().all(|b| b.is_ascii_hexdigit()) && hex.len().is_multiple_of(2),
        "Neo X 返回了无效字节。"
    );
    Ok(Some(wire::digest(&decode_request_hex(hex)?)))
}

impl Sample {
    pub(super) fn check_block(&self, node: &NodeConfig, root: Option<&str>) -> Result<()> {
        let block = call_read_only_rpc(
            &node_rpc_endpoint(node),
            ChainFamily::NeoX,
            "eth_getBlockByNumber",
            json!([format!("0x{:x}", self.height), false]),
            Duration::from_secs(4),
        )
        .map_err(|_| anyhow::anyhow!("无法再次核对 Neo X 节点状态。"))?;
        ensure!(
            quantity(&block["number"])? == u128::from(self.height)
                && hash(&block["hash"])? == self.block,
            "预演区块已变化，请重新预演。"
        );
        if let Some(expected) = root {
            ensure!(
                hash(&block["stateRoot"])? == expected,
                "预演高度的状态根已变化，请核对两端数据。"
            );
        }
        Ok(())
    }
    pub(super) fn read(
        node: &NodeConfig,
        sender: Address,
        to: Address,
        amount: u128,
        chain: u64,
    ) -> Result<Self> {
        ensure!(
            node.node_type.family() == ChainFamily::NeoX
                && node.status.is_running()
                && node.rpc_port != 0,
            "请选择已启用 RPC 的 Neo X 节点。"
        );
        let (reported, height, genesis) = chain_comparison::chain_identity(node, None)?;
        ensure!(reported == chain, "签名密钥与当前 Neo X 网络 ID 不同。");
        // EIP-1559 binds chain ID, not genesis. An isolated copy using a
        // public chain ID would produce publicly replayable signatures.
        use crate::types::Network;
        if node.network == Network::Private {
            ensure!(
                [Network::Mainnet, Network::Testnet]
                    .iter()
                    .all(|n| chain != crate::config::neox_chain_id(*n, None)
                        && crate::config::neox_genesis_hash(*n) != Some(genesis.as_str())),
                "私链不能使用 Neo X 公网的链 ID 或创世区块进行签名。"
            );
        }
        let start = std::time::Instant::now();
        let client = crate::chain_state::ReadOnlyRpc::new(Duration::from_secs(4));
        let endpoint = node_rpc_endpoint(node);
        let rpc = |method: &str, params: Value| {
            let remaining = Duration::from_secs(10)
                .checked_sub(start.elapsed())
                .filter(|d| !d.is_zero())
                .context("Neo X 预演超时。")?;
            client
                .read(
                    &endpoint,
                    ChainFamily::NeoX,
                    method,
                    params,
                    remaining.min(Duration::from_secs(4)),
                )
                .map_err(|_| anyhow::anyhow!("{method} 失败，请检查节点同步、余额和 RPC 支持。"))
        };
        ensure!(
            rpc("eth_syncing", json!([]))? == false,
            "节点尚未完成同步，请等待同步完成再预演。"
        );
        let sender = sender.display();
        let target = to.display();
        let tag = format!("0x{height:x}");
        let header = rpc("eth_getBlockByNumber", json!([tag, false]))?;
        ensure!(
            quantity(&header["number"])? == height as u128,
            "区块高度不匹配。"
        );
        let block = hash(&header["hash"])?;
        let base = quantity(&header["baseFeePerGas"])?;
        let tip = quantity(&rpc("eth_maxPriorityFeePerGas", json!([]))?)?;
        let suggested = quantity(&rpc("eth_gasPrice", json!([]))?)?;
        let price = suggested.max(base.checked_add(tip).context("单价溢出。")?);
        ensure!(price > 0, "节点未提供有效的费用估算。");
        let nonce = u64::try_from(quantity(&rpc(
            "eth_getTransactionCount",
            json!([sender, "pending"]),
        )?)?)?;
        let balance = quantity(&rpc("eth_getBalance", json!([sender, "pending"]))?)?;
        ensure!(nonce < u64::MAX, "此地址的 Nonce 已达到上限。");
        ensure!(
            amount
                .checked_add(price.checked_mul(21_000).context("手续费溢出。")?)
                .is_some_and(|min| min <= balance),
            "可用余额不足以覆盖转账金额和手续费上限。"
        );
        let contract = code_hash(&rpc("eth_getCode", json!([target, tag]))?)?;
        let mut call = json!({"from":sender,"to":target,"value":format!("0x{amount:x}"),
            "maxFeePerGas":format!("0x{price:x}"),"maxPriorityFeePerGas":format!("0x{tip:x}"),"data":"0x"});
        let gas = u64::try_from(quantity(&rpc("eth_estimateGas", json!([call, tag]))?)?)?;
        ensure!(
            gas >= 21_000 && gas as u128 <= quantity(&header["gasLimit"])?,
            "转账 Gas 限额超出区块范围。"
        );
        let fee = price.checked_mul(gas.into()).context("手续费溢出。")?;
        ensure!(
            amount
                .checked_add(fee)
                .is_some_and(|total| total <= balance),
            "可用余额不足以覆盖转账金额和手续费上限。"
        );
        call["gas"] = json!(format!("0x{gas:x}"));
        let output = code_hash(&rpc("eth_call", json!([call, tag]))?)?.unwrap_or_default();
        let end = rpc("eth_getBlockByNumber", json!([tag, false]))?;
        ensure!(
            quantity(&end["number"])? == u128::from(height) && hash(&end["hash"])? == block,
            "预演期间区块发生重组，请重试。"
        );
        Ok(Self {
            height,
            genesis,
            block,
            base,
            balance,
            contract,
            output,
            transfer: Transfer {
                chain,
                nonce,
                tip,
                price,
                gas,
                to,
                amount,
            },
        })
    }

    pub(super) fn cross_check(
        &self,
        repo: &Repository,
        node: &NodeConfig,
        peer: &NodeConfig,
        sender: Address,
        reviewed_height: u64,
    ) -> Result<String> {
        let tx = &self.transfer;
        let result = (|| {
            ensure!(
                peer.id != node.id
                    && peer.rpc_port != node.rpc_port
                    && peer.network == node.network
                    && repo.node_by_name_or_id(&peer.id)? == *peer,
                "独立核验节点或其配置已变化。"
            );
            chain_comparison::verify_review_interval(node, peer, reviewed_height, self.height)?;
            let other = Self::read(peer, sender, tx.to, tx.amount, tx.chain)?;
            ensure!(
                self == &other,
                "两台 Neo X 节点的区块、Nonce、可用余额、费用、代码或执行结果不一致。"
            );
            let proof = chain_comparison::compare(
                &repo.lab_groups()?,
                node,
                peer,
                Some(self.height),
                Duration::from_secs(8),
            )?;
            ensure!(
                proof.verified()
                    && proof.left.tip == self.height
                    && proof.right.tip == self.height
                    && proof.left.block_hash == self.block
                    && proof.left.genesis == self.genesis
                    && proof.network_id == tx.chain,
                "无法核对 Neo X 状态根。{}",
                proof.summary()
            );
            chain_comparison::verify_open_dispute(repo, node, peer, &proof)?;
            proof.left.state_root.context("缺少状态根。")
        })();
        if let Err(e) = &result {
            use crate::events::{EventKind, EventSeverity, NewRuntimeEvent};
            let _ = repo.record_event(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::ChainComparisonChanged,
                severity: EventSeverity::Warning,
                message: format!(
                    "Neo X transaction cross-check with {} at {} stopped. {e}",
                    peer.id, self.height
                ),
            });
        }
        result
    }
}
