//! Public dBFT seal verification. No wallet or signing provider is involved.
use super::*;
use bls12_381::{
    hash_to_curve::{ExpandMsgXmd, HashToCurve},
    pairing, G1Affine, G2Affine, G2Projective,
};
use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
use std::collections::BTreeSet;

pub(super) struct Extra<'a> {
    pub prefix: &'a [u8],
    pub threshold: bool,
    pub committee: &'a [u8],
    signatures: &'a [u8],
}

impl<'a> Extra<'a> {
    pub fn parse(bytes: &'a [u8], n: usize) -> Result<Self> {
        let (len, threshold) = match bytes {
            [0, ..] => (1, false),
            [1 | 2, kind @ 0..=1, ..] => (34, *kind == 1),
            _ => anyhow::bail!("Unsupported Neo X dBFT format"),
        };
        let (keys, sigs) = if threshold {
            (48, 96)
        } else {
            (20 * n, 65 * quorum::threshold(n))
        };
        ensure!(
            bytes.len() == len + keys + sigs,
            "Unexpected dBFT seal size"
        );
        let (prefix, body) = bytes.split_at(len);
        let (committee, signatures) = body.split_at(keys);
        Ok(Self {
            prefix,
            threshold,
            committee,
            signatures,
        })
    }

    pub fn verify(&self, message: &[u8], commitment: &[u8]) -> Result<Vec<String>> {
        ensure!(
            &Keccak256::digest(self.committee)[..] == commitment,
            Issue::Commitment
        );
        if self.threshold {
            self.verify_bls(message).context(Issue::BlsThreshold)?;
            return Ok(Vec::new());
        }
        self.verify_ecdsa(message).context(Issue::Ecdsa)
    }

    fn verify_ecdsa(&self, message: &[u8]) -> Result<Vec<String>> {
        let mut allowed = BTreeSet::new();
        for address in self.committee.as_chunks::<20>().0 {
            let address = address.as_slice();
            ensure!(
                address != [0; 20] && allowed.insert(address),
                "Invalid validator address set"
            );
        }
        let hash = Keccak256::digest(message);
        let mut included = BTreeSet::new();
        for raw in self.signatures.as_chunks::<65>().0 {
            ensure!(raw[64] <= 1, "Invalid ECDSA parity");
            let sig = Signature::from_slice(&raw[..64])
                .map_err(|_| anyhow::anyhow!("Invalid ECDSA signature"))?;
            let normalized = sig.normalize_s();
            let id = RecoveryId::new((raw[64] == 1) ^ (normalized != sig), false);
            let key = VerifyingKey::recover_from_prehash(&hash, &normalized, id)
                .map_err(|_| anyhow::anyhow!("ECDSA recovery failed"))?;
            let digest = Keccak256::digest(&key.to_sec1_point(false).as_bytes()[1..]);
            let address = &digest[12..];
            ensure!(
                allowed.contains(address),
                "Signer outside the committed validator set"
            );
            ensure!(
                included.insert(format!("0x{}", hex_encode(address))),
                "Duplicate dBFT signer"
            );
        }
        Ok(included.into_iter().collect())
    }

    fn verify_bls(&self, message: &[u8]) -> Result<()> {
        const DST: &[u8] = b"BLS_SIG_BLS12381G2_XMD:SHA-256_SSWU_RO_POP_";
        let key = Option::<G1Affine>::from(G1Affine::from_compressed(self.committee.try_into()?))
            .context("Invalid BLS public key")?;
        let mut bytes: [u8; 96] = self.signatures.try_into()?;
        // V1 encoded the negated G2 point. V2 uses the standard sign.
        if self.prefix[0] == 1 {
            bytes[0] ^= 0x20;
        }
        let signature = Option::<G2Affine>::from(G2Affine::from_compressed(&bytes))
            .context("Invalid BLS signature")?;
        ensure!(
            !bool::from(key.is_identity() | signature.is_identity()),
            "Invalid BLS identity point"
        );
        let point = <G2Projective as HashToCurve<ExpandMsgXmd<sha2_09::Sha256>>>::hash_to_curve(
            message, DST,
        );
        ensure!(
            pairing(&key, &G2Affine::from(point)) == pairing(&G1Affine::generator(), &signature),
            "Invalid BLS threshold signature"
        );
        Ok(())
    }
}
