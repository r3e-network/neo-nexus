use super::*;
#[path = "neox_headers.rs"]
mod fixtures;
use fixtures::*;
#[path = "neox_monitor.rs"]
mod monitor_tests;

#[test]
fn public_chain_ecdsa_first_blocks_match_real_genesis() -> Result<()> {
    for (genesis, first) in [(MAIN_GENESIS, MAIN_ONE), (T4_GENESIS, T4_ONE)] {
        let p = XHeader::parse(&block(genesis), 0)?;
        let h = XHeader::parse(&block(first), 1)?;
        assert_eq!(p.hash, h.parent);
        let approval = verify(&p, &h, 1, 7)?;
        assert_eq!(approval.included.len(), 5);
        assert_eq!(approval.required, 5);
        assert!(matches!(approval.seal.unwrap().scheme, Scheme::Ecdsa));
        let extra = Extra::parse(h.extra(), 7)?;
        let message = h.rlp(extra.prefix);
        assert!(extra.verify(&message, &[0; 32]).is_err());
        let mut dup = h.extra().to_vec();
        dup.copy_within(141..206, 206);
        assert!(Extra::parse(&dup, 7)?.verify(&message, p.mix()).is_err());
        assert!(extra.verify(b"wrong message", p.mix()).is_err());
    }
    Ok(())
}

#[test]
fn public_bls_seals_use_version_specific_sign_and_raw_rlp() -> Result<()> {
    for (index, height) in [(T4_V1, 0x1f_dd40), (T4_V2, 0x39_3870)] {
        let h = XHeader::parse(&block(index), height)?;
        let extra = Extra::parse(h.extra(), 7)?;
        assert!(extra.threshold);
        let msg = h.rlp(extra.prefix);
        assert!(extra.verify(&msg, h.mix())?.is_empty());
        assert!(extra.verify(&Keccak256::digest(&msg), h.mix()).is_err());
        let mut bad = h.extra().to_vec();
        bad[82] ^= 0x20;
        assert!(Extra::parse(&bad, 7)?.verify(&msg, h.mix()).is_err());
    }
    let p = XHeader::parse(&block(MAIN_PARENT), 7_146_020)?;
    let h = XHeader::parse(&block(MAIN_CHILD), 7_146_021)?;
    assert_eq!(h.parent, p.hash);
    let approval = verify(&p, &h, 7_146_021, 7)?;
    assert!(matches!(
        approval.seal.unwrap().scheme,
        Scheme::BlsThreshold
    ));
    assert!(approval.included.is_empty());
    assert_eq!(approval.interval_ms, Some(5000));
    Ok(())
}

#[test]
fn header_fields_and_payload_must_be_complete_and_canonical() {
    for (field, value) in [
        ("gasUsed", json!("0x00")),
        ("timestamp", json!("0x1")),
        ("blobGasUsed", Value::Null),
        ("requestsHash", Value::Null),
        ("nonce", json!("0x1")),
        ("extraData", json!("0x01")),
    ] {
        let mut b = block(MAIN_CHILD);
        b[field] = value;
        assert!(XHeader::parse(&b, 7_146_021).is_err(), "{field}");
    }
    for bytes in [&[][..], &[0], &[1, 1], &[2, 3], &[3, 0]] {
        assert!(Extra::parse(bytes, 7).is_err());
    }
}
