//! The controlled path that puts a node binary on this host.
//!
//! Two rules shape this. First, the browser never supplies a download URL: the
//! page sends a profile id and a release id, and the server resolves the URL by
//! re-reading the catalogue. Otherwise the form could be pointed at any HTTPS
//! host and the server would fetch it. Second, nothing is written to the install
//! root until the package has been verified — `RuntimePackageManager::install`
//! checks the checksum, the platform and the signature before it copies, and a
//! failure there leaves the host untouched.
//!
//! The work runs as a [`crate::web::jobs`] job, so a multi-minute download does
//! not hold a request open and a page reload still shows it running.

use crate::{
    core::{
        operations::format_bytes,
        runtime::{
            RuntimeCatalogProfile, RuntimeInstallation, RuntimePackageManager, RuntimePlatform,
            RuntimeRelease,
        },
    },
    events::{EventKind, EventSeverity, NewRuntimeEvent},
};

use super::{jobs::JobReporter, WebState};

/// One runtime job at a time, across fetch and install together: two concurrent
/// installs could interleave writes into the same tree.
pub const LANE: &str = "runtime";

/// A release the operator has chosen, resolved from the catalogue.
pub struct Staged {
    pub profile: RuntimeCatalogProfile,
    pub release: RuntimeRelease,
}

impl Staged {
    /// Whether this release can run here at all. Checked before any download so
    /// a wrong-platform package never spends bandwidth or disk.
    pub fn fits_this_host(&self) -> bool {
        self.release.platform_matches(&RuntimePlatform::current())
    }
}

/// Resolve a profile and one of its releases by id, reading the catalogue from
/// the profile's own source.
pub fn stage(state: &WebState, profile_id: &str, release_id: &str) -> anyhow::Result<Staged> {
    let profile = state
        .workspace
        .list_runtime_catalog_profiles()?
        .into_iter()
        .find(|profile| profile.id == profile_id)
        .ok_or_else(|| anyhow::anyhow!("catalog profile {profile_id} was not found"))?;
    if !profile.enabled {
        anyhow::bail!("catalog profile {} is disabled", profile.label);
    }
    let load =
        RuntimePackageManager::load_release_catalog(&profile.load_request()).map_err(|error| {
            anyhow::anyhow!("catalogue {} could not be read: {error}", profile.source)
        })?;
    let release = load
        .catalog
        .get(release_id)
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("release {release_id} is not in that catalogue"))?;
    if let Err(error) = state
        .commands
        .mark_runtime_catalog_profile_loaded(&profile.id, &load)
    {
        log::warn!(
            "runtime catalog profile {} was read but its load time could not be recorded: {error}",
            profile.id
        );
    }
    Ok(Staged { profile, release })
}

/// Download, verify and install a staged release. Returns the sentence the page
/// shows; every failure leaves the install root untouched.
fn apply(state: &WebState, staged: &Staged, reporter: &JobReporter) -> anyhow::Result<String> {
    let release = &staged.release;
    reporter.stage("checking that the release fits this host");
    if !staged.fits_this_host() {
        anyhow::bail!(
            "{} is built for {package}, this host is {host}",
            release.label,
            package = release.platform,
            host = RuntimePlatform::current(),
        );
    }
    // The catalogue id is the installation's primary key. Installing a release
    // whose id is already taken would silently rewrite that record, and every
    // node whose version history points at it would stop resolving its runtime.
    if let Some(existing) =
        conflicting_record(&state.workspace.list_runtime_installations()?, release)
    {
        anyhow::bail!(
            "package id {} is already registered as {} {} for {} with SHA-256 {}. Installing this release would rewrite that record, and any node whose version history points at it would stop resolving its runtime. Remove the record on the Runtimes page, install again, then bind the node to the new record.",
            release.id,
            existing.node_type,
            existing.version,
            existing.platform,
            existing.sha256,
        );
    }
    if already_installed(&state.workspace, release)? {
        anyhow::bail!(
            "{} {} for {} is already installed",
            release.node_type,
            release.version,
            release.platform
        );
    }

    reporter.stage("downloading the package");
    let download = RuntimePackageManager::download_https(
        &release.download_request(),
        state.workspace_child_dir("runtime-downloads"),
    )
    .map_err(|error| anyhow::anyhow!("download failed: {error}"))?;
    let signature = fetch_signature(state, staged, reporter)?;
    reporter.stage("verifying the checksum and signature");
    let manifest = release.manifest_for_source(&download.path, signature);
    let verification = RuntimePackageManager::verify(&manifest)
        .map_err(|error| anyhow::anyhow!("verification failed: {error}"))?;
    if !verification.matches {
        anyhow::bail!(
            "checksum mismatch: catalogue says {}, the file is {}",
            verification.expected_sha256,
            verification.sha256
        );
    }
    if verification.signature_verified == Some(false) {
        anyhow::bail!("signature verification failed; nothing was installed");
    }

    reporter.stage("installing into the runtime root");
    let installation =
        RuntimePackageManager::install(&manifest, state.workspace_child_dir("runtimes"))
            .map_err(|error| anyhow::anyhow!("install failed: {error}"))?;
    reporter.stage("recording the installation");
    state.commands.upsert_runtime_installation(&installation)?;
    let note = record(
        state,
        EventKind::RuntimeInstalled,
        if verification.signature_verified == Some(true) {
            EventSeverity::Info
        } else {
            // Unsigned is allowed by policy but should not pass unnoticed.
            EventSeverity::Warning
        },
        format!(
            "installed {} {} ({} bytes, sha256 {}{})",
            installation.node_type,
            installation.version,
            format_bytes(installation.bytes),
            installation.sha256.chars().take(12).collect::<String>(),
            if verification.signature_verified == Some(true) {
                ", detached signature verified"
            } else {
                ""
            },
        ),
    );
    let mut message = format!(
        "{} {} installed to {}",
        installation.node_type,
        installation.version,
        installation.binary_path.display()
    );
    if let Some(note) = note {
        message.push_str(&note);
    }
    Ok(message)
}

