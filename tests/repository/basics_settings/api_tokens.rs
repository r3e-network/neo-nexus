use super::*;
use neo_nexus::wallet::TokenPermission;

#[test]
fn create_and_list_api_tokens() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let database = home.path().join("neonexus.db");
    let repo = Repository::open(&database).expect("workspace opens");

    let (token1, secret1) = repo
        .create_api_token("metrics-collector", vec![TokenPermission::ReadFleet], None)
        .expect("token 1 created");
    assert!(!secret1.is_empty());
    assert_eq!(token1.name, "metrics-collector");
    assert_eq!(token1.permissions, vec![TokenPermission::ReadFleet]);

    let (token2, secret2) = repo
        .create_api_token(
            "ci-admin",
            vec![TokenPermission::AdminAll, TokenPermission::ReadReadiness],
            Some(i64::MAX),
        )
        .expect("token 2 created");
    assert!(!secret2.is_empty());
    assert_eq!(token2.name, "ci-admin");

    let list = repo.list_api_tokens().expect("tokens listed");
    assert_eq!(list.len(), 2);
    assert!(list.iter().any(|t| t.id == token1.id));
    assert!(list.iter().any(|t| t.id == token2.id));
}

#[test]
fn verify_token_secret_and_expiration() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let database = home.path().join("neonexus.db");
    let repo = Repository::open(&database).expect("workspace opens");

    let (token, secret) = repo
        .create_api_token("active-token", vec![TokenPermission::ReadFleet], None)
        .expect("token created");

    let verified = repo.verify_token_secret(&secret).expect("verify succeeds");
    assert!(verified.is_some());
    assert_eq!(verified.unwrap().id, token.id);

    let wrong = repo
        .verify_token_secret("totally-invalid-secret")
        .expect("verify succeeds");
    assert!(wrong.is_none());

    // Expired token (in the past: unix timestamp 1000)
    let (_expired_token, expired_secret) = repo
        .create_api_token(
            "expired-token",
            vec![TokenPermission::ReadFleet],
            Some(1000),
        )
        .expect("expired token created");

    let result = repo
        .verify_token_secret(&expired_secret)
        .expect("verify runs");
    assert!(result.is_none(), "expired tokens must be rejected");
}

#[test]
fn delete_api_token() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let database = home.path().join("neonexus.db");
    let repo = Repository::open(&database).expect("workspace opens");

    let (token, _secret) = repo
        .create_api_token("temp-token", vec![TokenPermission::ReadFleet], None)
        .expect("token created");

    let deleted = repo
        .delete_api_token(&token.id.to_string())
        .expect("delete succeeds");
    assert_eq!(deleted, 1);

    let deleted_again = repo
        .delete_api_token(&token.id.to_string())
        .expect("delete succeeds");
    assert_eq!(deleted_again, 0);

    let list = repo.list_api_tokens().expect("list succeeds");
    assert!(list.is_empty());
}

