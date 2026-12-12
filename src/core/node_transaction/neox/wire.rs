//! EIP-1559 native GAS transfers with empty calldata and access list.
use crate::signing::{decode_request_hex, hex_encode};
use anyhow::{ensure, Context, Result};
use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
use rlp::{Rlp, RlpStream};
use sha3::{Digest, Keccak256};

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("0x{}", hex_encode(&Keccak256::digest(bytes)))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Address([u8; 20]);

impl Address {
    pub(super) fn parse(text: &str) -> Result<Self> {
        let body = text
            .strip_prefix("0x")
            .filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .context("请输入带 0x 前缀的 40 位 Neo X 地址。")?;
        let address = Self(
            decode_request_hex(body)?
                .try_into()
                .ok()
                .context("地址长度无效。")?,
        );
        if body.bytes().any(|b| b.is_ascii_lowercase())
            && body.bytes().any(|b| b.is_ascii_uppercase())
        {
            ensure!(address.display() == text, "Neo X 地址的大小写校验失败。");
        }
        Ok(address)
    }

    pub(super) fn display(&self) -> String {
        let body = hex_encode(&self.0);
        let hash = Keccak256::digest(body.as_bytes());
        let mut out = String::from("0x");
        for (i, c) in body.bytes().enumerate() {
            let upper = hash[i / 2] & if i % 2 == 0 { 0x80 } else { 0x08 } != 0;
            out.push(char::from(if upper { c.to_ascii_uppercase() } else { c }));
        }
        out
    }

    pub(super) fn from_key(key: &VerifyingKey) -> Self {
        let bytes = key.to_sec1_point(false);
        let hash = Keccak256::digest(&bytes.as_bytes()[1..]);
        let mut address = [0; 20];
        address.copy_from_slice(&hash[12..]);
        Self(address)
    }

    pub(super) fn is_zero(self) -> bool {
        self.0 == [0; 20]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Transfer {
    pub chain: u64,
    pub nonce: u64,
    pub tip: u128,
    pub price: u128,
    pub gas: u64,
    pub to: Address,
    pub amount: u128,
}

impl Transfer {
    pub(super) fn encode(&self, witness: Option<(u8, &[u8], &[u8])>) -> Vec<u8> {
        let mut stream = RlpStream::new_list(if witness.is_some() { 12 } else { 9 });
        stream
            .append(&self.chain)
            .append(&self.nonce)
            .append(&self.tip)
            .append(&self.price)
            .append(&self.gas);
        stream
            .append(&self.to.0.as_slice())
            .append(&self.amount)
            .append_empty_data();
        stream.begin_list(0);
        if let Some((parity, r, s)) = witness {
            stream.append(&parity).append(&r).append(&s);
        }
        let mut bytes = vec![2];
        bytes.extend_from_slice(&stream.out());
        bytes
    }

    /// Rebuild all fields from reviewed data, including canonical RLP lengths.
    /// No service-supplied transaction fields become operator-approved data.
    pub(super) fn verify(&self, signed: &[u8], expected: &VerifyingKey) -> Result<()> {
        ensure!(
            signed.first() == Some(&2) && signed.len() <= 256,
            "invalid EIP-1559 envelope"
        );
        let list = Rlp::new(&signed[1..]);
        ensure!(
            list.is_list() && list.item_count()? == 12,
            "unexpected signed field count"
        );
        let parity: u8 = list.val_at(9)?;
        ensure!(parity <= 1, "invalid y parity");
        let r = list.at(10)?.data()?;
        let s = list.at(11)?.data()?;
        ensure!(
            r.len() <= 32
                && s.len() <= 32
                && r.first().is_some_and(|b| *b != 0)
                && s.first().is_some_and(|b| *b != 0),
            "invalid signature scalar"
        );
        ensure!(
            self.encode(Some((parity, r, s))) == signed,
            "签名结果与已批准的转账不同。"
        );
        let mut bytes = [0u8; 64];
        bytes[32 - r.len()..32].copy_from_slice(r);
        bytes[64 - s.len()..].copy_from_slice(s);
        let sig =
            Signature::from_slice(&bytes).map_err(|_| anyhow::anyhow!("invalid signature"))?;
        ensure!(sig.normalize_s() == sig, "noncanonical EVM signature");
        let hash = Keccak256::digest(self.encode(None));
        let recovered =
            VerifyingKey::recover_from_prehash(&hash, &sig, RecoveryId::new(parity == 1, false))
                .map_err(|_| anyhow::anyhow!("无法验证 Neo X 交易签名。"))?;
        ensure!(&recovered == expected, "发送方与签名密钥不一致。");
        Ok(())
    }
}
