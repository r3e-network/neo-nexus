//! The guarantees the install flow makes before it touches the network or the
//! disk: platform fit, and that the review says what will actually happen.

use crate::{
    core::{
        node::NodeType,
        runtime::{RuntimeCatalogProfile, RuntimeInstallation, RuntimePlatform, RuntimeRelease},
    },
    web::runtime_ops::{conflicting_record, review_lines, Staged},
};

fn platform(os: &str, arch: &str) -> RuntimePlatform {
    RuntimePlatform {
        os: os.to_string(),
        arch: arch.to_string(),
    }
}

/// A platform that cannot be this host's, so the refusal path is testable
/// wherever the suite runs.
fn some_other_platform() -> RuntimePlatform {
    let here = RuntimePlatform::current();
    if here.os == "macos" {
        platform("linux", &here.arch)
    } else {
        platform("macos", &here.arch)
    }
}

fn release(platform: RuntimePlatform) -> RuntimeRelease {
    RuntimeRelease {
        id: "rel-1".to_string(),
        label: "neo-go 0.110".to_string(),
        node_type: NodeType::NeoGo,
        version: "0.110.0".to_string(),
        platform,
        url: "https://example.test/neo-go.tar.gz".to_string(),
        file_name: "neo-go.tar.gz".to_string(),
        executable_name: "neo-go".to_string(),
        expected_sha256: "a".repeat(64),
        max_bytes: 64 * 1024 * 1024,
        signature_url: None,
    }
}

fn profile() -> RuntimeCatalogProfile {
    RuntimeCatalogProfile {
        id: "cat-1".to_string(),
        label: "Internal mirror".to_string(),
        source: "https://mirror.example.test/catalog.json".to_string(),
        signature_source: None,
        ed25519_public_key: Some("ed25519-key".to_string()),
        max_bytes: 1024 * 1024,
        enabled: true,
        last_loaded_at_unix: None,
        last_signature_verified: None,
        last_bytes: None,
    }
}

fn staged_for(platform: RuntimePlatform) -> Staged {
    Staged {
        profile: profile(),
        release: release(platform),
    }
}

fn value_of<'a>(lines: &'a [(&'static str, String)], label: &str) -> &'a str {
    lines
        .iter()
        .find(|(row_label, _)| *row_label == label)
        .map(|(_, value)| value.as_str())
        .unwrap_or_else(|| unreachable!("{label} should be part of the review"))
}

#[test]
fn a_release_built_for_this_host_can_proceed() {
    assert!(staged_for(RuntimePlatform::current()).fits_this_host());
}

#[test]
fn a_release_built_for_another_platform_is_refused_before_any_download() {
    assert!(!staged_for(some_other_platform()).fits_this_host());
}

#[test]
fn the_review_shows_the_source_the_package_will_come_from() {
    let lines = review_lines(&staged_for(RuntimePlatform::current()));
    assert_eq!(value_of(&lines, "Catalogue"), "Internal mirror");
    assert_eq!(value_of(&lines, "Source"), profile().source);
}

#[test]
fn the_review_shows_both_platforms_side_by_side() {
    let lines = review_lines(&staged_for(some_other_platform()));
    let host = value_of(&lines, "This host").to_string();
    let package = value_of(&lines, "Package platform").to_string();
    assert_eq!(host, RuntimePlatform::current().to_string());
    assert_ne!(
        host, package,
        "a mismatch must be visible, not hidden behind one column"
    );
    assert!(value_of(&lines, "Expected SHA-256").starts_with('a'));
}

/// The catalogue key verifies the catalogue. It says nothing about the
/// package unless the entry publishes a detached signature for it, so the
/// review must not turn a configured key into a promise of a package check.
#[test]
fn a_configured_catalogue_key_alone_promises_no_package_signature_check() {
    let staged = staged_for(RuntimePlatform::current());
    assert!(staged.profile.ed25519_public_key.is_some());
    let lines = review_lines(&staged);
    assert!(
        value_of(&lines, "Package signature").contains("none published"),
        "the page must not imply a signature check that cannot happen",
    );
}

#[test]
fn a_published_signature_without_a_key_is_reported_as_a_refusal_not_as_verified() {
    let mut staged = staged_for(RuntimePlatform::current());
    staged.release.signature_url = Some("https://example.test/neo-go.tar.gz.sig".to_string());
    staged.profile.ed25519_public_key = None;
    let lines = review_lines(&staged);
    assert!(
        value_of(&lines, "Package signature").contains("refused"),
        "a signature nobody can verify must be reported as a refusal",
    );

    staged.profile.ed25519_public_key = Some("ed25519-key".to_string());
    let keyed = review_lines(&staged);
    assert!(
        value_of(&keyed, "Package signature").contains("verified against the catalogue key"),
        "with a signature and a key the review must say the check happens",
    );
}

fn installation(id: &str, version: &str, sha256: &str) -> RuntimeInstallation {
    RuntimeInstallation {
        package_id: id.to_string(),
        label: id.to_string(),
        node_type: NodeType::NeoGo,
        version: version.to_string(),
        platform: RuntimePlatform::current(),
        binary_path: std::path::PathBuf::from("runtime"),
        sha256: sha256.to_string(),
        signature_verified: false,
        signer_public_key: None,
        bytes: 1,
        installed_at_unix: 1,
    }
}

/// The catalogue id is the installation's primary key, so a release that
/// reuses an id must not be allowed to take over the record nodes are bound
/// to. The same id with the same file is that installation, and the caller
/// reports it as already installed instead.
#[test]
fn a_release_whose_id_is_registered_to_another_package_is_refused() {
    let original = release(RuntimePlatform::current());
    let mut republished = original.clone();
    republished.expected_sha256 = "b".repeat(64);
    let record = |version: &str, sha: &str| installation("rel-1", version, sha);
    assert!(conflicting_record(&[record("0.110.0", &"a".repeat(64))], &original).is_none());
    assert!(conflicting_record(&[record("0.110.0", &"a".repeat(64))], &republished).is_some());
    assert!(conflicting_record(&[record("0.111.0", &"b".repeat(64))], &republished).is_some());
    assert!(conflicting_record(&[record("0.110.0", &"b".repeat(64))], &republished).is_none());
    assert!(conflicting_record(
        &[installation("rel-2", "0.110.0", &"a".repeat(64))],
        &original
    )
    .is_none());
    assert!(conflicting_record(&[], &original).is_none());
}
