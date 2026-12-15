use super::super::*;

#[test]
fn wallet_validation_cli_reports_encrypted_nep6_wallet() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let wallet_path = temp_dir.path().join("validator.wallet.json");
    std::fs::write(&wallet_path, valid_nep6_wallet_json())?;
    let wallet_arg = wallet_path.display().to_string();

    let text_action = action_from_args(["neo-nexus", "--validate-wallet", &wallet_arg])?;
    assert!(
        matches!(text_action, CliAction::PrintWithExitCode { text, exit_code: 0 } if text.contains("wallet-validation: ok") && text.contains("encrypted-accounts: 1") && text.contains(VALID_NEP6_CONTRACT_PUBLIC_KEY))
    );

    let json_action = action_from_args(["neo-nexus", "--validate-wallet-json", &wallet_arg])?;
    let CliAction::PrintWithExitCode { text, exit_code: 0 } = json_action else {
        anyhow::bail!("expected wallet validation JSON action");
    };
    let value: serde_json::Value = serde_json::from_str(&text)?;
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["status"], "ok");
    assert_eq!(value["success"], true);
    assert_eq!(value["report"]["encrypted_account_count"], 1);
    assert_eq!(
        value["report"]["contract_public_keys"][0],
        VALID_NEP6_CONTRACT_PUBLIC_KEY
    );
    Ok(())
}

#[test]
fn wallet_profile_import_cli_validates_and_persists_encrypted_metadata() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let wallet_path = temp_dir.path().join("validator.wallet.json");
    std::fs::write(&wallet_path, valid_nep6_wallet_json())?;
    let db_arg = db_path.display().to_string();
    let wallet_arg = wallet_path.display().to_string();

    // A path that is not a workspace is refused rather than created: opening
    // would build a fresh database, and the profile would be imported into a
    // workspace the running console never reads — while the command reported
    // success.
    let missing = temp_dir.path().join("missing.db");
    let missing_arg = missing.display().to_string();
    let refused = action_from_args([
        "neo-nexus",
        "--import-wallet-profile",
        &missing_arg,
        &wallet_arg,
        "validator-wallet-1",
        "Validator wallet 1",
    ]);
    assert!(refused.is_err(), "a missing workspace must be refused");
    assert!(
        !missing.exists(),
        "a refused import must not create a database"
    );

    Repository::open(&db_path)?;

    let action = action_from_args([
        "neo-nexus",
        "--import-wallet-profile",
        &db_arg,
        &wallet_arg,
        "validator-wallet-1",
        "Validator wallet 1",
    ])?;

    assert!(
        matches!(action, CliAction::PrintWithExitCode { text, exit_code: 0 } if text.contains("wallet-profile-import: ok") && text.contains("profile-id: validator-wallet-1") && text.contains(VALID_NEP6_CONTRACT_PUBLIC_KEY))
    );
    let profiles = Repository::open(&db_path)?.list_neo_wallet_profiles()?;
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].id, "validator-wallet-1");
    assert_eq!(
        profiles[0].primary_address,
        "Nemocn5HwBYXiDarSFQ2nJnUC8gHTR2vC3"
    );
    assert_eq!(
        profiles[0].contract_public_keys[0],
        VALID_NEP6_CONTRACT_PUBLIC_KEY
    );
    assert_eq!(profiles[0].encrypted_account_count, 1);
    assert_eq!(profiles[0].wallet_sha256.len(), 64);
    let journalled = Repository::open(&db_path)?.list_recent_events(10)?;
    assert!(
        journalled
            .iter()
            .any(|event| event.kind == crate::events::EventKind::NeoWalletProfileImported),
        "the CLI wallet import must journal its own run"
    );
    let persisted_json = serde_json::to_string(&profiles)?;
    assert!(!persisted_json.contains("6PYW"));
    assert!(!persisted_json.contains("password"));
    Ok(())
}

