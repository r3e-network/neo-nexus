use super::*;
use crate::signing::transaction_hash_display;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use p256::ecdsa::{signature::Signer, Signature, SigningKey};
use sha2::{Digest, Sha256};
use std::cell::Cell;

struct Fixture {
    parent: Vec<u8>,
    parent_hash: String,
    raw: Vec<u8>,
    hash: String,
    selected: String,
}

fn fixture(root: bool, n: u8, signers: &[usize]) -> Fixture {
    let keys = (1..=n)
        .map(|i| SigningKey::from_slice(&[i; 32]).unwrap())
        .collect::<Vec<_>>();
    let public = keys
        .iter()
        .map(|k| k.verifying_key().to_sec1_point(true))
        .collect::<Vec<_>>();
    let mut script = vec![0x10 + n - (n - 1) / 3];
    for key in &public {
        script.extend([0x0c, 33]);
        script.extend(key.as_bytes());
    }
    script.extend([0x10 + n, 0x41]);
    script.extend(&Sha256::digest(b"System.Crypto.CheckMultisig")[..4]);
    let size = if root { 141 } else { 109 };
    let mut parent = vec![0; size];
    parent[89..109].copy_from_slice(&crate::wallet::crypto::hash160(&script));
    let mut raw = vec![0; size];
    raw[4..36].copy_from_slice(&Sha256::digest(&parent));
    raw[84] = 1;
    raw[68] = 11;
    let parent_hash = transaction_hash_display(&parent);
    let hash = transaction_hash_display(&raw);
    parent.extend([1, 0, 0]);
    let mut message = 42u32.to_le_bytes().to_vec();
    message.extend(Sha256::digest(&raw));
    raw.push(1);
    let push = |raw: &mut Vec<u8>, size: usize| {
        if size < 253 {
            raw.push(size as u8)
        } else {
            raw.push(0xfd);
            raw.extend((size as u16).to_le_bytes());
        }
    };
    push(&mut raw, signers.len() * 66);
    for &i in signers {
        let signature: Signature = keys[i].sign(&message);
        raw.extend([0x0c, 64]);
        raw.extend(signature.to_bytes());
    }
    push(&mut raw, script.len());
    raw.extend(script);
    Fixture {
        parent,
        parent_hash,
        raw,
        hash,
        selected: fingerprint(public[0].as_bytes()),
    }
}

fn inspect_fixture(f: &Fixture, magic: u32, moved: bool) -> Result<Participation> {
    let mut sample = Participation {
        source: None,
        neox_validators: None,
        network_id: magic,
        genesis: f.parent_hash.clone(),
        from: 1,
        through: 1,
        sampled_tip: 1,
        blocks: vec![],
        validators: vec![],
        selected_key: Some(f.selected.clone()),
        scope: "",
    };
    let seen = Cell::new(false);
    sample.collect(&|method, p| {
        Ok(match method {
            "getblockhash" if p[0] == 0 => json!(f.parent_hash),
            "getblockhash" if moved && seen.replace(true) => json!("aa".repeat(32)),
            "getblockhash" => json!(f.hash),
            "getblockheader" if p[0] == f.parent_hash => json!(STANDARD.encode(&f.parent)),
            "getblockheader" if p[0] == f.hash => json!(STANDARD.encode(&f.raw)),
            _ => anyhow::bail!("unexpected request"),
        })
    })?;
    Ok(sample)
}

#[test]
fn attribution_counts_only_included_keys_for_each_supported_header_layout() -> Result<()> {
    for root in [false, true] {
        for (n, signers) in [(1, vec![0]), (4, vec![1, 2, 3]), (7, vec![0, 2, 3, 4, 6])] {
            let f = fixture(root, n, &signers);
            let report = inspect_fixture(&f, 42, false)?;
            assert_eq!(report.validators.len(), n as usize);
            assert_eq!(report.blocks[0].required, signers.len());
            assert!(report.blocks[0].interval_ms.is_none());
            assert!(report.summary().contains("首块不统计出块间隔"));
            assert_eq!(report.blocks[0].included.len(), signers.len());
            let selected = report
                .validators
                .iter()
                .find(|v| v.fingerprint == f.selected)
                .unwrap();
            assert_eq!(selected.included_blocks, u32::from(signers.contains(&0)));
            assert!(report.summary().contains("当前绑定"));
            assert!(!serde_json::to_string(&report)?.contains(&STANDARD.encode(&f.raw)));
        }
    }
    Ok(())
}

#[test]
fn wrong_network_reorg_or_invalid_witness_never_establishes_participation() {
    let mut f = fixture(false, 4, &[0, 1, 2]);
    assert!(inspect_fixture(&f, 43, false).is_err());
    assert!(inspect_fixture(&f, 42, true).is_err());
    for signers in [vec![0, 1], vec![1, 0, 2], vec![0, 0, 1], vec![0, 1, 2, 3]] {
        assert!(inspect_fixture(&fixture(false, 4, &signers), 42, false).is_err());
    }
    for pos in [0, 4, 84, 109, 110, 111, 120, f.raw.len() - 1] {
        f.raw[pos] ^= 1;
        assert!(inspect_fixture(&f, 42, false).is_err());
        f.raw[pos] ^= 1;
    }
    f.raw.push(0);
    assert!(inspect_fixture(&f, 42, false).is_err());
    for len in 0..110 {
        assert!(Header::decode(&STANDARD.encode(vec![0; len]), 1, &f.hash).is_err());
    }
}
