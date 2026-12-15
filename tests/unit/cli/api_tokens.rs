use super::*;

#[test]
fn api_tokens_cli_lifecycle_round_trip() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    drop(repository);

    let db_arg = db_path.display().to_string();

    // A path that is not a workspace is refused rather than created: opening
    // would build a fresh database, and the token would be minted into a
    // workspace the running console never reads — while the command handed out
    // a credential and reported success.
    let missing = temp_dir.path().join("missing.db");
    let missing_arg = missing.display().to_string();
    let refused = action_from_args(["neo-nexus", "--create-api-token", &missing_arg, "ci"]);
    assert!(refused.is_err(), "a missing workspace must be refused");
    assert!(
        !missing.exists(),
        "a refused create must not build a database"
    );

    // 1. Initially empty list
    let list_empty = action_from_args(["neo-nexus", "--list-api-tokens", &db_arg])?;
    match list_empty {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            assert!(text.contains("No API tokens in workspace"));
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }

    // 2. Create token
    let create_action = action_from_args([
        "neo-nexus",
        "--create-api-token",
        &db_arg,
        "ci-builder",
        "read_fleet,read_readiness",
    ])?;
    match create_action {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            assert!(text.contains("Created API token 'ci-builder'"));
            assert!(text.contains("read_fleet, read_readiness"));
            assert!(text.contains("Bearer Token"));
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }

    // 3. List table contains created token
    let list_action = action_from_args(["neo-nexus", "--list-api-tokens", &db_arg])?;
    match list_action {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            assert!(text.contains("TOKEN ID"));
            assert!(text.contains("ci-builder"));
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }

    // 4. List json returns valid array
    let list_json = action_from_args(["neo-nexus", "--list-api-tokens-json", &db_arg])?;
    let token_id = match list_json {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            let val: serde_json::Value = serde_json::from_str(&text)?;
            let arr = val.as_array().expect("array");
            assert_eq!(arr.len(), 1);
            assert_eq!(arr[0]["name"], "ci-builder");
            arr[0]["id"].as_str().unwrap().to_string()
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    };

    // 5. Revoke token
    let revoke_action = action_from_args(["neo-nexus", "--revoke-api-token", &db_arg, &token_id])?;
    match revoke_action {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            assert!(text.contains("Revoked API token"));
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }

    let journalled = Repository::open(&db_path)?.list_recent_events(20)?;
    assert!(
        journalled
            .iter()
            .any(|event| event.kind == EventKind::ApiTokenCreated),
        "the CLI token create must journal its own run"
    );
    assert!(
        journalled
            .iter()
            .any(|event| event.kind == EventKind::ApiTokenDeleted),
        "the CLI token revoke must journal its own run"
    );
    // 6. List is empty again
    let list_after = action_from_args(["neo-nexus", "--list-api-tokens", &db_arg])?;
    match list_after {
        CliAction::PrintWithExitCode { text, exit_code } => {
            assert_eq!(exit_code, 0);
            assert!(text.contains("No API tokens in workspace"));
        }
        other => anyhow::bail!("expected PrintWithExitCode, got {other:?}"),
    }

    Ok(())
}