#[test]
fn wallet_profile_import_cli_refuses_a_wallet_outside_the_workspace() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let db_path = workspace.path().join("neonexus.db");
    Repository::open(&db_path)?;
    let db_arg = db_path.display().to_string();
    let outside_path = outside.path().join("outside.wallet.json");
    std::fs::write(&outside_path, valid_nep6_wallet_json())?;
    let outside_arg = outside_path.display().to_string();
    let refused = action_from_args([
        "neo-nexus",
        "--import-wallet-profile",
        &db_arg,
        &outside_arg,
        "outside-wallet",
        "Outside wallet",
    ]);
    let error = refused.expect_err("a wallet outside the workspace must be refused");
    assert!(
        error.to_string().contains("within the workspace directory"),
        "{error}"
    );
    assert_eq!(
        Repository::open(&db_path)?
            .list_neo_wallet_profiles()?
            .len(),
        0,
        "a refused import must store nothing"
    );

    // A path inside the workspace is stored as its canonical form, the same
    // one the console's verify resolves later.
    let inside = workspace.path().join("inside.wallet.json");
    std::fs::write(&inside, valid_nep6_wallet_json())?;
    let inside_arg = inside.display().to_string();
    let action = action_from_args([
        "neo-nexus",
        "--import-wallet-profile",
        &db_arg,
        &inside_arg,
        "inside-wallet",
        "Inside wallet",
    ])?;
    assert!(matches!(
        action,
        CliAction::PrintWithExitCode { exit_code: 0, .. }
    ));
    let profiles = Repository::open(&db_path)?.list_neo_wallet_profiles()?;
    assert_eq!(
        profiles[0].source_path,
        inside.canonicalize()?.display().to_string()
    );
    Ok(())
}

#[test]
fn wallet_validation_cli_rejects_plaintext_secret_material() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let wallet_path = temp_dir.path().join("plaintext.wallet.json");
    std::fs::write(
        &wallet_path,
        serde_json::json!({
            "name": "Unsafe wallet",
            "version": "3.0",
            "scrypt": {"n": 16384, "r": 8, "p": 8},
            "accounts": [{
                "address": "AQLASLtT6pWbThcSCYU1biVqhMnzhTgLFq",
                "isDefault": true,
                "key": "Kzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
                "contract": {"script": "00"}
            }],
            "private_key": "Kzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"
        })
        .to_string(),
    )?;
    let wallet_arg = wallet_path.display().to_string();

    let action = action_from_args(["neo-nexus", "--validate-wallet", &wallet_arg])?;

    assert!(
        matches!(action, CliAction::PrintWithExitCode { text, exit_code: 1 } if text.contains("wallet-validation: failed") && text.contains("plaintext"))
    );
    Ok(())
}

#[test]
fn wallet_validation_cli_rejects_address_contract_mismatch() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let wallet_path = temp_dir.path().join("mismatched.wallet.json");
    let mut wallet: serde_json::Value = serde_json::from_str(&valid_nep6_wallet_json())?;
    wallet["accounts"][0]["contract"]["script"] =
        serde_json::Value::String(format!("0c2102{}4156e7b327", "a".repeat(64)));
    std::fs::write(&wallet_path, serde_json::to_string_pretty(&wallet)?)?;
    let wallet_arg = wallet_path.display().to_string();

    let action = action_from_args(["neo-nexus", "--validate-wallet", &wallet_arg])?;

    assert!(
        matches!(action, CliAction::PrintWithExitCode { text, exit_code: 1 } if text.contains("wallet-validation: failed") && text.contains("address does not match contract script"))
    );
    Ok(())
}

/// A CLI wallet import whose journal entry cannot be written still stores the
/// profile and names the missing entry.
#[test]
fn wallet_profile_import_cli_reports_a_missing_journal_entry() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let wallet_path = temp_dir.path().join("validator.wallet.json");
    std::fs::write(&wallet_path, valid_nep6_wallet_json())?;
    Repository::open(&db_path)?;
    rusqlite::Connection::open(&db_path)?.execute(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        [],
    )?;
    let db_arg = db_path.display().to_string();
    let wallet_arg = wallet_path.display().to_string();
    let action = action_from_args([
        "neo-nexus",
        "--import-wallet-profile",
        &db_arg,
        &wallet_arg,
        "validator-wallet-2",
        "Validator wallet 2",
    ])?;
    let CliAction::PrintWithExitCode { text, exit_code } = action else {
        anyhow::bail!("expected a wallet profile import answer");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(text.contains("wallet-profile-import: ok"), "{text}");
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    assert!(Repository::open(&db_path)?
        .list_neo_wallet_profiles()?
        .iter()
        .any(|profile| profile.id == "validator-wallet-2"));
    Ok(())
}
