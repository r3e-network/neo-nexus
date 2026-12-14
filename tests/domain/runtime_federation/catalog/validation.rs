use super::*;

#[test]
fn runtime_release_catalog_rejects_insecure_download_urls() {
    let platform = RuntimePlatform::current();
    let catalog_text = serde_json::json!({
        "schema_version": 1,
        "releases": [
            {
                "id": "neo-rs-insecure",
                "label": "neo-rs insecure",
                "node_type": "neo-rs",
                "version": "v1.0.0",
                "platform": { "os": platform.os, "arch": platform.arch },
                "url": "http://downloads.example.com/neo-node",
                "file_name": "neo-node",
                "executable_name": "neo-node",
                "expected_sha256": "d".repeat(64)
            }
        ]
    })
    .to_string();

    let error = RuntimeReleaseCatalog::from_json(&catalog_text).unwrap_err();

    assert!(error.to_string().contains("must use HTTPS"));
}

/// A catalogue entry may publish a detached signature for its package. It is
/// carried through to the manifest so the installer checks it, and it is
/// held to the same transport rule as the package itself.
#[test]
fn a_release_can_publish_a_detached_package_signature() {
    let platform = RuntimePlatform::current();
    let catalog_text = serde_json::json!({
        "schema_version": 1,
        "releases": [
            {
                "id": "neo-rs-signed-package",
                "label": "neo-rs signed package",
                "node_type": "neo-rs",
                "version": "v1.0.0",
                "platform": { "os": platform.os, "arch": platform.arch },
                "url": "https://downloads.example.com/neo-node",
                "file_name": "neo-node",
                "executable_name": "neo-node",
                "expected_sha256": "a".repeat(64),
                "signature_url": "https://downloads.example.com/neo-node.sig"
            },
            {
                "id": "neo-rs-unsigned-package",
                "label": "neo-rs unsigned package",
                "node_type": "neo-rs",
                "version": "v0.9.0",
                "platform": { "os": platform.os, "arch": platform.arch },
                "url": "https://downloads.example.com/neo-node",
                "file_name": "neo-node",
                "executable_name": "neo-node",
                "expected_sha256": "b".repeat(64),
                "signature_url": "   "
            }
        ]
    })
    .to_string();

    let catalog = RuntimeReleaseCatalog::from_json(&catalog_text).unwrap();
    let signed = catalog.get("neo-rs-signed-package").unwrap();
    let unsigned = catalog.get("neo-rs-unsigned-package").unwrap();

    assert_eq!(
        signed.signature_url.as_deref(),
        Some("https://downloads.example.com/neo-node.sig")
    );
    assert_eq!(unsigned.signature_url, None);

    // The manifest only carries a signature the caller actually fetched.
    let without = signed.manifest_for_source(PathBuf::from("/tmp/neo-node"), None);
    assert_eq!(without.signature_path, None);
    assert_eq!(without.ed25519_public_key, None);

    let with = signed.manifest_for_source(
        PathBuf::from("/tmp/neo-node"),
        Some((PathBuf::from("/tmp/neo-node.sig"), "key".to_string())),
    );
    assert_eq!(
        with.signature_path,
        Some(PathBuf::from("/tmp/neo-node.sig"))
    );
    assert_eq!(with.ed25519_public_key.as_deref(), Some("key"));
}

#[test]
fn a_release_may_not_publish_a_signature_over_plaintext() {
    let platform = RuntimePlatform::current();
    let catalog_text = serde_json::json!({
        "schema_version": 1,
        "releases": [
            {
                "id": "neo-rs-insecure-signature",
                "label": "neo-rs insecure signature",
                "node_type": "neo-rs",
                "version": "v1.0.0",
                "platform": { "os": platform.os, "arch": platform.arch },
                "url": "https://downloads.example.com/neo-node",
                "file_name": "neo-node",
                "executable_name": "neo-node",
                "expected_sha256": "c".repeat(64),
                "signature_url": "http://downloads.example.com/neo-node.sig"
            }
        ]
    })
    .to_string();

    let error = RuntimeReleaseCatalog::from_json(&catalog_text).unwrap_err();

    assert!(error.to_string().contains("signature URL must use HTTPS"));
}

#[test]
fn runtime_release_catalog_requires_signature_for_https_sources() {
    let request = RuntimeCatalogLoadRequest {
        source: "https://downloads.example.com/runtime-catalog.json".to_string(),
        signature_source: None,
        ed25519_public_key: None,
        max_bytes: RuntimePackageManager::DEFAULT_CATALOG_MAX_BYTES,
    };

    let error = validate_catalog_load_request(&request).unwrap_err();

    assert!(error
        .to_string()
        .contains("remote runtime catalogs require"));
}