/// Fetch the detached signature this release publishes, if it publishes one.
///
/// An entry that carries a signature is asking for its package to be
/// authenticated. Installing it with no key to check against would silently
/// drop the guarantee the entry advertises, so that combination is refused
/// rather than installed unverified.
fn fetch_signature(
    state: &WebState,
    staged: &Staged,
    reporter: &JobReporter,
) -> anyhow::Result<Option<(std::path::PathBuf, String)>> {
    let Some(url) = staged.release.signature_url.as_deref() else {
        return Ok(None);
    };
    let Some(public_key) = staged.profile.ed25519_public_key.as_deref() else {
        anyhow::bail!(
            "{} publishes a detached signature, but catalogue profile {} has no Ed25519 public key to verify it with. Add the key to the profile, or choose a release that publishes no signature.",
            staged.release.label,
            staged.profile.label
        );
    };
    reporter.stage("downloading the detached signature");
    let path = RuntimePackageManager::download_signature_https(
        url,
        state.workspace_child_dir("runtime-downloads"),
        &staged.release.file_name,
    )
    .map_err(|error| anyhow::anyhow!("signature download failed: {error}"))?;
    Ok(Some((path, public_key.to_string())))
}

/// The record this release would silently overwrite, if any.
///
/// A record that already carries this id with the same client, version,
/// platform and digest is the same installation, and the caller refuses it as
/// already installed. Anything else under the same id is a different package
/// that would take over the record.
fn conflicting_record<'a>(
    existing: &'a [RuntimeInstallation],
    release: &RuntimeRelease,
) -> Option<&'a RuntimeInstallation> {
    existing.iter().find(|record| {
        record.package_id == release.id
            && (record.node_type != release.node_type
                || record.version != release.version
                || record.platform != release.platform
                || !record
                    .sha256
                    .eq_ignore_ascii_case(release.expected_sha256.trim()))
    })
}

fn already_installed(
    workspace: &crate::core::workspace_queries::WorkspaceQueries,
    release: &RuntimeRelease,
) -> anyhow::Result<bool> {
    Ok(workspace
        .list_runtime_installations()?
        .into_iter()
        .any(|existing| {
            existing.node_type == release.node_type
                && existing.version == release.version
                && existing.platform == release.platform
        }))
}

/// The job body for an install request. Errors become the job's visible detail
/// rather than a panic on a worker thread.
pub fn install_job(
    state: WebState,
    profile_id: String,
    release_id: String,
    reporter: &JobReporter,
) -> Result<String, String> {
    reporter.stage("reading the release catalogue");
    let staged = stage(&state, &profile_id, &release_id).map_err(|error| error.to_string())?;
    let label = format!(
        "{} {} ({})",
        staged.release.node_type, staged.release.version, staged.release.platform
    );
    apply(&state, &staged, reporter)
        .map(|message| format!("{label}: {message}"))
        .map_err(|error| error.to_string())
}

/// A plain-text summary of what a staged release would do, for the review step.
/// Reads the catalogue only; writes nothing.
pub fn review_lines(staged: &Staged) -> Vec<(&'static str, String)> {
    let release = &staged.release;
    vec![
        ("Catalogue", staged.profile.label.clone()),
        ("Source", staged.profile.source.clone()),
        ("Release", release.label.clone()),
        ("Runtime", release.node_type.to_string()),
        ("Version", release.version.clone()),
        ("Package platform", release.platform.to_string()),
        ("This host", RuntimePlatform::current().to_string()),
        ("Size limit", format_bytes(release.max_bytes)),
        (
            "Expected SHA-256",
            release.expected_sha256.chars().take(24).collect(),
        ),
        // What the install will actually check. The catalogue key alone
        // verifies the catalogue, not the package, so it is only named here
        // when a detached signature exists for it to verify.
        (
            "Package signature",
            match (
                release.signature_url.as_deref(),
                staged.profile.ed25519_public_key.as_deref(),
            ) {
                (Some(_), Some(_)) => {
                    "published by the catalogue; downloaded and verified against the catalogue key during install"
                }
                (Some(_), None) => {
                    "published by the catalogue, but this profile has no Ed25519 public key — the install will be refused"
                }
                (None, _) => {
                    "none published for this release; only the pinned SHA-256 is checked"
                }
            }
            .to_string(),
        ),
    ]
}

fn record(
    state: &WebState,
    kind: EventKind,
    severity: EventSeverity,
    message: String,
) -> Option<String> {
    // The install already happened; failing to journal it must not be reported
    // as if the install itself had failed, but the answer has to name it.
    match state.commands.record_event(NewRuntimeEvent {
        node_id: None,
        node_name: None,
        kind,
        severity,
        message,
    }) {
        Ok(_) => None,
        Err(error) => {
            log::warn!("runtime event {kind:?} could not be recorded: {error}");
            Some(format!(
                " — the journal entry could not be recorded: {error}"
            ))
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/web/runtime_ops/tests.rs"]
mod tests;
