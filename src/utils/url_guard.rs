//! One rule for every URL this product is handed: a URL that carries a
//! credential in its userinfo is refused.
//!
//! Alert webhooks, federation servers, signer endpoints, the web origin and the
//! local signer all refuse `https://user:token@host/…`. Two download surfaces
//! did not — snapshot downloads and runtime packages, together with their
//! signature URLs and both redirect validators — so such a URL was accepted,
//! stored, rendered on a page, written into a portable backup and echoed in a
//! download error. A credential in a URL is not a feature: it travels on every
//! request, it lands in logs and referrers, and revoking it means rewriting the
//! record that holds it.
//!
//! Query parameters are deliberately not inspected. A presigned object-storage
//! URL is the ordinary way to publish a snapshot, and refusing it would remove
//! the feature rather than protect it; a caller that needs an `Authorization`
//! header has the header path instead.

use anyhow::Result;
use url::Url;

/// Whether this URL carries a credential in its userinfo.
pub fn carries_credentials(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

/// Refuse a URL that carries a credential in its userinfo.
pub fn ensure_no_credentials(url: &Url, subject: &str) -> Result<()> {
    if carries_credentials(url) {
        anyhow::bail!("{subject} must not include credentials in the URL");
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/unit/utils/url_guard/tests.rs"]
mod tests;
