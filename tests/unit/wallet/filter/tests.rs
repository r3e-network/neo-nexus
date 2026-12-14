use super::*;

#[test]
fn wallet_profile_filter_matches_operator_fields() {
    let profiles = [
        profile("validator-a", "Validator A", "AQLa", false),
        profile("backup-b", "Backup B", "AK2n", true),
    ];
    let is_used = |profile: &NeoWalletProfile| profile.id == "backup-b";

    assert_ids(
        &profiles,
        NeoWalletProfileFilter::new(None, "validator"),
        &is_used,
        &["validator-a"],
    );
    assert_ids(
        &profiles,
        NeoWalletProfileFilter::new(None, "AK2n"),
        &is_used,
        &["backup-b"],
    );
    assert_ids(
        &profiles,
        NeoWalletProfileFilter::new(None, "PUBKEY-b"),
        &is_used,
        &["backup-b"],
    );
    assert_ids(
        &profiles,
        NeoWalletProfileFilter::new(None, "unused"),
        &is_used,
        &["validator-a"],
    );
}

#[test]
fn wallet_profile_filter_combines_usage_and_query() {
    let profiles = [
        profile("validator-a", "Validator A", "AQLa", true),
        profile("validator-b", "Validator B", "AK2n", false),
        profile("observer", "Observer", "Abcd", true),
    ];
    let is_used = |profile: &NeoWalletProfile| profile.id != "validator-b";
    let filter = NeoWalletProfileFilter::new(Some(true), "validator");

    assert_ids(&profiles, filter, &is_used, &["validator-a"]);
}

/// Usage is answered by the caller, not read from the stored column.
///
/// `last_used_at_unix` records when a profile was last bound. A wallet
/// released since then is stamped and is not in use; a wallet bound now may
/// carry no stamp at all. Reading the column instead called a wallet that was
/// signing unused, and a wallet nobody had ever bound used.
#[test]
fn wallet_profile_usage_is_answered_by_the_caller_not_the_stored_column() {
    let profiles = [
        profile("released", "Released", "AQLa", true),
        profile("leased", "Leased", "AK2n", false),
    ];
    let is_used = |profile: &NeoWalletProfile| profile.id == "leased";

    assert_ids(
        &profiles,
        NeoWalletProfileFilter::new(Some(true), ""),
        &is_used,
        &["leased"],
    );
    assert_ids(
        &profiles,
        NeoWalletProfileFilter::new(Some(false), ""),
        &is_used,
        &["released"],
    );
}

fn assert_ids(
    profiles: &[NeoWalletProfile],
    filter: NeoWalletProfileFilter,
    is_used: &dyn Fn(&NeoWalletProfile) -> bool,
    ids: &[&str],
) {
    let filtered = filter_neo_wallet_profiles(profiles, &filter, is_used);
    let actual = filtered
        .iter()
        .map(|profile| profile.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(actual.as_slice(), ids);
}

fn profile(id: &str, label: &str, address: &str, used: bool) -> NeoWalletProfile {
    NeoWalletProfile {
        id: id.to_string(),
        label: label.to_string(),
        source_path: format!("/wallets/{id}.json"),
        wallet_version: Some("3.0".to_string()),
        primary_address: address.to_string(),
        contract_public_keys: vec![format!("PUBKEY-{id}")],
        wallet_sha256: "a".repeat(64),
        account_count: 1,
        encrypted_account_count: 1,
        default_account_count: 1,
        watch_only_account_count: 0,
        validated_at_unix: 1_800_000_000,
        last_used_at_unix: used.then_some(1_800_000_100),
    }
}
