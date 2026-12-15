use std::path::PathBuf;

use super::*;
use crate::{
    roles::NodeRole,
    signing::{
        ConfiguredSignerBackend, LocalSignerConfig, SignerBackendKind, SignerBackendProfile,
    },
    types::{Network, NewNode, NodeType, StorageEngine},
};

fn repository_node() -> (tempfile::TempDir, Repository, NodeConfig) {
    let directory = tempfile::tempdir().unwrap();
    let repository = Repository::open(directory.path().join("workspace.db")).unwrap();
    let node = repository
        .create_node(NewNode {
            name: "validator".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path: PathBuf::from("/opt/neo-go"),
            args: Vec::new(),
            runtime_version: "test".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 20332,
            p2p_port: 20333,
            ws_port: None,
        })
        .unwrap();
    (directory, repository, node)
}

#[test]
fn signing_duty_requires_a_complete_node_binding() {
    let (_directory, repository, node) = repository_node();
    repository
        .set_node_role(&node.id, Some(NodeRole::Consensus))
        .unwrap();
    let error = node_signer_key(&repository, &node).unwrap_err();
    assert!(error.to_string().contains("no signer backend and key"));

    let key = SignerKeyRef::new("wallet", "validator-key").unwrap();
    repository
        .set_node_signer_key(&node.id, Some(&key))
        .unwrap();
    assert_eq!(node_signer_key(&repository, &node).unwrap(), Some(key));
}

#[test]
fn read_only_duty_may_remain_unbound() {
    let (_directory, repository, node) = repository_node();
    repository
        .set_node_role(&node.id, Some(NodeRole::Observer))
        .unwrap();
    assert_eq!(node_signer_key(&repository, &node).unwrap(), None);
}

#[test]
fn resolution_refuses_missing_backend_instead_of_using_default() {
    let (_directory, repository, node) = repository_node();
    let key = SignerKeyRef::new("missing", "validator-key").unwrap();
    repository
        .set_node_signer_key(&node.id, Some(&key))
        .unwrap();
    let registry = SignerRegistry::empty();

    let error = resolve_node_signer(&repository, &registry, &node).unwrap_err();
    assert!(error.to_string().contains("unavailable signer backend"));
}

#[test]
fn native_secure_sign_is_not_fictionally_wired_into_neo_go() {
    let (directory, repository, node) = repository_node();
    repository
        .set_node_role(&node.id, Some(NodeRole::Consensus))
        .unwrap();
    let public_key = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";
    let key = SignerKeyRef::new("host-signer", public_key).unwrap();
    repository
        .set_node_signer_key(&node.id, Some(&key))
        .unwrap();
    let profile =
        SignerBackendProfile::new("host-signer", "Host signer", SignerBackendKind::LocalSigner)
            .unwrap();
    let backend = ConfiguredSignerBackend::local_signer(
        profile,
        LocalSignerConfig::new("http://127.0.0.1:9991", public_key, 894_710_606).unwrap(),
    )
    .unwrap();
    let registry = SignerRegistry::new([backend], None, None).unwrap();

    let error =
        prepare_node_signer_launch(&repository, Some(&registry), &node, &[], directory.path())
            .unwrap_err();
    assert!(error.to_string().contains("only neo-cli consensus"));
}

#[test]
fn dormant_read_only_binding_does_not_contact_or_fallback_to_custody() {
    let (directory, repository, node) = repository_node();
    repository
        .set_node_role(&node.id, Some(NodeRole::Observer))
        .unwrap();
    repository
        .set_node_signer_key(
            &node.id,
            Some(&SignerKeyRef::new("offline", "key-1").unwrap()),
        )
        .unwrap();

    let launch =
        prepare_node_signer_launch(&repository, None, &node, &[], directory.path()).unwrap();
    assert_eq!(launch.role(), Some(NodeRole::Observer));
    assert!(launch.runtime().is_none());
}

#[test]
fn remote_signer_adapter_is_locked_to_the_reviewed_neo_cli_abi() {
    let (_directory, _repository, mut node) = repository_node();
    node.node_type = NodeType::NeoCli;
    node.runtime_version = "3.10.1".to_string();
    let error = ensure_sign_client_runtime(&node, NodeRole::Consensus).unwrap_err();
    assert!(error.to_string().contains("ABI-locked to neo-cli 3.9.2"));

    node.runtime_version = "v3.9.2".to_string();
    ensure_sign_client_runtime(&node, NodeRole::Consensus).unwrap();
}

