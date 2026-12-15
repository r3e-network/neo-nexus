//! Repository methods for API token management.
//!
//! Provides CRUD operations for API authentication tokens that allow programmatic
//! access to protected web routes via Bearer token headers.

use super::*;
use crate::wallet::{sha256_bytes, ApiToken, TokenPermission};
use rusqlite::TransactionBehavior;

/// What rotating one permission's tokens did.
///
/// `retained` is not a rounding detail: a credential that carries this
/// permission alongside a broader grant was issued for something else, and
/// deleting it here would silently break whatever else holds it. It still
/// grants the permission being rotated, so the caller has to say so rather
/// than report a clean rotation.
pub struct ApiTokenRotation {
    pub token: ApiToken,
    pub secret: String,
    /// Credentials revoked because this permission was all they carried.
    pub revoked: usize,
    /// Credentials left in place because they carry other grants too.
    pub retained: usize,
}

impl Repository {
    /// List all API tokens ordered by creation date (newest first).
    ///
    /// # Returns
    /// A vector of API tokens sorted by created_at_unix descending
    pub fn list_api_tokens(&self) -> Result<Vec<ApiToken>> {
        let connection = self.connection()?;

        let mut statement = connection.prepare(
            "SELECT id, name, permissions, created_at_unix, expires_at_unix, secret_hash
             FROM api_tokens
             ORDER BY created_at_unix DESC",
        )?;

        let tokens = statement
            .query_map([], row_to_api_token)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("failed to read API tokens from database")?;

        Ok(tokens)
    }

    /// Create a new API token and store it in the database.
    ///
    /// This is the ONLY time the plaintext secret is returned - after this, only
    /// the hash is stored. The token metadata is persisted to the database.
    ///
    /// # Arguments
    /// * `name` - Human-readable name for this token
    /// * `permissions` - Vector of permissions to grant
    /// * `expires_at_unix` - Optional expiration timestamp
    ///
    /// # Returns
    /// A tuple containing the stored token and its plaintext secret
    pub fn create_api_token(
        &self,
        name: &str,
        permissions: Vec<TokenPermission>,
        expires_at_unix: Option<i64>,
    ) -> Result<(ApiToken, String)> {
        let (mut token, plaintext_secret) = ApiToken::generate(name, permissions.clone());

        // Set expiration if provided
        if let Some(expiry) = expires_at_unix {
            token.expires_at_unix = Some(expiry);
        }

        let permissions_csv = permissions
            .into_iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(",");

        let connection = self.connection()?;

        connection.execute(
            "INSERT INTO api_tokens (id, name, permissions, created_at_unix, expires_at_unix, secret_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                token.id.to_string(),
                token.name,
                permissions_csv,
                token.created_at_unix,
                token.expires_at_unix,
                token.secret_hash,
            ],
        )?;

