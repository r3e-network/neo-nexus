//! Read-only N3 and Neo X consensus evidence. This verifies a linked sample returned by
//! one RPC endpoint, not finality or the identity of a physical signer.
mod header;
pub(crate) mod monitor;
mod neox;
pub(super) use header::Header;
pub(crate) mod quorum;
#[cfg(test)]
#[path = "../../tests/unit/core/consensus.rs"]
mod tests;
use crate::{
    chain_state::ReadOnlyRpc,
    core::inspection::{self, Source},
    signing::hex_encode,
    types::{ChainFamily, NodeConfig},
    wallet::crypto::sha256_hex,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Debug, Serialize)]
pub(crate) struct Participation {
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<Source>,
    network_id: u32,
    genesis: String,
    from: u32,
    through: u32,
    sampled_tip: u32,
    pub blocks: Vec<Approval>,
    validators: Vec<Validator>,
    selected_key: Option<String>,
    #[serde(skip)]
    neox_validators: Option<u8>,
    scope: &'static str,
}

#[derive(Debug, Serialize)]
pub(crate) struct Approval {
    height: u32,
    hash: String,
    primary_index: u8,
    validator_count: usize,
    required: usize,
    // Genesis timestamps may predate private network creation by years.
    interval_ms: Option<u64>,
    included: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seal: Option<neox::Seal>,
}

#[derive(Debug, Serialize, Default)]
struct Validator {
    fingerprint: String,
    eligible_blocks: u32,
    included_blocks: u32,
    last_included: Option<u32>,
}

impl Participation {
    pub fn summary(&self) -> String {
        if self.neox_validators.is_some() {
            return neox::summary(self);
        }
        let mut lines = vec![format!(
            "N3 共识见证 · 网络 {} · 区块 {}–{} · 验证通过 {} 块",
            self.network_id,
            self.from,
            self.through,
            self.blocks.len()
        )];
        if let Some(source) = &self.source {
            lines.push(source.describe());
        }
        for block in &self.blocks {
            lines.push(format!(
                "#{} · 主节点索引 {} · 收录 {}/{} · 门槛 {} · {}",
                block.height,
                block.primary_index,
                block.included.len(),
                block.validator_count,
                block.required,
                block.interval_ms.map_or_else(
                    || "首块不统计出块间隔".to_owned(),
                    |v| format!("间隔 {v} ms")
                )
            ));
        }
        lines.push("公钥指纹 · 被收录区块数 / 在验证集合中的区块数".into());
        for v in &self.validators {
            let label = if self.selected_key.as_ref() == Some(&v.fingerprint) {
                " · 当前绑定"
            } else {
                ""
            };
            lines.push(format!(
                "{} · {} / {}{label}",
                v.fingerprint, v.included_blocks, v.eligible_blocks
            ));
        }
        if let Some(key) = &self.selected_key {
            if !self.validators.iter().any(|v| v.fingerprint == *key) {
                lines.push("当前绑定公钥未出现在这些区块的验证集合中。请核对历史选举、节点网络和签名绑定。".into());
            }
        }
        lines.push("区块只需收录达到门槛的签名。未收录不能判定离线，收录也不能证明具体哪台机器完成了签名。请结合独立节点、共识日志和出块进度复核。".into());
        lines.join("\n")
    }
}

pub(crate) fn inspect(
    node: &NodeConfig,
    repo: &crate::repository::Repository,
    registry: &crate::signing::SignerRegistry,
    count: u32,
    through: Option<u32>,
) -> Result<Participation> {
    let source = repo.inspection_source(&node.id)?;
    inspect_with_history(node, repo, registry, count, through, None, source.as_ref())
}

