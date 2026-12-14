use super::*;

pub(super) fn check_wallet_provisioning_document(
    checks: &mut Vec<LaunchPackValidationCheck>,
    manifest: &DeploymentManifest,
    document: &WalletProvisioningDocument,
) {
    add_check(
        checks,
        "secret-provisioning",
        "wallet-provisioning-json",
        LaunchPackValidationStatus::Pass,
        "wallet provisioning JSON parsed".to_string(),
    );
    add_check(
        checks,
        "secret-provisioning",
        "wallet-provisioning-schema",
        if document.schema_version == WALLET_PROVISIONING_SCHEMA_VERSION {
            LaunchPackValidationStatus::Pass
        } else {
            LaunchPackValidationStatus::Fail
        },
        format!(
            "document schema {}; expected {}",
            document.schema_version, WALLET_PROVISIONING_SCHEMA_VERSION
        ),
    );
    add_check(
        checks,
        "secret-provisioning",
        "wallet-provisioning-policy",
        if document.secret_material_policy == SECRET_PROVISIONING_POLICY
            && document.generated_secret_count == 0
        {
            LaunchPackValidationStatus::Pass
        } else {
            LaunchPackValidationStatus::Fail
        },
        format!(
            "policy {}, generated secrets {}",
            document.secret_material_policy, document.generated_secret_count
        ),
    );

    let expected_entries = wallet_provisioning_entries(manifest);
    let expected_wallet_references = expected_entries
        .iter()
        .filter(|entry| entry.wallet_path.is_some())
        .count();
    let expected_missing_references = expected_entries
        .iter()
        .filter(|entry| entry.wallet_path.is_none())
        .count();
    let counts_match = document.required_wallet_count == expected_entries.len()
        && document.entries.len() == expected_entries.len()
        && document.wallet_reference_count == expected_wallet_references
        && document.missing_wallet_reference_count == expected_missing_references;
    add_check(
        checks,
        "secret-provisioning",
        "wallet-provisioning-counts",
        if counts_match {
            LaunchPackValidationStatus::Pass
        } else {
            LaunchPackValidationStatus::Fail
        },
        // A failing check has to say what does not match. Printing only the
        // entry count left the common case — the same number of entries, a
        // different number of wallet references — looking like a pass.
        if counts_match {
            format!(
                "document entries {}, expected {}",
                document.entries.len(),
                expected_entries.len()
            )
        } else {
            format!(
                "document entries {}, required {}, wallet references {}, missing references {}; expected entries {}, required {}, wallet references {}, missing references {}",
                document.entries.len(),
                document.required_wallet_count,
                document.wallet_reference_count,
                document.missing_wallet_reference_count,
                expected_entries.len(),
                expected_entries.len(),
                expected_wallet_references,
                expected_missing_references
            )
        },
    );
    let entries_match = document.entries == expected_entries;
    add_check(
        checks,
        "secret-provisioning",
        "wallet-provisioning-entries",
        if entries_match {
            LaunchPackValidationStatus::Pass
        } else {
            LaunchPackValidationStatus::Fail
        },
        // The message used to be the same sentence for both outcomes, so a
        // FAIL line asserted that the entries match.
        if entries_match {
            "wallet provisioning entries match committee signer references".to_string()
        } else {
            format!(
                "document has {} entries, committee signer references expect {}; they differ",
                document.entries.len(),
                expected_entries.len()
            )
        },
    );
}