        Ok((token, plaintext_secret))
    }

    /// Replace one token's secret in place, keeping its identifier, name,
    /// grants and expiry.
    ///
    /// Rotation runs in one IMMEDIATE transaction so two clicks cannot both
    /// read the old row and report success: the second waits, then sees the
    /// fresh hash and rotates again, or the old secret would already be dead.
    /// The new plaintext is returned once and never stored. An expired token
    /// cannot be rotated back to life; the operator has to create a new key.
    pub fn rotate_api_token(&self, token_id: &str) -> Result<(ApiToken, String)> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = {
            let mut statement = transaction.prepare(
                "SELECT id, name, permissions, created_at_unix, expires_at_unix, secret_hash
                 FROM api_tokens WHERE id = ?1",
            )?;
            let rows = statement
                .query_map(params![token_id], row_to_api_token)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter().next()
        }
        .with_context(|| format!("API token {token_id} was not found"))?;
        anyhow::ensure!(
            !existing.is_expired(),
            "API token {token_id} has expired; create a new key instead of rotating it"
        );
        let (mut token, plaintext_secret) =
            ApiToken::generate(&existing.name, existing.permissions);
        token.id = existing.id;
        token.created_at_unix = existing.created_at_unix;
        token.expires_at_unix = existing.expires_at_unix;
        let updated = transaction.execute(
            "UPDATE api_tokens SET secret_hash = ?1 WHERE id = ?2",
            params![token.secret_hash, token_id],
        )?;
        anyhow::ensure!(updated == 1, "API token {token_id} could not be updated");
        transaction.commit()?;
        Ok((token, plaintext_secret))
    }

    /// Rotate the tokens that hold `permission` and nothing else: those are
    /// revoked and a fresh token is minted in the same transaction.
    ///
    /// Rotation has to be atomic for two reasons. An operator who
    /// re-provisions because a credential leaked must not be left with two
    /// live credentials because a second click interleaved with the first,
    /// and must not be left with none because the process stopped between
    /// the revoke and the mint.
    ///
    /// A token that also carries a broader grant is left alone and counted in
    /// `retained`, for the reason recorded on [`ApiTokenRotation`].
    pub fn rotate_api_token_for_permission(
        &self,
        permission: &TokenPermission,
        name: &str,
        expires_at_unix: Option<i64>,
    ) -> Result<ApiTokenRotation> {
        let (mut token, plaintext_secret) = ApiToken::generate(name, vec![permission.clone()]);
        if let Some(expiry) = expires_at_unix {
            token.expires_at_unix = Some(expiry);
        }

        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;

        // Matched in Rust rather than with SQL: permissions are stored as a
        // comma-separated list, and a substring match would revoke a token
        // scoped to `node-1` when the caller asked about `node-10`.
        let existing = {
            let mut statement = transaction.prepare("SELECT id, permissions FROM api_tokens")?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows
        };
        let mut revoked = 0usize;
        let mut retained = 0usize;
        let wanted = permission.to_string();
        for (id, permissions_csv) in existing {
            // Compare the raw stored grants, not only those this build can
            // parse: a token carrying a permission added by a newer build must
            // count as broader and be retained, or rotating one grant would
            // delete a credential that also holds another.
            let grants = stored_grants(&permissions_csv);
            if !grants.iter().any(|held| *held == wanted) {
                continue;
            }
            if grants.iter().all(|held| *held == wanted) {
                revoked +=
                    transaction.execute("DELETE FROM api_tokens WHERE id = ?1", params![id])?;
            } else {
                retained += 1;
            }
        }

        transaction.execute(
            "INSERT INTO api_tokens (id, name, permissions, created_at_unix, expires_at_unix, secret_hash)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                token.id.to_string(),
                token.name,
                permission.to_string(),
                token.created_at_unix,
                token.expires_at_unix,
                token.secret_hash,
            ],
        )?;
        transaction.commit()?;

        Ok(ApiTokenRotation {
            token,
            secret: plaintext_secret,
            revoked,
            retained,
        })
    }

    /// Delete an API token by ID.
    ///
    /// # Arguments
    /// * `token_id` - UUID string of the token to delete
    ///
    /// # Returns
    /// Number of rows deleted (0 or 1)
    pub fn delete_api_token(&self, token_id: &str) -> Result<usize> {
        let connection = self.connection()?;

        let id = Uuid::parse_str(token_id)
            .with_context(|| format!("invalid UUID for API token: {token_id}"))?;

        let deleted = connection.execute(
            "DELETE FROM api_tokens WHERE id = ?1",
            params![id.to_string()],
        )?;

        Ok(deleted)
    }

    /// Verify an API token secret against stored hashes.
    ///
    /// This method hashes the provided secret and compares it to stored hashes.
    /// It also checks if the token has expired before returning it.
    ///
    /// # Arguments
    /// * `provided_secret` - The plaintext secret to verify
    ///
    /// # Returns
    /// Some(ApiToken) if verification succeeds and token is not expired,
    /// None if no match found or token is expired
    pub fn verify_token_secret(&self, provided_secret: &str) -> Result<Option<ApiToken>> {
        let provided_hash = sha256_bytes(provided_secret.as_bytes());

        let connection = self.connection()?;

        let maybe_token = connection.query_row(
            "SELECT id, name, permissions, created_at_unix, expires_at_unix, secret_hash
             FROM api_tokens
             WHERE secret_hash = ?1",
            params![&provided_hash[..]],
            row_to_api_token,
        );

        match maybe_token {
            Ok(token) if token.is_expired() => Ok(None), // Expired tokens are rejected
            Ok(token) => Ok(Some(token)),                // Valid token
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None), // No matching token
            Err(e) => Err(e).context("failed to verify API token"),
        }
    }
}

/// Convert a database row to an ApiToken, strictly validating the UUID and secret hash length.
fn row_to_api_token(row: &rusqlite::Row<'_>) -> rusqlite::Result<ApiToken> {
    let id_str: String = row.get(0)?;
    let id = id_str.parse().map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let name: String = row.get(1)?;
    let permissions_csv: String = row.get(2)?;
    let created_at_unix: i64 = row.get(3)?;
    let expires_at_unix: Option<i64> = row.get(4)?;
    let hash_bytes: Vec<u8> = row.get(5)?;
    let secret_hash: [u8; 32] = hash_bytes.try_into().map_err(|bytes: Vec<u8>| {
        rusqlite::Error::FromSqlConversionFailure(
            5,
            rusqlite::types::Type::Blob,
            format!("expected 32-byte secret hash, got {} bytes", bytes.len()).into(),
        )
    })?;

    Ok(ApiToken {
        id,
        name,
        permissions: parse_permissions(permissions_csv),
        created_at_unix,
        expires_at_unix,
        secret_hash,
    })
}

fn parse_permissions(permissions_csv: String) -> Vec<TokenPermission> {
    if permissions_csv.is_empty() {
        return vec![];
    }

    permissions_csv
        .split(',')
        .filter_map(|perm| perm.trim().parse::<TokenPermission>().ok())
        .collect()
}

/// Every non-empty grant string as stored, including ones this build does not
/// recognise, for decisions that must not narrow a token.
fn stored_grants(permissions_csv: &str) -> Vec<&str> {
    permissions_csv
        .split(',')
        .map(str::trim)
        .filter(|grant| !grant.is_empty())
        .collect()
}
