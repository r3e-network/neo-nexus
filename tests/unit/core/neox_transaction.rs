use super::*;

#[test]
fn gas_is_exact_across_the_full_supported_range() {
    for n in [1, 60, 42_000, UNIT - 1, UNIT, UNIT + 1, u128::MAX] {
        assert_eq!(parse_gas(&format_gas(n)).unwrap(), n);
    }
    for text in [
        "",
        "0",
        "+1",
        "1e-18",
        ".1",
        "1.",
        "1..1",
        "-2",
        "0.0000000000000000001",
        "340282366920938463463.374607431768211456",
    ] {
        assert!(parse_gas(text).is_err(), "{text}");
    }
    for text in [
        "0x",
        "0x01",
        "0x-1",
        "0x+1",
        "0x100000000000000000000000000000000",
    ] {
        assert!(quantity(&json!(text)).is_err());
    }
}

#[test]
fn normalized_addresses_match_eip55_and_reject_corrupted_case() {
    let canonical = "0x5AEDA56215b167893e80B4fE645BA6d5Bab767DE";
    assert_eq!(
        checked_address(&canonical.to_ascii_lowercase()).unwrap(),
        canonical
    );
    assert_eq!(checked_address(canonical).unwrap(), canonical);
    assert!(checked_address("0x5aEDA56215b167893e80B4fE645BA6d5Bab767DE").is_err());
    assert!(checked_address(&canonical[2..]).is_err());
}
