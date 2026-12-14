//! Prepare a native call from public inputs. Signing always rechecks this quote.
use super::*;

const GAS_SCALE: i64 = 100_000_000;

impl Asset {
    /// Convert human units exactly. No floating point, signs or implicit rounding.
    pub(crate) fn parse_amount(self, text: &str) -> Result<i64> {
        let text = text.trim();
        let invalid = || anyhow::anyhow!("NEO 请输入正整数，GAS 最多保留八位小数。");
        let (whole, fraction) = match text.split_once('.') {
            Some((w, f)) if matches!(self, Self::Gas) && (1..=8).contains(&f.len()) => (w, f),
            Some(_) => return Err(invalid()),
            None => (text, ""),
        };
        ensure!(
            whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit()),
            invalid()
        );
        let whole = whole.parse::<i64>().map_err(|_| invalid())?;
        let amount = match self {
            Self::Neo => whole,
            Self::Gas => {
                let partial = format!("{fraction:0<8}")
                    .parse::<i64>()
                    .map_err(|_| invalid())?;
                whole
                    .checked_mul(GAS_SCALE)
                    .and_then(|n| n.checked_add(partial))
                    .ok_or_else(invalid)?
            }
        };
        ensure!(amount > 0, "金额必须大于零。");
        Ok(amount)
    }
}

pub(crate) fn format_amount(asset: Asset, value: i64) -> String {
    match asset {
        Asset::Neo => value.to_string(),
        Asset::Gas => format!("{}.{:08}", value / GAS_SCALE, value % GAS_SCALE)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .into(),
    }
}

pub(crate) struct Quote {
    pub(crate) plan: Plan,
    pub(crate) height: u64,
    pub(crate) genesis: String,
}

impl Quote {
    pub(crate) fn build(
        repository: &Repository,
        registry: &SignerRegistry,
        node: NodeConfig,
        expected: &SignerKeyRef,
        action: Payment,
        witness: Option<NodeConfig>,
    ) -> Result<Self> {
        ensure!(
            node.node_type.family() == ChainFamily::NeoN3,
            "仅支持 Neo N3 交易。"
        );
        let route = resolve_node_signer(repository, registry, &node)?
            .context("请先绑定可签署交易的签名器。")?;
        ensure!(
            route.key() == expected && route.backend()?.capabilities().neo_n3_transaction,
            "签名绑定已变更或不支持 N3 交易。"
        );
        let identity = route
            .key_info()
            .map_err(|_| anyhow::anyhow!("无法读取签名器公开身份。"))?
            .into_parts()
            .map_err(|_| anyhow::anyhow!("签名器拒绝读取公开身份。"))?;
        let (height, limit) = Plan::chain_window(&node)?;
        let genesis = crate::core::chain_comparison::node_genesis(&node)?;
        let until = height
            .checked_add(limit.min(30))
            .and_then(|v| u32::try_from(v).ok())
            .context("区块高度超出交易范围。")?;
        let mut intent = wire::Intent {
            sender: identity.address.clone(),
            nonce: rand::random(),
            valid_until_block: until,
            system_fee: 1,
            network_fee: 1,
            action,
        };
        let build = |tx| Plan::from_intent(node.clone(), expected.clone(), tx);
        let draft = build(intent.clone())?;
        draft.check_identity(&identity)?;
        intent.system_fee = draft.script_cost()?;
        intent.network_fee = build(intent.clone())?.minimum_fee(&identity)?;
        let mut plan = build(intent)?;
        if let Some(peer) = witness {
            plan.add_witness(repository, peer, &identity, height, &genesis)?;
        }
        if let Payment::Transfer {
            asset: Asset::Gas,
            amount,
            ..
        } = &plan.intent.action
        {
            ensure!(
                amount
                    .checked_add(plan.intent.network_fee + plan.intent.system_fee)
                    .is_some(),
                "GAS 金额与手续费合计超出范围。"
            );
        }
        Ok(Self {
            plan,
            height,
            genesis,
        })
    }

    pub(crate) fn fee(&self) -> i64 {
        self.plan.intent.network_fee + self.plan.intent.system_fee
    }

    pub(crate) fn description(&self) -> String {
        let tx = &self.plan.intent;
        let action = match &tx.action {
            Payment::Vote { candidate } => format!("投票给候选人 {candidate}"),
            Payment::Unvote {} => "撤销当前投票".to_owned(),
            Payment::Transfer {
                asset,
                recipient,
                amount,
            } => {
                let symbol = match asset {
                    Asset::Neo => "NEO",
                    Asset::Gas => "GAS",
                };
                format!(
                    "转账 {} {symbol}\n收款地址 {recipient}",
                    format_amount(*asset, *amount)
                )
            }
            Payment::RegisterCandidate { public_key } => {
                format!("注册候选人 {public_key}")
            }
            Payment::UnregisterCandidate { public_key } => {
                format!("注销候选人 {public_key}")
            }
        };
        // The chain charges these itself; the simulated system fee below
        // already contains them. Say so before an operator approves a
        // registration that costs far more than a transfer.
        let caution = match &tx.action {
            Payment::RegisterCandidate { .. } => {
                "\n注册价格由链上参数决定（默认 1000 GAS），已计入系统费并销毁。注册本身不产生验证人或委员会席位，仍需获得投票。"
            }
            Payment::UnregisterCandidate { .. } => {
                "\n注销后该公钥不再是候选人，已有票数清零且无法恢复，重新注册需再次支付注册价格。"
            }
            _ => "",
        };
        let witness = self
            .plan
            .witness
            .as_ref()
            .map_or_else(|| "单节点预演".to_string(), |w| w.description());
        format!("{action}{caution}\n发送地址 {}\n网络 {} · Magic {} · CalledByEntry\n预演高度 {} · 有效至区块 {} · Nonce {}\n系统费 {} GAS · 网络费 {} GAS\n手续费合计 {} GAS\n交易 ID {}\n批准摘要 SHA-256 {}\n{witness}",
            tx.sender, self.plan.node.network, self.plan.magic, self.height, tx.valid_until_block, tx.nonce,
            format_amount(Asset::Gas, tx.system_fee), format_amount(Asset::Gas, tx.network_fee),
            format_amount(Asset::Gas, self.fee()), transaction_hash_display(&self.plan.unsigned), self.plan.approval)
    }
}