#[test]
fn double_signing_hazard_fails_when_another_node_is_running_with_same_signer_key() {
    let (directory, repository, node1) = repository_node();
    let node2 = repository
        .create_node(NewNode {
            name: "validator-backup".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: PathBuf::from("/opt/neo-cli"),
            args: Vec::new(),
            runtime_version: "v3.9.2".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 20334,
            p2p_port: 20335,
            ws_port: None,
        })
        .unwrap();

    let public_key = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";
    let key = SignerKeyRef::new("host-signer", public_key).unwrap();
    let profile =
        SignerBackendProfile::new("host-signer", "Host signer", SignerBackendKind::LocalSigner)
            .unwrap();
    let backend = ConfiguredSignerBackend::local_signer(
        profile,
        LocalSignerConfig::new("http://127.0.0.1:9991", public_key, 894_710_606).unwrap(),
    )
    .unwrap();
    let registry = SignerRegistry::new([backend], None, None).unwrap();

    repository
        .set_node_role(&node1.id, Some(NodeRole::Consensus))
        .unwrap();
    repository
        .set_node_signer_key(&node1.id, Some(&key))
        .unwrap();

    repository
        .set_node_role(&node2.id, Some(NodeRole::Consensus))
        .unwrap();

    // The database itself now refuses a second claim on one key, so even a
    // caller writing raw SQL cannot reach the state this test needs.
    let conn = rusqlite::Connection::open(directory.path().join("workspace.db")).unwrap();
    let refused = conn.execute(
        "INSERT INTO node_signer_bindings (node_id, backend_id, key_id) VALUES (?1, ?2, ?3)",
        rusqlite::params![node2.id, key.backend_id, key.key_id],
    );
    assert!(
        refused.is_err(),
        "the exclusive-lease index let a second instance claim one key"
    );

    // The runtime guard is the layer beneath that index, and it still has to
    // hold for a workspace that reached the forbidden state before the index
    // existed. Drop the index to be that workspace.
    conn.execute("DROP INDEX idx_node_signer_bindings_exclusive_lease", [])
        .unwrap();
    conn.execute(
        "INSERT INTO node_signer_bindings (node_id, backend_id, key_id) VALUES (?1, ?2, ?3)",
        rusqlite::params![node2.id, key.backend_id, key.key_id],
    )
    .unwrap();

    // A second launch must lose even before the first child has a PID.
    repository
        .update_node_status(&node1.id, crate::types::NodeStatus::Starting, None)
        .unwrap();
    assert!(!repository.claim_node_launch(&node2).unwrap());
    let err =
        prepare_node_signer_launch(&repository, Some(&registry), &node2, &[], directory.path())
            .unwrap_err();
    assert!(err.to_string().contains("double-signing hazard"));

    // Mark node1 as actively running with a PID
    repository
        .update_node_status(&node1.id, crate::types::NodeStatus::Running, Some(4242))
        .unwrap();

    // Launching node2 with the same key must fail with double-signing hazard
    let err =
        prepare_node_signer_launch(&repository, Some(&registry), &node2, &[], directory.path())
            .unwrap_err();
    assert!(
        err.to_string().contains("double-signing hazard"),
        "expected double-signing hazard, got: {err}"
    );

    // If node1 is stopped, node2 can proceed past the double-signing barrier
    repository
        .update_node_status(&node1.id, crate::types::NodeStatus::Stopped, None)
        .unwrap();
    let res =
        prepare_node_signer_launch(&repository, Some(&registry), &node2, &[], directory.path());
    if let Err(e) = res {
        assert!(
            !e.to_string().contains("double-signing hazard"),
            "should not fail with double-signing hazard when node1 is stopped"
        );
    }
}

/// The read-only counterpart to a launch must refuse rather than render a
/// configuration with the signer left out: a wallet-less render is what let
/// reconciliation switch a signing duty off.
#[test]
fn the_expected_config_context_refuses_instead_of_dropping_the_signer() {
    let (directory, repository, node) = repository_node();
    let config_path = directory.path().join("config.yml");
    repository
        .set_node_role(&node.id, Some(NodeRole::Consensus))
        .unwrap();

    let error = expected_config_context(&repository, None, &node, &config_path).unwrap_err();
    assert!(
        error.to_string().contains("no signer backend and key"),
        "unexpected error: {error}"
    );

    repository
        .set_node_signer_key(
            &node.id,
            Some(&SignerKeyRef::new("wallet", "validator-key").unwrap()),
        )
        .unwrap();
    let error = expected_config_context(&repository, None, &node, &config_path).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("requires its configured signer registry"),
        "unexpected error: {error}"
    );
}

/// A dormant binding on a read-only duty never reaches a backend, so a
/// comparison needs no registry at all.
#[test]
fn a_read_only_duty_resolves_an_inert_expected_context() {
    let (directory, repository, node) = repository_node();
    let config_path = directory.path().join("config.yml");
    repository
        .set_node_role(&node.id, Some(NodeRole::Observer))
        .unwrap();
    repository
        .set_node_signer_key(
            &node.id,
            Some(&SignerKeyRef::new("offline", "key-1").unwrap()),
        )
        .unwrap();

    let context = expected_config_context(&repository, None, &node, &config_path).unwrap();
    assert_eq!(context.role, Some(NodeRole::Observer));
    assert!(context.wallet.is_none());
    assert!(context.consensus_signer.is_none());
}

