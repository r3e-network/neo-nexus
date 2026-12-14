//! A node whose recorded binding no longer resolves must still have a way out.
//!
//! Reinstalling a release puts a new file at the same path, so the stamp the
//! version history points at stops matching any registered package. Refusing
//! both the launch and the rebind left the node down until someone edited the
//! workspace by hand; the repair is to bind the package that is registered now.

use super::*;
use crate::types::{Network, NewNode, NodeType};
use std::path::Path;

/// Register a package whose file really exists, so the digest checks in the
/// plan and in `verify_binding` are exercised rather than bypassed.
fn package(
    dir: &Path,
    id: &str,
    version: &str,
    file_name: &str,
    body: &str,
) -> RuntimeInstallation {
    let binary_path = dir.join(file_name);
    std::fs::write(&binary_path, body).unwrap();
    RuntimeInstallation {
        package_id: id.to_string(),
        label: id.to_string(),
        node_type: NodeType::NeoRs,
        version: version.to_string(),
        platform: RuntimePlatform::current(),
        sha256: crate::snapshots::sha256_bytes(body.as_bytes()),
        bytes: body.len() as u64,
        installed_at_unix: 1,
        signature_verified: false,
        signer_public_key: None,
        binary_path,
    }
}

fn node(repo: &Repository) -> NodeConfig {
    repo.create_node(NewNode {
        name: "bound".into(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        binary_path: "unbound".into(),
        args: vec![],
        runtime_version: "0.1.0".into(),
        storage_engine: NodeType::NeoRs.default_storage_engine(),
        rpc_port: 41010,
        p2p_port: 41011,
        ws_port: None,
    })
    .unwrap()
}

#[test]
fn a_reinstalled_package_can_be_bound_again_when_the_history_no_longer_resolves() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::open(dir.path().join("workspace.db")).unwrap();
    let original = package(dir.path(), "rel-1", "0.24.0", "runtime", "first build");
    repo.upsert_runtime_installation(&original).unwrap();
    let node = node(&repo);
    Plan::prepare(&repo, &node, Some("rel-1"))
        .unwrap()
        .apply(&repo)
        .unwrap();
    let bound = repo.node_by_name_or_id(&node.id).unwrap();
    assert_eq!(bound.binary_path, original.binary_path);
    // Nothing has changed yet, so the package in use is still refused.
    let refused = Plan::prepare(&repo, &bound, Some("rel-1"))
        .unwrap_err()
        .to_string();
    assert!(refused.contains("已使用所选版本"), "{refused}");
    // The release is republished: same id, same version, same path, new file.
    let reinstalled = package(dir.path(), "rel-1", "0.24.0", "runtime", "second build");
    repo.upsert_runtime_installation(&reinstalled).unwrap();
    assert_ne!(original.sha256, reinstalled.sha256);
    assert!(
        verify_binding(&repo, &bound, &bound.binary_path).is_err(),
        "a stamp that no longer resolves must still stop the launch"
    );
    // The repair is to bind the package that is registered now.
    let plan = Plan::prepare(&repo, &bound, Some("rel-1"))
        .expect("the reinstalled package must be bindable");
    assert!(plan.summary().contains("重新登记"));
    plan.apply(&repo).unwrap();
    let repaired = repo.node_by_name_or_id(&node.id).unwrap();
    verify_binding(&repo, &repaired, &repaired.binary_path)
        .expect("the repaired binding must be allowed to launch");
}

#[test]
fn an_automatic_operation_never_rebinds_a_node_to_its_own_slot() {
    let dir = tempfile::tempdir().unwrap();
    let repo = Repository::open(dir.path().join("workspace.db")).unwrap();
    let first = package(dir.path(), "rel-old", "0.24.0", "runtime", "old build");
    repo.upsert_runtime_installation(&first).unwrap();
    let node = node(&repo);
    Plan::prepare(&repo, &node, Some("rel-old"))
        .unwrap()
        .apply(&repo)
        .unwrap();
    let bound = repo.node_by_name_or_id(&node.id).unwrap();
    // A second catalogue publishes the same version under another id, so both
    // records point at the same file path.
    let second = package(dir.path(), "rel-new", "0.24.0", "runtime", "new build");
    repo.upsert_runtime_installation(&second).unwrap();
    Plan::prepare(&repo, &bound, Some("rel-new"))
        .unwrap()
        .apply(&repo)
        .unwrap();
    let switched = repo.node_by_name_or_id(&node.id).unwrap();
    let refused = Plan::for_operation(&repo, &switched, &first, "recovery")
        .unwrap_err()
        .to_string();
    assert!(refused.contains("已使用所选版本"), "{refused}");
}
