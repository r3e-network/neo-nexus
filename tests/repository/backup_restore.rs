use crate::*;

use neo_nexus::repository::{RestoredNodeBundle, WorkspaceBackupRestore};
use neo_nexus::types::NodeConfig;
use neo_nexus::wallet::NeoWalletProfile;

fn a_node(repository: &Repository, name: &str, rpc_port: u16) -> NodeConfig {
    repository
        .create_node(NewNode {
            name: name.to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: PathBuf::from("./neo-node"),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port,
            p2p_port: rpc_port + 1,
            ws_port: None,
        })
        .expect("create node")
}

/// Two profiles that differ only in the digest of the wallet file behind them,
/// which is exactly the change a bound node must not have applied under it.
fn a_wallet(id: &str, digest: &str) -> NeoWalletProfile {
    NeoWalletProfile {
        id: id.to_string(),
        label: "Operations".to_string(),
        source_path: "/secure/wallets/ops.wallet.json".to_string(),
        wallet_version: Some("3.0".to_string()),
        primary_address: "NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v".to_string(),
        contract_public_keys: Vec::new(),
        wallet_sha256: digest.to_string(),
        account_count: 1,
        encrypted_account_count: 1,
        default_account_count: 1,
        watch_only_account_count: 0,
        validated_at_unix: 1_800_000_000,
        last_used_at_unix: None,
    }
}

fn an_archive(
    profiles: Vec<NeoWalletProfile>,
    nodes: Vec<RestoredNodeBundle>,
) -> WorkspaceBackupRestore {
    WorkspaceBackupRestore {
        workspace_settings: Vec::new(),
        remote_servers: Vec::new(),
        runtime_catalog_profiles: Vec::new(),
        runtime_installations: Vec::new(),
        runtime_signer_profiles: Vec::new(),
        neo_wallet_profiles: profiles,
        fast_sync_snapshots: Vec::new(),
        neofs_monitors: Vec::new(),
        n3_cache_sources: Vec::new(),
        nodes,
        events: Vec::new(),
    }
}

/// A wallet a live node is signing with must not have its file swapped under
/// it, and the refusal has to say which node is holding it — "release the bound
/// wallet profile" names nothing an operator can act on.
#[test]
fn a_restore_refuses_to_swap_a_wallet_a_node_outside_the_archive_still_holds() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let repository = Repository::open(home.path().join("neonexus.db")).expect("workspace opens");
    let holder = a_node(&repository, "holder", 27_200);
    repository
        .upsert_neo_wallet_profile(&a_wallet("ops", &"a".repeat(64)))
        .expect("target profile");
    repository
        .set_node_wallet(&holder.id, Some("ops"))
        .expect("bind the holder");

    let error = repository
        .restore_workspace_backup(&an_archive(
            vec![a_wallet("ops", &"b".repeat(64))],
            Vec::new(),
        ))
        .expect_err("a live binding must not be swapped under the node holding it");
    let message = format!("{error:#}");
    assert!(
        message.contains("holder"),
        "the refusal must name the node holding the profile: {message}"
    );
    assert!(
        message.contains("ops"),
        "the refusal must name the profile: {message}"
    );

    let stored = repository.list_neo_wallet_profiles().expect("profiles");
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].wallet_sha256,
        "a".repeat(64),
        "a refused restore must leave the workspace exactly as it was"
    );
    assert_eq!(
        repository
            .load_node_wallet(&holder.id)
            .expect("binding")
            .as_deref(),
        Some("ops")
    );
}

/// The same archive applies when it also replaces the node that held the
/// wallet. That is what releasing the restored nodes' leases before writing
/// the profiles buys: before, this restore failed outright.
#[test]
fn a_restore_applies_a_wallet_identity_when_the_archive_replaces_the_node_holding_it() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let repository = Repository::open(home.path().join("neonexus.db")).expect("workspace opens");
    let node = a_node(&repository, "restored", 27_210);
    repository
        .upsert_neo_wallet_profile(&a_wallet("ops", &"a".repeat(64)))
        .expect("target profile");
    repository
        .set_node_wallet(&node.id, Some("ops"))
        .expect("bind the node the archive replaces");

    let counts = repository
        .restore_workspace_backup(&an_archive(
            vec![a_wallet("ops", &"b".repeat(64))],
            vec![RestoredNodeBundle {
                node: node.clone(),
                plugins: Vec::new(),
                plugin_installations: Vec::new(),
                role: None,
                wallet_profile_id: Some("ops".to_string()),
                signer_key: None,
                agent: None,
                skills: Vec::new(),
                demoted_skill_count: 0,
                labels: Default::default(),
                peers: Vec::new(),
                restart_hold: None,
                runtime_pin: None,
                inspection_source: None,
                identity_witness: None,
                identity_watches: Vec::new(),
            }],
        ))
        .expect("the archive replaces the only node holding the profile");
    assert_eq!(counts.updated_nodes, 1);
    assert_eq!(counts.neo_wallet_profile_count, 1);

    let stored = repository.list_neo_wallet_profiles().expect("profiles");
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].wallet_sha256,
        "b".repeat(64),
        "the archive's wallet identity must be the one that survives"
    );
}

/// The export reads a workspace through many separate connections, so nothing
/// stops a writer from committing between two of those reads. The exporter
/// brackets the whole set with a fence, and the fence has to see commits and
/// ignore reads — a fence that reported every read as a change would make every
/// backup fail.
#[test]
fn a_write_fence_sees_commits_made_by_another_connection_and_ignores_reads() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let repository = Repository::open(home.path().join("neonexus.db")).expect("workspace opens");

    let fence = repository.write_fence().expect("fence");
    assert!(
        !fence.has_seen_writes().expect("quiet workspace"),
        "nothing has been committed since the fence was taken"
    );

    repository.list_nodes().expect("read the nodes");
    repository.list_all_events().expect("read the journal");
    assert!(
        !fence.has_seen_writes().expect("after reads"),
        "reading on another connection must not move the fence"
    );

    a_node(&repository, "fenced", 27_220);
    assert!(
        fence.has_seen_writes().expect("after a write"),
        "a commit by another connection must be visible to the fence"
    );

    let later = repository.write_fence().expect("a second fence");
    assert!(
        !later.has_seen_writes().expect("quiet again"),
        "a fresh fence must start from the state as it is now"
    );
}

/// The last-resort barrier holds a read transaction so writers wait behind the
/// read. The reads it protects run on other connections, so the thing that must
/// not happen is the barrier locking out its own reader.
#[test]
fn a_blocking_fence_does_not_lock_out_the_reads_it_protects() {
    let home = tempfile::tempdir().expect("temporary workspace");
    let repository = Repository::open(home.path().join("neonexus.db")).expect("workspace opens");
    a_node(&repository, "seeded", 27_230);

    let barrier = repository.write_fence().expect("fence");
    barrier.block_writers().expect("hold a read transaction");
    assert!(
        repository.list_nodes().is_ok(),
        "another connection must still be able to read while the barrier is held"
    );
    assert!(
        repository.list_all_events().is_ok(),
        "the journal read must still work while the barrier is held"
    );
    barrier.release().expect("release the read transaction");

    // Once released, the fence is an ordinary one again.
    assert!(
        !barrier.has_seen_writes().expect("after release"),
        "nothing committed while the barrier was held"
    );
}