/// Re-provisioning an instance's agent credential is how an operator
/// responds to a leaked secret, so the token it replaces must stop working
/// — and a token scoped to another instance must survive untouched.
#[test]
fn rotating_an_agent_token_revokes_only_the_one_it_replaces() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let database = home.path().join("neonexus.db");
    let repo = Repository::open(&database).expect("workspace opens");

    let (_first, first_secret) = repo
        .create_api_token(
            "hermes-agent-node-1",
            vec![TokenPermission::HermesAgent("node-1".to_string())],
            None,
        )
        .expect("first token created");
    let (_second, second_secret) = repo
        .create_api_token(
            "hermes-agent-node-1",
            vec![TokenPermission::HermesAgent("node-1".to_string())],
            None,
        )
        .expect("second token created");
    let (_neighbour, neighbour_secret) = repo
        .create_api_token(
            "hermes-agent-node-10",
            vec![TokenPermission::HermesAgent("node-10".to_string())],
            None,
        )
        .expect("neighbour token created");
    let (_fleet, fleet_secret) = repo
        .create_api_token("metrics", vec![TokenPermission::ReadFleet], None)
        .expect("fleet token created");
    // Issued for something broader than this instance: revoking it here would
    // silently break whatever else holds it, so it is counted, not deleted.
    let (_shared, shared_secret) = repo
        .create_api_token(
            "shared-ci",
            vec![
                TokenPermission::HermesAgent("node-1".to_string()),
                TokenPermission::ReadFleet,
            ],
            None,
        )
        .expect("shared token created");

    let rotation = repo
        .rotate_api_token_for_permission(
            &TokenPermission::HermesAgent("node-1".to_string()),
            "hermes-agent-node-1",
            None,
        )
        .expect("rotation succeeds");
    let rotated = rotation.token;
    let rotated_secret = rotation.secret;

    assert_eq!(
        rotation.revoked, 2,
        "both earlier credentials must be revoked"
    );
    assert_eq!(
        rotation.retained, 1,
        "the token that also carries a fleet grant must be reported, not deleted"
    );
    assert!(
        repo.verify_token_secret(&shared_secret)
            .expect("verify runs")
            .is_some(),
        "a token issued for something broader must keep working"
    );
    assert_eq!(
        rotated.permissions,
        vec![TokenPermission::HermesAgent("node-1".to_string())]
    );
    assert!(repo
        .verify_token_secret(&first_secret)
        .expect("verify runs")
        .is_none());
    assert!(repo
        .verify_token_secret(&second_secret)
        .expect("verify runs")
        .is_none());
    assert_eq!(
        repo.verify_token_secret(&rotated_secret)
            .expect("verify runs")
            .map(|token| token.id),
        Some(rotated.id)
    );
    assert!(
        repo.verify_token_secret(&neighbour_secret)
            .expect("verify runs")
            .is_some(),
        "a token scoped to another instance must not be revoked"
    );
    assert!(
        repo.verify_token_secret(&fleet_secret)
            .expect("verify runs")
            .is_some(),
        "an unrelated token must not be revoked"
    );

    // One credential that speaks only for this instance, plus the shared one
    // the caller was told about.
    let live = repo
        .list_api_tokens()
        .expect("tokens listed")
        .into_iter()
        .filter(|token| {
            token
                .permissions
                .contains(&TokenPermission::HermesAgent("node-1".to_string()))
        })
        .count();
    assert_eq!(live, 2);
    let confined = repo
        .list_api_tokens()
        .expect("tokens listed")
        .into_iter()
        .filter(|token| {
            token.permissions == vec![TokenPermission::HermesAgent("node-1".to_string())]
        })
        .count();
    assert_eq!(confined, 1, "exactly one confined credential survives");
}

#[test]
fn corrupted_token_records_fail_explicitly() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let database = home.path().join("neonexus.db");
    let repo = Repository::open(&database).expect("workspace opens");

    let conn = rusqlite::Connection::open(&database).expect("sqlite opens");

    // Corrupt UUID: ensure it does NOT silently default to Uuid::nil()
    conn.execute(
        "INSERT INTO api_tokens (id, name, permissions, created_at_unix, expires_at_unix, secret_hash)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            "not-a-valid-uuid",
            "corrupt-uuid",
            "read_fleet",
            100,
            None::<i64>,
            vec![0u8; 32],
        ],
    )
    .expect("corrupt row inserted");

    let err = repo.list_api_tokens();
    assert!(
        err.is_err(),
        "malformed UUID must return explicit error, not default"
    );
}

/// Rotation must not treat a token that also carries a grant this build does
/// not recognise as if that unknown grant did not exist: doing so would delete
/// a credential that was issued for something else.
#[test]
fn rotation_retains_a_token_that_carries_an_unknown_grant() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let database = home.path().join("neonexus.db");
    let repo = Repository::open(&database).expect("workspace opens");
    let (_token, secret) = repo
        .create_api_token(
            "future-hermes-token",
            vec![TokenPermission::HermesAgent("node-1".to_string())],
            None,
        )
        .expect("token created");
    rusqlite::Connection::open(&database)
        .expect("sqlite opens")
        .execute(
            "UPDATE api_tokens SET permissions = permissions || ',future_permission' WHERE name = 'future-hermes-token'",
            [],
        )
        .expect("append an unknown grant");

    let rotation = repo
        .rotate_api_token_for_permission(
            &TokenPermission::HermesAgent("node-1".to_string()),
            "future-hermes-token",
            None,
        )
        .expect("rotation succeeds");
    assert_eq!(rotation.revoked, 0, "the token carries another grant");
    assert_eq!(rotation.retained, 1);
    assert!(
        repo.verify_token_secret(&secret)
            .expect("verify runs")
            .is_some(),
        "a token with an unknown extra grant must not be revoked"
    );
}