/// Token creation and revocation still complete when the journal insert fails,
/// and name the missing entry.
#[test]
fn api_token_cli_reports_a_missing_journal_entry() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    Repository::open(&db_path)?;
    rusqlite::Connection::open(&db_path)?.execute(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        [],
    )?;
    let db_arg = db_path.display().to_string();
    let create = action_from_args(["neo-nexus", "--create-api-token", &db_arg, "ci-journal"])?;
    let CliAction::PrintWithExitCode { text, exit_code } = create else {
        anyhow::bail!("expected a token create answer");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(text.contains("Created API token 'ci-journal'"), "{text}");
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    let token = Repository::open(&db_path)?
        .list_api_tokens()?
        .into_iter()
        .find(|token| token.name == "ci-journal")
        .expect("token created");
    let revoke = action_from_args([
        "neo-nexus",
        "--revoke-api-token",
        &db_arg,
        &token.id.to_string(),
    ])?;
    let CliAction::PrintWithExitCode { text, exit_code } = revoke else {
        anyhow::bail!("expected a token revoke answer");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(text.contains("Revoked API token"), "{text}");
    assert!(
        text.contains("warning: the journal entry could not be recorded"),
        "{text}"
    );
    assert!(Repository::open(&db_path)?.list_api_tokens()?.is_empty());
    Ok(())
}

/// Rotating from the CLI replaces the stored secret, journals the rotation
/// and refuses an unknown token id.
#[test]
fn rotate_api_token_cli_replaces_the_secret_and_journals() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    let repository = Repository::open(&db_path)?;
    let (token, old_secret) = repository.create_api_token(
        "ci-rotating",
        vec![crate::core::security::TokenPermission::ReadFleet],
        None,
    )?;
    drop(repository);
    let db_arg = db_path.display().to_string();
    let rotate = action_from_args([
        "neo-nexus",
        "--rotate-api-token",
        &db_arg,
        &token.id.to_string(),
    ])?;
    let CliAction::PrintWithExitCode { text, exit_code } = rotate else {
        anyhow::bail!("expected a token rotate answer");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(text.contains("Rotated API token 'ci-rotating'"), "{text}");
    assert!(text.contains("Bearer Token"), "{text}");
    let repository = Repository::open(&db_path)?;
    let tokens = repository.list_api_tokens()?;
    assert_eq!(tokens.len(), 1, "rotation keeps one key in place");
    assert_eq!(tokens[0].id, token.id);
    assert_ne!(tokens[0].secret_hash, token.secret_hash);
    assert!(!tokens[0].verify(&old_secret));
    assert!(repository
        .list_recent_events(20)?
        .iter()
        .any(|event| event.kind == EventKind::ApiTokenRotated));
    let missing = action_from_args([
        "neo-nexus",
        "--rotate-api-token",
        &db_arg,
        "00000000-0000-0000-0000-000000000000",
    ]);
    assert!(missing.is_err(), "an unknown token id must be refused");
    Ok(())
}

/// Creating from the CLI can carry an expiry in days, and a bad value
/// issues nothing.
#[test]
fn create_api_token_cli_accepts_an_optional_expiry_in_days() -> Result<()> {
    let temp_dir = tempfile::tempdir()?;
    let db_path = temp_dir.path().join("neonexus.db");
    Repository::open(&db_path)?;
    let db_arg = db_path.display().to_string();
    let created = action_from_args([
        "neo-nexus",
        "--create-api-token",
        &db_arg,
        "ci-expiring",
        "read_fleet",
        "30",
    ])?;
    let CliAction::PrintWithExitCode { text, exit_code } = created else {
        anyhow::bail!("expected a token create answer");
    };
    assert_eq!(exit_code, 0, "{text}");
    assert!(text.contains("Created API token 'ci-expiring'"), "{text}");
    let repository = Repository::open(&db_path)?;
    let token = repository
        .list_api_tokens()?
        .into_iter()
        .find(|token| token.name == "ci-expiring")
        .expect("token created");
    let expires = token.expires_at_unix.expect("expiry recorded");
    let expected = token.created_at_unix + 30 * 86_400;
    assert!(
        (expires - expected).abs() <= 5,
        "expiry {expires} should be about 30 days after creation {}",
        token.created_at_unix
    );
    let refused = action_from_args([
        "neo-nexus",
        "--create-api-token",
        &db_arg,
        "ci-bad-expiry",
        "read_fleet",
        "abc",
    ]);
    assert!(refused.is_err(), "a non-numeric expiry must be refused");
    assert_eq!(repository.list_api_tokens()?.len(), 1);
    Ok(())
}