/// A plugin assembly stat that failed for any reason other than absence is
/// not reported as not installed.
#[test]
fn a_plugin_assembly_stat_failure_is_not_called_missing() {
    let assembly = std::path::Path::new(
        "/opt/neo-cli/Plugins/Neo.Plugins.RpcServer/Neo.Plugins.RpcServer.dll",
    );
    let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
    let problem = plugin_assembly_problem(assembly, Err(denied))
        .expect("a failed inspection must be reported");
    assert!(problem.contains("could not be inspected"), "{problem}");
    assert!(problem.contains("access denied"), "{problem}");
    assert!(!problem.contains("not installed"), "{problem}");

    let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "not found");
    let problem = plugin_assembly_problem(assembly, Err(missing))
        .expect("an absent assembly must be reported");
    assert!(problem.contains("is not installed"), "{problem}");
    assert!(!problem.contains("could not be inspected"), "{problem}");
}

fn neo_cli_runtime_fixture(
    directory: &std::path::Path,
    source_files: &[(&str, &[u8])],
) -> (NodeConfig, PathBuf, PathBuf) {
    let source = directory.join("shared-neo-cli");
    for (relative, bytes) in source_files {
        let path = source.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, bytes).unwrap();
    }
    let repository = Repository::open(directory.join("runtime-workspace.db")).unwrap();
    let node = repository
        .create_node(NewNode {
            name: "neo-cli signer".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Testnet,
            binary_path: source.join("neo-cli.dll"),
            args: Vec::new(),
            runtime_version: "3.8.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 21332,
            p2p_port: 21333,
            ws_port: None,
        })
        .unwrap();
    let working_dir = directory.join("nodes").join(&node.id);
    (node, source, working_dir)
}

#[test]
fn a_per_node_runtime_plan_copies_the_tree_beside_the_binary() {
    let directory = tempfile::tempdir().unwrap();
    let (node, source, working_dir) = neo_cli_runtime_fixture(
        directory.path(),
        &[
            ("neo-cli.dll", b"runtime binary"),
            ("neo.dll", b"runtime library"),
            ("Plugins/DBFTPlugin/DBFTPlugin.dll", b"dbft plugin"),
        ],
    );
    let plan =
        NeoCliRuntimeRootPlan::inspect(&node, Some(NodeRole::Consensus), &working_dir).unwrap();
    assert_eq!(plan.source_root(), std::fs::canonicalize(&source).unwrap());
    let expected_binary = working_dir.join("neo-cli.dll");
    assert_eq!(plan.target_binary(), expected_binary);
    assert_eq!(plan.copies, 3);
    assert_eq!(plan.identical, 0);
    assert_eq!(plan.preserved, 0);
    let expected_bytes =
        (b"runtime binary".len() + b"runtime library".len() + b"dbft plugin".len()) as u64;
    assert_eq!(plan.copy_bytes, expected_bytes);

    let receipt = plan.apply().unwrap();
    assert_eq!(receipt.copied_files, 3);
    assert_eq!(receipt.copied_bytes, expected_bytes);
    assert_eq!(
        std::fs::read(working_dir.join("neo-cli.dll")).unwrap(),
        b"runtime binary"
    );
    assert_eq!(
        std::fs::read(working_dir.join("neo.dll")).unwrap(),
        b"runtime library"
    );
    assert_eq!(
        std::fs::read(working_dir.join("Plugins/DBFTPlugin/DBFTPlugin.dll")).unwrap(),
        b"dbft plugin"
    );
    assert_eq!(
        std::fs::read(source.join("neo-cli.dll")).unwrap(),
        b"runtime binary"
    );
    let mut updated = node.clone();
    updated.binary_path = receipt.target_binary.clone();
    assert_eq!(
        check_neo_cli_signing_runtime_root(&updated, Some(NodeRole::Consensus), &working_dir),
        None
    );
    let error = NeoCliRuntimeRootPlan::inspect(&updated, Some(NodeRole::Consensus), &working_dir)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("no per-node copy is needed"), "{error}");
}

#[test]
fn a_working_directory_that_cannot_be_resolved_is_not_called_a_runtime_root_mismatch() {
    let directory = tempfile::tempdir().unwrap();
    let (node, _source, _working_dir) = neo_cli_runtime_fixture(
        directory.path(),
        &[
            ("neo-cli.dll", b"runtime binary"),
            ("Plugins/DBFTPlugin/DBFTPlugin.dll", b"dbft plugin"),
        ],
    );
    let unresolvable = std::path::Path::new("bad\0working-directory");
    let problem =
        check_neo_cli_signing_runtime_root(&node, Some(NodeRole::Consensus), unresolvable)
            .expect("an unresolvable working directory must be reported");
    assert!(
        problem.contains("node working directory") && problem.contains("could not be resolved"),
        "{problem}"
    );
    assert!(
        !problem.contains("place a per-node neo-cli runtime"),
        "a path that could not be resolved is not a confirmed mismatch: {problem}"
    );
}

