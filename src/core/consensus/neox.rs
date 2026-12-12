//! Neo X public networks. The parent commits to the child's authorized roster
//! or threshold key. A local window alone cannot establish canonical history.
use super::*;
use header::Header as XHeader;
use seal::Extra;
use sha3::{Digest, Keccak256};

mod header;
mod seal;
#[cfg(test)]
#[path = "../../../tests/unit/core/neox_seals.rs"]
mod tests;
type Rpc<'a> = dyn Fn(&str, Value) -> Result<Value> + 'a;

// Only local categories are sent to the advisor. Never store an RPC error
// string, headers or signatures in the incident.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Issue {
    Header,
    ParentLink,
    Timestamp,
    SealFormat,
    Primary,
    Commitment,
    Ecdsa,
    BlsThreshold,
    ChangedTip,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Header => "区块头缺失、字段格式错误或重算哈希不匹配",
            Self::ParentLink => "父区块哈希与前一高度不一致",
            Self::Timestamp => "区块时间未递增",
            Self::SealFormat => "dBFT 签名格式或长度不符合当前协议",
            Self::Primary => "主节点索引或对应的出块难度异常",
            Self::Commitment => "验证人集合或门限公钥与父区块承诺不一致",
            Self::Ecdsa => "ECDSA 地址集合、签名或签名者去重检查未通过",
            Self::BlsThreshold => "BLS 门限公钥或集体签名核验未通过",
            Self::ChangedTip => "复读样本末块时哈希发生变化",
        })
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Scheme {
    Ecdsa,
    BlsThreshold,
}

#[derive(Debug, Serialize)]
pub(super) struct Seal {
    version: u8,
    pub scheme: Scheme,
    pub in_turn: bool,
    committee_hash: String,
}

pub(super) fn pin(rpc: &Rpc<'_>, height: u32) -> Result<String> {
    Ok(XHeader::read(rpc, height)?.hash)
}

fn verify(parent: &XHeader, h: &XHeader, height: u32, n: usize) -> Result<Approval> {
    let parent_extra = Extra::parse(parent.extra(), n).context(Issue::SealFormat)?;
    let extra = Extra::parse(h.extra(), n).context(Issue::SealFormat)?;
    let version = extra.prefix[0];
    let commitment = if extra.threshold || version == 0 || parent_extra.prefix[0] == 0 {
        parent.mix()
    } else {
        &parent_extra.prefix[2..34]
    };
    ensure!(h.primary < n as u64, Issue::Primary);
    let in_turn = u64::from(height) % n as u64 == h.primary;
    ensure!(h.difficulty == if in_turn { 2 } else { 1 }, Issue::Primary);
    let included = extra.verify(&h.rlp(extra.prefix), commitment)?;
    Ok(Approval {
        height,
        hash: h.hash.clone(),
        primary_index: h.primary as u8,
        validator_count: n,
        required: quorum::threshold(n),
        interval_ms: if height > 1 {
            Some(
                (h.time - parent.time)
                    .checked_mul(1000)
                    .context("Interval overflow")?,
            )
        } else {
            None
        },
        included,
        seal: Some(Seal {
            version,
            scheme: if extra.threshold {
                Scheme::BlsThreshold
            } else {
                Scheme::Ecdsa
            },
            in_turn,
            committee_hash: format!("0x{}", hex_encode(commitment)),
        }),
    })
}

pub(super) fn collect(s: &mut Participation, rpc: &Rpc<'_>, count: u8) -> Result<()> {
    let before = s.from - 1;
    let mut parent = XHeader::read(rpc, before)?;
    ensure!(
        before != 0 || parent.hash == s.genesis,
        "Genesis changed during inspection"
    );
    for height in s.from..=s.through {
        let h = XHeader::read(rpc, height)?;
        ensure!(parent.hash == h.parent, Issue::ParentLink);
        ensure!(h.time > parent.time, Issue::Timestamp);
        s.blocks.push(
            verify(&parent, &h, height, usize::from(count))
                .context(monitor::InvalidWitness(height))?,
        );
        parent = h;
    }
    ensure!(pin(rpc, s.through)? == parent.hash, Issue::ChangedTip);
    Ok(())
}

pub(super) fn summary(s: &Participation) -> String {
    let mut lines = vec![format!(
        "Neo X dBFT · 链 ID {} · 区块 {}–{} · 验证通过 {} 块",
        s.network_id,
        s.from,
        s.through,
        s.blocks.len()
    )];
    for b in &s.blocks {
        let Some(seal) = &b.seal else { continue };
        let signatures = match seal.scheme {
            Scheme::Ecdsa => format!(
                "ECDSA 收录 {}/{} · 门槛 {}",
                b.included.len(),
                b.validator_count,
                b.required
            ),
            Scheme::BlsThreshold => "BLS 门限签名通过".into(),
        };
        let turn = if seal.in_turn { "按序" } else { "非按序" };
        let interval = b
            .interval_ms
            .map_or(String::new(), |ms| format!(" · 间隔 {ms} ms"));
        lines.push(format!(
            "#{} · V{} · 主节点索引 {}（{turn}） · {signatures}{interval}",
            b.height, seal.version, b.primary_index
        ));
    }
    lines.push("单个 RPC 的连续区块样本。ECDSA 可核对收录的地址，BLS 门限签名无法识别单个参与者。非按序出块不代表共识失败，不能据此判定某台机器离线或签名。".into());
    lines.join("\n")
}
