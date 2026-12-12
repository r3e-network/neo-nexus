//! Read only the binary N3 header. The hash fixes the unsigned layout, even
//! for private networks with PrevStateRoot. Never execute witness bytecode.
use crate::{
    signing::{hex_encode, transaction_hash_display},
    wallet::crypto::hash160,
};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use sha2::{Digest, Sha256};

pub(in crate::core) struct Header {
    pub digest: [u8; 32],
    pub previous: [u8; 32],
    pub next: [u8; 20],
    pub primary: u8,
    pub time_ms: u64,
    witness: Vec<u8>,
}

pub(in crate::core) struct Votes {
    pub required: usize,
    pub keys: Vec<([u8; 33], bool)>,
}

impl Header {
    pub fn decode(encoded: &str, height: u32, expected: &str) -> Result<Self> {
        ensure!(encoded.len() <= 12_000, "Oversized block header");
        let bytes = STANDARD.decode(encoded).context("Invalid base64 header")?;
        Self::from_bytes(&bytes, height, expected)
    }

    pub(in crate::core) fn split_block<'a>(
        bytes: &'a [u8],
        height: u32,
        expected: &str,
    ) -> Result<(Self, &'a [u8])> {
        let size = Self::prefix_size(bytes, expected)?;
        let mut body = &bytes[size + 1..];
        script(&mut body)?;
        script(&mut body)?;
        let header = Self::from_bytes(&bytes[..bytes.len() - body.len()], height, expected)?;
        Ok((header, body))
    }

    fn prefix_size(bytes: &[u8], expected: &str) -> Result<usize> {
        // Version, previous hash, Merkle root, time, nonce, index, primary,
        // next consensus and (on some networks) the previous state root.
        [109usize, 141]
            .into_iter()
            .find(|&size| {
                bytes.len() > size
                    && transaction_hash_display(&bytes[..size]).eq_ignore_ascii_case(expected)
            })
            .context("Header hash or format does not match the indexed block")
    }

    fn from_bytes(bytes: &[u8], height: u32, expected: &str) -> Result<Self> {
        let size = Self::prefix_size(bytes, expected)?;
        ensure!(
            bytes[84..88] == height.to_le_bytes(),
            "RPC returned a different header height"
        );
        ensure!(bytes[size] == 1, "Expected exactly one block witness");
        Ok(Self {
            digest: Sha256::digest(&bytes[..size]).into(),
            previous: bytes[4..36].try_into()?,
            time_ms: u64::from_le_bytes(bytes[68..76].try_into()?),
            primary: bytes[88],
            next: bytes[89..109].try_into()?,
            witness: bytes[size + 1..].to_vec(),
        })
    }

    pub fn verify(&self, parent: &Self, magic: u32) -> Result<Votes> {
        ensure!(
            self.previous == parent.digest,
            "Header is not linked to its predecessor"
        );
        let mut rest = self.witness.as_slice();
        let invocation = script(&mut rest)?;
        let verification = script(&mut rest)?;
        ensure!(rest.is_empty(), "Unexpected trailing witness data");
        ensure!(
            hash160(verification) == parent.next,
            "Witness does not match previous NextConsensus"
        );
        let (required, keys) = contract(verification)?;
        ensure!(
            (self.primary as usize) < keys.len(),
            "Invalid primary index"
        );
        ensure!(
            invocation.len() == required * 66,
            "Unexpected signature count"
        );
        let mut message = magic.to_le_bytes().to_vec();
        message.extend(self.digest);
        let mut votes = keys.into_iter().map(|k| (k, false)).collect::<Vec<_>>();
        let mut candidates = votes.iter_mut();
        for push in invocation.as_chunks::<66>().0 {
            ensure!(
                push.starts_with(&[0x0c, 64]),
                "Unsupported invocation script"
            );
            let sig = Signature::from_slice(&push[2..])
                .map_err(|_| anyhow::anyhow!("Invalid P-256 signature encoding"))?;
            let mut matched = false;
            for (public, included) in candidates.by_ref() {
                let verifier = VerifyingKey::from_sec1_bytes(public)
                    .map_err(|_| anyhow::anyhow!("Invalid validator point"))?;
                if verifier.verify(&message, &sig).is_ok() {
                    *included = true;
                    matched = true;
                    break;
                }
            }
            ensure!(matched, "Witness signature or key order did not verify");
        }
        Ok(Votes {
            required,
            keys: votes,
        })
    }

    pub fn hash(&self) -> String {
        let mut bytes = self.digest;
        bytes.reverse();
        format!("0x{}", hex_encode(&bytes))
    }
}

fn script<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8]> {
    let (size, prefix) = match rest {
        [0xfd, lo, hi, ..] => {
            let n = u16::from_le_bytes([*lo, *hi]) as usize;
            ensure!(n >= 253, "Noncanonical witness size");
            (n, 3)
        }
        [n, ..] if *n < 253 => (*n as usize, 1),
        _ => anyhow::bail!("Missing or oversized witness script"),
    };
    ensure!(
        size <= 4096 && rest.len() >= prefix + size,
        "Invalid witness script length"
    );
    let (field, tail) = rest.split_at(prefix + size);
    *rest = tail;
    Ok(&field[prefix..])
}

fn count(input: &mut &[u8]) -> Result<usize> {
    let (value, rest) = match input {
        [n @ 0x11..=0x20, tail @ ..] => (*n - 0x10, tail),
        [0x00, n @ 17..=32, tail @ ..] => (*n, tail),
        _ => anyhow::bail!("Unsupported validator count or integer encoding"),
    };
    *input = rest;
    Ok(value.into())
}

fn contract(mut bytes: &[u8]) -> Result<(usize, Vec<[u8; 33]>)> {
    let single = bytes.len() == 40 && bytes.starts_with(&[0x0c, 33]);
    let required = if single { 1 } else { count(&mut bytes)? };
    let mut keys = Vec::<[u8; 33]>::new();
    while bytes.starts_with(&[0x0c, 33]) {
        ensure!(
            keys.len() < 32 && bytes.len() >= 35,
            "Invalid or oversized validator set"
        );
        let key: [u8; 33] = bytes[2..35].try_into()?;
        ensure!(
            !keys.contains(&key) && VerifyingKey::from_sec1_bytes(&key).is_ok(),
            "Duplicate or malformed validator key"
        );
        keys.push(key);
        bytes = &bytes[35..];
    }
    let n = keys.len();
    ensure!(
        n > 0 && required == super::quorum::threshold(n),
        "Unexpected dBFT witness threshold"
    );
    let syscall = if single {
        "System.Crypto.CheckSig"
    } else {
        ensure!(count(&mut bytes)? == n, "Public-key count mismatch");
        "System.Crypto.CheckMultisig"
    };
    ensure!(
        bytes.len() == 5
            && bytes[0] == 0x41
            && bytes[1..] == Sha256::digest(syscall.as_bytes())[..4],
        "Unsupported consensus verification script"
    );
    Ok((required, keys))
}
