use crate::{redaction::redact_sensitive_text, wallet::crypto::looks_like_plain_private_key};

pub(super) fn wallet_provisioning_sensitive_string(value: &str) -> bool {
    !value.trim().is_empty() && redact_sensitive_text(value) != value
}

/// Whether this value has the *shape* of a private key, whatever the field is
/// called.
///
/// The key-name table and the redaction rules only see what they were taught: a
/// WIF or a raw 64-character hex key pasted into `wallet_path` matched neither,
/// so the boundary printed "no private keys, wallet passwords, mnemonics, seeds,
/// tokens, or inline sensitive argv material" over a file that contained one,
/// and `generated_secret_count` stayed at zero. This is the same shape test the
/// NEP-6 boundary already applies to `.key` fields, so the two checks agree on
/// what a private key is.
///
/// A hex digest has the same shape as a hex key, so a field whose name says it
/// is a digest is exempt — `wallet_digest` is exactly that, and failing a launch
/// pack for carrying a digest would make the check useless. A base58 WIF has no
/// such twin, so it is always a finding.
pub(super) fn wallet_provisioning_key_shaped_string(value: &str, path: &str) -> bool {
    let trimmed = value.trim();
    let candidate = trimmed.strip_prefix("0x").unwrap_or(trimmed);
    if !looks_like_plain_private_key(candidate) {
        return false;
    }
    let is_hex = candidate.len() == 64
        && candidate
            .chars()
            .all(|character| character.is_ascii_hexdigit());
    if !is_hex {
        return true;
    }
    let field = last_field_name(path);
    !(field.contains("digest")
        || field.contains("sha")
        || field.contains("hash")
        || field.contains("checksum")
        || field.contains("fingerprint"))
}

/// The last field name in a `$…` path, lowercased: `nodes[0].wallet_path` →
/// `wallet_path`.
fn last_field_name(path: &str) -> String {
    path.rsplit(['.', '['])
        .next()
        .unwrap_or(path)
        .trim_end_matches(']')
        .to_ascii_lowercase()
}