fn inspect_with_history(
    node: &NodeConfig,
    repo: &crate::repository::Repository,
    registry: &crate::signing::SignerRegistry,
    count: u32,
    through: Option<u32>,
    prior: Option<&monitor::Report>,
    source: Option<&Source>,
) -> Result<Participation> {
    let family = node.node_type.family();
    let neox_validators =
        (family == ChainFamily::NeoX).then(|| crate::config::neox_validator_count(node.network));
    ensure!(
        neox_validators.is_none() || node.network != crate::types::Network::Private,
        "Neo X 私链缺少已确认的 dBFT 验证人配置，暂不支持签名核验。"
    );
    ensure!(
        (1..=16).contains(&count) && through != Some(0),
        "Choose 1–16 blocks and a positive end height"
    );
    let binding = repo.identity_binding(node)?;
    let started = Instant::now();
    let (reader, id, tip, genesis) = inspection::reader(repo, node, source)?;
    let tip = u32::try_from(tip)?;
    let end = through.unwrap_or(tip);
    if let Some(previous) = prior {
        previous.check_chain(id, &genesis, tip)?;
    }
    if tip == 0 && through.is_none() && neox_validators.is_some() {
        return Err(anyhow::Error::msg(monitor::WaitingForBlock));
    }
    ensure!(
        end > 0 && end <= tip,
        "No post-genesis block at this height. Current tip {tip}"
    );
    let client = ReadOnlyRpc::new(Duration::from_secs(3));
    let endpoint = crate::rpc_health::node_rpc_endpoint(&reader);
    let rpc = |method: &str, params: Value| {
        let left = Duration::from_secs(12)
            .checked_sub(started.elapsed())
            .filter(|v| v.as_millis() > 0)
            .context("Consensus check deadline reached. Select fewer blocks")?;
        client
            .read(
                &endpoint,
                family,
                method,
                params,
                left.min(Duration::from_secs(3)),
            )
            .map_err(|_| {
                anyhow::anyhow!("Cannot read {method}. Check RPC access and header retention")
            })
    };
    let selected = if neox_validators.is_some() {
        None
    } else {
        let bound = super::identity::bound_key(
            registry,
            repo.lab_validator_key(&node.id)?,
            repo.load_node_signer_key(&node.id)?.as_ref(),
            u32::try_from(id).ok(),
        );
        bound
            .as_deref()
            .filter(|key| crate::wallet::crypto::valid_compressed_public_key(key))
            .and_then(|k| crate::signing::decode_request_hex(k).ok())
            .map(|k| fingerprint(&k))
    };
    let mut result = Participation {
        source: source.cloned(),
        network_id: id.try_into()?,
        neox_validators,
        genesis,
        from: end.saturating_sub(count - 1).max(1),
        through: end,
        sampled_tip: tip,
        selected_key: selected,
        blocks: Vec::new(),
        validators: Vec::new(),
        scope: if neox_validators.is_some() {
            "Linked Neo X dBFT seals from one RPC. ECDSA identifies included addresses. A BLS threshold signature does not identify individual signers."
        } else {
            "Linked N3 header witnesses from one RPC. Inclusion identifies a public key, not a machine. Omission does not imply a failed or offline validator."
        },
    };
    if let Some(previous) = prior {
        previous.recheck(&result, &rpc)?;
    }
    result.collect(&rpc)?;
    ensure!(
        repo.identity_binding(node)? == binding
            && repo.inspection_source(&node.id)?.as_ref() == source,
        "Identity changed while checking witnesses"
    );
    Ok(result)
}

fn fingerprint(public: &[u8]) -> String {
    sha256_hex(public)[..16].to_owned()
}

impl Participation {
    fn collect(&mut self, rpc: &dyn Fn(&str, Value) -> Result<Value>) -> Result<()> {
        if let Some(n) = self.neox_validators {
            return neox::collect(self, rpc, n);
        }
        let hash = |h: u32| -> Result<String> {
            let value = rpc("getblockhash", json!([h]))?;
            let text = value.as_str().context("Missing indexed block hash")?;
            let body = text.strip_prefix("0x").unwrap_or(text);
            ensure!(
                body.len() == 64 && body.bytes().all(|b| b.is_ascii_hexdigit()),
                "Invalid block hash"
            );
            Ok(format!("0x{}", body.to_ascii_lowercase()))
        };
        let header = |height: u32| -> Result<Header> {
            let pin = hash(height)?;
            let raw = rpc("getblockheader", json!([pin, false]))?;
            Header::decode(
                raw.as_str().context("Binary block header unavailable")?,
                height,
                &pin,
            )
        };
        let before = self.from - 1;
        let mut parent =
            header(before).with_context(|| format!("Cannot pin parent at block {before}"))?;
        super::chain_comparison::require_chain(
            before != 0 || parent.hash() == self.genesis,
            "Genesis changed during inspection",
        )?;
        let mut stats = BTreeMap::new();
        for height in self.from..=self.through {
            let current =
                header(height).with_context(|| format!("Cannot pin header at block {height}"))?;
            let votes = current
                .verify(&parent, self.network_id)
                .context(monitor::InvalidWitness(height))?;
            ensure!(
                current.time_ms > parent.time_ms,
                "Non-increasing timestamp at block {height}"
            );
            let mut block = Approval {
                height,
                hash: current.hash(),
                primary_index: current.primary,
                validator_count: votes.keys.len(),
                required: votes.required,
                interval_ms: (height > 1).then_some(current.time_ms - parent.time_ms),
                included: Vec::new(),
                seal: None,
            };
            for (key, included) in votes.keys {
                let v = stats.entry(hex_encode(&key)).or_insert_with(|| Validator {
                    fingerprint: fingerprint(&key),
                    ..Default::default()
                });
                v.eligible_blocks += 1;
                if included {
                    v.included_blocks += 1;
                    v.last_included = Some(height);
                    block.included.push(v.fingerprint.clone());
                }
            }
            self.blocks.push(block);
            parent = current;
        }
        ensure!(
            hash(self.through)? == parent.hash(),
            "Chain changed during consensus inspection. Retry"
        );
        if self.source.is_some() {
            let magic = rpc("getversion", json!([]))?["protocol"]["network"]
                .as_u64()
                .context("无法复核巡检来源的网络编号。")?;
            super::chain_comparison::require_chain(
                magic == u64::from(self.network_id) && hash(0)? == self.genesis,
                "共识采样期间巡检来源的网络或创世块已变化。",
            )?;
        }
        self.validators = stats.into_values().collect();
        Ok(())
    }
}