#[test]
fn a_per_node_runtime_plan_keeps_existing_configuration_and_identical_files() {
    let directory = tempfile::tempdir().unwrap();
    let (node, _source, working_dir) = neo_cli_runtime_fixture(
        directory.path(),
        &[
            ("neo-cli.dll", b"runtime binary"),
            ("Plugins/DBFTPlugin/DBFTPlugin.dll", b"dbft plugin"),
            ("config.json", b"runtime default config"),
        ],
    );
    std::fs::create_dir_all(&working_dir).unwrap();
    std::fs::write(working_dir.join("config.json"), b"operator config").unwrap();
    std::fs::write(working_dir.join("neo-cli.dll"), b"runtime binary").unwrap();

    let plan =
        NeoCliRuntimeRootPlan::inspect(&node, Some(NodeRole::Consensus), &working_dir).unwrap();
    assert_eq!(plan.copies, 1);
    assert_eq!(plan.identical, 1);
    assert_eq!(plan.preserved, 1);
    let receipt = plan.apply().unwrap();
    assert_eq!(receipt.copied_files, 1);
    assert_eq!(receipt.reused_files, 1);
    assert_eq!(receipt.preserved_files, 1);
    assert_eq!(
        std::fs::read(working_dir.join("config.json")).unwrap(),
        b"operator config"
    );
    assert_eq!(
        std::fs::read(working_dir.join("Plugins/DBFTPlugin/DBFTPlugin.dll")).unwrap(),
        b"dbft plugin"
    );
}

#[test]
fn a_per_node_runtime_plan_refuses_conflicts_and_missing_plugins() {
    let directory = tempfile::tempdir().unwrap();
    let (node, _source, working_dir) = neo_cli_runtime_fixture(
        directory.path(),
        &[
            ("neo-cli.dll", b"runtime binary"),
            ("Plugins/DBFTPlugin/DBFTPlugin.dll", b"dbft plugin"),
        ],
    );
    std::fs::create_dir_all(working_dir.join("Plugins/DBFTPlugin")).unwrap();
    std::fs::write(
        working_dir.join("Plugins/DBFTPlugin/DBFTPlugin.dll"),
        b"other plugin build",
    )
    .unwrap();
    let error = NeoCliRuntimeRootPlan::inspect(&node, Some(NodeRole::Consensus), &working_dir)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        error.contains("already exists with different contents"),
        "{error}"
    );
    assert_eq!(
        std::fs::read(working_dir.join("Plugins/DBFTPlugin/DBFTPlugin.dll")).unwrap(),
        b"other plugin build"
    );
    let error = NeoCliRuntimeRootPlan::inspect(&node, Some(NodeRole::Observer), &working_dir)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("no signing duty"), "{error}");

    let bare = tempfile::tempdir().unwrap();
    let (bare_node, _bare_source, bare_working) =
        neo_cli_runtime_fixture(bare.path(), &[("neo-cli.dll", b"runtime binary")]);
    let error =
        NeoCliRuntimeRootPlan::inspect(&bare_node, Some(NodeRole::Consensus), &bare_working)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default();
    assert!(error.contains("no DBFTPlugin plugin assembly"), "{error}");
}

#[test]
fn a_per_node_runtime_receipt_rollback_removes_only_what_it_created() {
    let directory = tempfile::tempdir().unwrap();
    let (node, source, working_dir) = neo_cli_runtime_fixture(
        directory.path(),
        &[
            ("neo-cli.dll", b"runtime binary"),
            ("Plugins/DBFTPlugin/DBFTPlugin.dll", b"dbft plugin"),
        ],
    );
    std::fs::create_dir_all(&working_dir).unwrap();
    std::fs::write(working_dir.join("config.json"), b"operator config").unwrap();
    let plan =
        NeoCliRuntimeRootPlan::inspect(&node, Some(NodeRole::Consensus), &working_dir).unwrap();
    let receipt = plan.apply().unwrap();
    assert!(working_dir.join("neo-cli.dll").is_file());
    receipt.rollback();
    assert!(!working_dir.join("neo-cli.dll").exists());
    assert!(!working_dir.join("Plugins").exists());
    assert_eq!(
        std::fs::read(working_dir.join("config.json")).unwrap(),
        b"operator config"
    );
    assert_eq!(
        std::fs::read(source.join("neo-cli.dll")).unwrap(),
        b"runtime binary"
    );
}
