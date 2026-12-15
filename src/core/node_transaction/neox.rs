//! Reviewed Neo X transfers. Only native GAS and empty calldata are supported.
use super::*;
use crate::core::node_signer::NodeSignerRoute;
pub(crate) use estimate::quantity;
use estimate::Sample;
use k256::ecdsa::VerifyingKey;
use wire::{Address, Transfer};
mod estimate;
mod wire;

const UNIT: u128 = 1_000_000_000_000_000_000;

pub(crate) fn format_gas(raw: u128) -> String {
    let decimal = format!("{}.{:018}", raw / UNIT, raw % UNIT);
    decimal
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

pub(crate) fn parse_gas(text: &str) -> Result<u128> {
    let text = text.trim();
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    ensure!(
        !whole.is_empty()
            && text.len() <= 40
            && !text.ends_with('.')
            && part.len() <= 18
            && whole
                .bytes()
                .chain(part.bytes())
                .all(|b| b.is_ascii_digit()),
        "请输入正数 GAS，最多 18 位小数。"
    );
    let raw = format!("{whole}{part:0<18}");
    raw.parse::<u128>()
        .ok()
        .filter(|v| *v > 0)
        .context("GAS 金额为零或超出范围。")
}

pub(crate) fn checked_address(text: &str) -> Result<String> {
    Ok(Address::parse(text)?.display())
}

fn identity(
    route: &NodeSignerRoute<'_>,
    key: &SignerKeyRef,
) -> Result<(VerifyingKey, Address, u64)> {
    ensure!(
        route.key() == key
            && route.backend()?.capabilities().neox_transaction
            && route
                .backend()?
                .service()
                .and_then(|s| s.signing_client())
                .is_some(),
        "请绑定支持 Neo X 的签名服务并设置独立签名身份。"
    );
    let identity = route
        .key_info()
        .map_err(|_| anyhow::anyhow!("无法检查签名身份。"))?
        .into_parts()
        .map_err(|_| anyhow::anyhow!("签名服务拒绝检查密钥。"))?;
    ensure!(
        identity.key_id == key.key_id
            && identity.signing_enabled
            && identity.chain_family.as_deref() == Some("neox"),
        "请绑定已启用的 Neo X 密钥。"
    );
    let chain = identity
        .chain_id
        .filter(|v| *v != 0)
        .context("签名密钥缺少链 ID。")?;
    let public = VerifyingKey::from_sec1_bytes(&decode_request_hex(&identity.public_key)?)
        .map_err(|_| anyhow::anyhow!("无效的 Neo X 公钥。"))?;
    let sender = Address::from_key(&public);
    ensure!(
        !sender.is_zero() && sender == Address::parse(&identity.address)?,
        "Neo X 地址与公钥不匹配。"
    );
    Ok((public, sender, chain))
}

pub(crate) struct Quote {
    node: NodeConfig,
    key: SignerKeyRef,
    public: VerifyingKey,
    sender: Address,
    sample: Sample,
    witness: Option<(NodeConfig, String)>,
    pub(crate) approval: String,
}

impl Quote {
    pub(crate) fn build(
        repo: &Repository,
        registry: &SignerRegistry,
        node: NodeConfig,
        key: &SignerKeyRef,
        recipient: &str,
        amount: &str,
        witness: Option<NodeConfig>,
    ) -> Result<Self> {
        let to = Address::parse(recipient.trim())?;
        let amount = parse_gas(amount)?;
        let route = resolve_node_signer(repo, registry, &node)?.context("未绑定签名器。")?;
        let (public, sender, chain) = identity(&route, key)?;
        ensure!(to != sender && !to.is_zero(), "不能转给自己或零地址。");
        let sample = Sample::read(&node, sender, to, amount, chain)?;
        let witness = if let Some(peer) = witness {
            let root = sample.cross_check(repo, &node, &peer, sender, sample.height)?;
            Some((peer, root))
        } else {
            None
        };
        let approval = sha256_hex(&serde_json::to_vec(&(
            "neo-nexus/neox-transfer/v1",
            &node.id,
            &key.backend_id,
            &key.key_id,
            sender.display(),
            sample.transfer.encode(None),
            &sample.genesis,
            &sample.block,
            &sample.contract,
            &sample.output,
            witness.as_ref().map(|(peer, root)| (&peer.id, root)),
        ))?);
        Ok(Self {
            node,
            key: key.clone(),
            public,
            sender,
            sample,
            witness,
            approval,
        })
    }

    pub(crate) fn genesis(&self) -> &str {
        &self.sample.genesis
    }

    pub(crate) fn fee(&self) -> u128 {
        // Both the product and the sum with amount were checked in Sample::read.
        self.sample.transfer.price * u128::from(self.sample.transfer.gas)
    }

    pub(crate) fn digest(&self) -> String {
        wire::digest(&self.sample.transfer.encode(None))
    }

    pub(crate) fn description(&self) -> String {
        let sample = &self.sample;
        let tx = &sample.transfer;
        let code = sample
            .contract
            .as_ref()
            .map(|h| format!("注意，目标有合约代码，转账可能触发执行。代码哈希 {h}"))
            .unwrap_or_else(|| "预演高度未检测到收款地址代码。".into());
        let cross = self
            .witness
            .as_ref()
            .map(|(p, root)| format!("已由 {} 独立核验，状态根 {root}", p.name))
            .unwrap_or_else(|| "仅在当前节点预演。".into());
        format!(
            "Neo X · 链 ID {} · 区块 {} {}
从 {}
向 {} 转账 {} GAS
{}
待处理余额 {} GAS · Nonce {}
Gas 限额 {} · 基础费 {} · 优先费上限 {} · 单价上限 {} wei/gas
手续费上限 {} GAS
最多支出 {} GAS
{}
签名摘要 {}
签名后才会生成交易 ID。签名交易没有自动到期高度，请妥善保管。",
            tx.chain,
            sample.height,
            sample.block,
            self.sender.display(),
            tx.to.display(),
            format_gas(tx.amount),
            code,
            format_gas(sample.balance),
            tx.nonce,
            tx.gas,
            sample.base,
            tx.tip,
            tx.price,
            format_gas(self.fee()),
            format_gas(tx.amount + self.fee()),
            cross,
            self.digest()
        )
    }

    fn check_binding(&self, repo: &Repository) -> Result<()> {
        ensure!(
            repo.node_by_name_or_id(&self.node.id)? == self.node
                && repo.load_node_signer_key(&self.node.id)?.as_ref() == Some(&self.key),
            "节点或签名绑定已变化，请重新预演。"
        );
        Ok(())
    }

    pub(crate) fn sign(
        &self,
        repo: &Repository,
        registry: &SignerRegistry,
        approval: &str,
    ) -> Result<Value> {
        ensure!(approval == self.approval, "预演已失效。");
        self.check_binding(repo)?;
        let route = resolve_node_signer(repo, registry, &self.node)?.context("未绑定签名器。")?;
        let tx = &self.sample.transfer;
        ensure!(
            identity(&route, &self.key)? == (self.public, self.sender, tx.chain),
            "签名身份已改变。"
        );
        let current = Sample::read(&self.node, self.sender, tx.to, tx.amount, tx.chain)?;
        ensure!(
            current.genesis == self.sample.genesis
                && current.height >= self.sample.height
                && current.transfer == *tx
                && current.contract == self.sample.contract
                && current.output == self.sample.output,
            "网络、Nonce、费用或执行结果已变化，请重新预演。"
        );
        self.sample.check_block(
            &self.node,
            self.witness.as_ref().map(|(_, root)| root.as_str()),
        )?;
        if let Some((peer, root)) = &self.witness {
            ensure!(
                repo.node_by_name_or_id(&peer.id)? == *peer,
                "独立核验节点已更改。"
            );
            self.sample.check_block(peer, Some(root))?;
            let now =
                current.cross_check(repo, &self.node, peer, self.sender, self.sample.height)?;
            ensure!(
                current.height != self.sample.height || &now == root,
                "核验状态根已发生变化。"
            );
        }
        self.check_binding(repo)?;
        let unsigned = tx.encode(None);
        let (outcome, usage_note) = route.sign_transaction(&SignRequest {
            request_id: Some(self.approval.clone()),
            key_id: self.key.key_id.clone(),
            unsigned_hex: hex_encode(&unsigned),
            chain_family: Some("neox".into()),
            chain_id: Some(tx.chain),
        })?;
        let reply = match outcome.into_parts() {
            Ok(reply) => reply,
            Err(_) => {
                let reason = usage_note.as_deref().map_or_else(
                    || "签名服务拒绝了交易。".to_string(),
                    |note| format!("签名服务拒绝了交易。{note}"),
                );
                return Err(anyhow::anyhow!(reason));
            }
        };
        ensure!(
            reply.key_id == self.key.key_id
                && reply.chain_family.as_deref() == Some("neox")
                && reply.chain_id.is_none_or(|id| id == tx.chain)
                && Address::parse(&reply.address)? == self.sender,
            "签名服务返回的身份不匹配。"
        );
        let raw = reply
            .signed_transaction
            .as_deref()
            .filter(|s| s.starts_with("0x02") && s.len() <= 514 && s.trim() == *s)
            .context("缺少有效的 Neo X 签名交易。")?;
        let signed = decode_request_hex(raw)?;
        tx.verify(&signed, &self.public)?;
        let id = wire::digest(&signed);
        ensure!(
            id.eq_ignore_ascii_case(&reply.digest)
                && reply
                    .signature_hex
                    .as_deref()
                    .is_none_or(|s| s.eq_ignore_ascii_case(raw)),
            "签名服务返回的交易哈希或签名数据不匹配。"
        );
        self.check_binding(repo)?;
        Ok(
            json!({"chain_family":"neox","chain_id":tx.chain,"node_id":self.node.id,"network":self.node.network.to_string(),
            "genesis":self.genesis(),"review_block":self.sample.block,"checked_block":current.block,
            "witness":self.witness.as_ref().map(|(peer,root)|json!({"node_id":peer.id,"review_root":root})),
            "sender":self.sender.display(),"recipient":tx.to.display(),"amount_wei":tx.amount.to_string(),
            "maximum_fee_wei":self.fee().to_string(),"nonce":tx.nonce,"gas_limit":tx.gas,
            "max_fee_per_gas_wei":tx.price.to_string(),"max_priority_fee_per_gas_wei":tx.tip.to_string(),
            "unsigned_hex":hex_encode(&unsigned),"signing_digest":self.digest(),"approval_sha256":self.approval,
            "signed_transaction":raw,"txid":id,"broadcast":false,
            "signing_usage_recorded": usage_note.is_none(),
            "signing_usage_error": usage_note}),
        )
    }

    pub(crate) fn sign_and_submit(
        &self,
        repo: &Repository,
        registry: &SignerRegistry,
        approval: &str,
        digest: &str,
    ) -> Result<String> {
        ensure!(digest == self.digest(), "签名摘要不匹配。");
        let report = self.sign(repo, registry, approval)?;
        let usage_note = report["signing_usage_error"].as_str().map(str::to_string);
        let tx = &self.sample.transfer;
        let (chain, height, genesis) =
            crate::core::chain_comparison::chain_identity(&self.node, None)?;
        ensure!(
            chain == tx.chain && genesis == self.sample.genesis && height >= self.sample.height,
            "提交前网络发生变化。"
        );
        self.sample.check_block(
            &self.node,
            self.witness.as_ref().map(|(_, root)| root.as_str()),
        )?;
        let nonce = call_read_only_rpc(
            &node_rpc_endpoint(&self.node),
            ChainFamily::NeoX,
            "eth_getTransactionCount",
            json!([self.sender.display(), "pending"]),
            Duration::from_secs(4),
        )
        .map_err(|_| anyhow::anyhow!("无法再次核对 Neo X 节点状态。"))?;
        ensure!(quantity(&nonce)? == u128::from(tx.nonce), "Nonce 已变化。");
        self.check_binding(repo)?;
        let submitted = super::submission::submit_verified(
            repo,
            &self.node,
            report["signed_transaction"]
                .as_str()
                .context("缺少签名交易。")?,
            report["txid"].as_str().context("缺少交易 ID。")?,
        )?;
        Ok(match usage_note {
            Some(note) => format!("{submitted} — {note}"),
            None => submitted,
        })
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/core/neox_transaction.rs"]
mod tests;
