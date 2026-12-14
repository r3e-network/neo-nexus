use super::*;
use crate::signing::{
    ConfiguredSignerBackend, LocalSignerConfig, SignerBackendKind, SignerBackendProfile,
};

const KEY: &str = "03b209fd4f53a7170ea4444e0cb0a6bb6a53c2bd016926989cf85f9b0fba17a70c";

#[test]
fn local_identity_needs_both_a_matching_key_and_the_observed_chain() {
    let profile =
        SignerBackendProfile::new("test", "Test", SignerBackendKind::LocalSigner).unwrap();
    let config = LocalSignerConfig::new("http://127.0.0.1:9991", KEY, 42).unwrap();
    let backend = ConfiguredSignerBackend::local_signer(profile, config).unwrap();
    let registry = SignerRegistry::new([backend], None, None).unwrap();
    let resolve = |key: &str, magic| {
        bound_key(
            &registry,
            None,
            Some(&SignerKeyRef::new("test", key).unwrap()),
            magic,
        )
    };
    assert_eq!(resolve(KEY, Some(42)).as_deref(), Some(KEY));
    assert!(resolve(KEY, None).is_none());
    assert!(resolve(KEY, Some(43)).is_none());
    assert!(resolve("unrelated", Some(42)).is_none());
}

#[test]
fn unavailable_does_not_erase_prior_loss_or_prove_recovery() {
    let observe = |present, old| Entry::observe(Duty::Oracle, None, true, present, old);
    let first = observe(Some(false), None);
    assert!(!first.lost);
    let active = observe(Some(true), Some(&first));
    let unknown = observe(None, Some(&active));
    let lost = observe(Some(false), Some(&unknown));
    let fault = observe(None, Some(&lost));
    assert!(!unknown.lost && lost.lost && fault.lost);
    assert_eq!(fault.last_confirmed, Some(false));
    assert_eq!(observe(Some(true), Some(&fault)), active);
}

#[test]
fn election_requires_valid_distinct_points_and_recognizes_both_rpc_forms() {
    assert_eq!(
        election_keys(&json!([KEY])),
        election_keys(&json!([{"publickey":KEY.to_uppercase()}]))
    );
    assert_eq!(election_keys(&json!([KEY])).unwrap().len(), 1);
    assert!(election_keys(&json!([KEY, KEY.to_uppercase()])).is_none());
    assert!(election_keys(&json!([KEY, "bad"])).is_none());
    assert!(election_keys(&json!([])).is_none());
    assert_eq!(fingerprint(KEY), fingerprint(&KEY.to_uppercase()));
    assert_eq!(
        fingerprint(KEY).unwrap(),
        sha256_hex(&hex_bytes(KEY).unwrap())[..32]
    );
}

#[test]
fn v12_upgrade_keeps_watches_and_rejects_late_identity_writes() -> Result<()> {
    use crate::types::{Network, NewNode, NodeStatus, NodeType};
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("workspace.db");
    let repo = Repository::open(&path)?;
    let node = repo.create_node(NewNode {
        name: "reader".into(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: "neo-go".into(),
        runtime_version: "0.122".into(),
        storage_engine: NodeType::NeoGo.default_storage_engine(),
        args: vec![],
        rpc_port: 0,
        p2p_port: 23331,
        ws_port: None,
    })?;
    Change::prepare(&repo, &node, true, &format!("oracle {KEY}"))?.apply(&repo, &node)?;
    repo.update_node_status(&node.id, NodeStatus::Running, Some(17))?;
    let node = repo.node_by_name_or_id(&node.id)?;
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch("DROP TRIGGER clear_identity_failure_on_network_change; DROP TABLE identity_failures; PRAGMA user_version=12;")?;
    let repo = Repository::open(&path)?;
    let before_upgrade = repo.identity_snapshot(&node)?;
    drop(repo);
    db.execute_batch("DROP TRIGGER protect_identity_witness; DROP TRIGGER protect_identity_witness_deletion; DROP TABLE identity_witnesses; PRAGMA user_version=13;")?;
    let repo = Repository::open(&path)?;
    let empty = repo.identity_snapshot(&node)?;
    assert!(empty.witness.is_none());
    assert_eq!(before_upgrade.watches, empty.watches);
    assert_eq!(empty.watches.len(), 1);
    assert!(empty.report.is_none() && empty.failure.is_none());
    let attempt = |snapshot: &Snapshot| {
        Check::Failed(
            Failure::observe(
                snapshot,
                &anyhow::Error::msg(Reason::RpcDisabled),
                123,
                None,
            )
            .0,
        )
    };
    repo.save_identity_check(&node, &empty, &attempt(&empty), None)?;
    assert!(repo
        .save_identity_check(&node, &empty, &attempt(&empty), None)
        .is_err());
    let before = repo.identity_snapshot(&node)?;
    let data = Evidence {
        source: None,
        public: Value::Null,
        bound: None,
        bound_expected: false,
        role: None,
        magic: 42,
        genesis: "genesis".into(),
        observation: Some(Sample {
            state_root: None,
            height: 8,
            hash: "hash".into(),
            members: BTreeMap::from([(Duty::Oracle, BTreeSet::from([fingerprint(KEY).unwrap()]))]),
        }),
    };
    let (sample, _) = evaluate(&node, &before, data)?;
    let good = Check::Sample(Box::new(sample));
    repo.save_identity_check(&node, &before, &attempt(&before), None)?;
    assert!(repo
        .save_identity_check(&node, &before, &good, None)
        .is_err());
    let failed = status_at(&repo, &node, 130)?;
    assert_eq!(failed["failure"]["consecutive"], 2);
    assert_eq!(failed["failure"]["age_seconds"], 7);
    assert!(failed["report"].is_null());
    let snapshot = repo.identity_snapshot(&node)?;
    repo.save_identity_check(&node, &snapshot, &good, None)?;
    assert!(repo
        .save_identity_check(&node, &snapshot, &attempt(&snapshot), None)
        .is_err());
    assert!(repo.identity_snapshot(&node)?.failure.is_none());
    let snapshot = repo.identity_snapshot(&node)?;
    repo.save_identity_check(&node, &snapshot, &attempt(&snapshot), None)?;
    db.execute("UPDATE nodes SET network='testnet' WHERE id=?1", [&node.id])?;
    let next = repo.node_by_name_or_id(&node.id)?;
    let cleared = repo.identity_snapshot(&next)?;
    assert!(cleared.report.is_none() && cleared.failure.is_none() && cleared.watches.is_empty());
    Ok(())
}

/// The lab table and the fleet a history review chooses a peer from are two
/// reads. Folding either failure into `None` cleared a review already recorded
/// for the conflict and made an unreadable workspace look like a conflict with
/// no independent peer left to try.
#[test]
fn an_unreadable_lab_or_fleet_read_fails_the_history_peer_context_instead_of_emptying_it(
) -> Result<()> {
    use crate::types::{Network, NewNode, NodeType};
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("workspace.db");
    let repo = Repository::open(&db_path)?;
    let node = repo.create_node(NewNode {
        name: "validator".into(),
        network: Network::Testnet,
        node_type: NodeType::NeoGo,
        binary_path: "/opt/neo-go".into(),
        args: vec![],
        runtime_version: "test".into(),
        storage_engine: NodeType::NeoGo.default_storage_engine(),
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: None,
    })?;
    let (groups, nodes) = super::super::history::review_peer_context(&repo)?;
    assert!(groups.is_empty());
    assert_eq!(nodes.len(), 1);

    let connection = rusqlite::Connection::open(&db_path)?;
    connection.execute(
        "INSERT INTO lab_members (node_id, magic, position, profile, wallet_digest)
         VALUES (?1, 5000000000, 0, 'not-json', NULL)",
        rusqlite::params![node.id],
    )?;
    let error = super::super::history::review_peer_context(&repo)
        .expect_err("an unreadable lab membership must fail the history peer context");
    assert!(
        error
            .to_string()
            .contains("failed to read the private lab membership for the history review"),
        "the failure names the read: {error:#}"
    );

    connection.execute(
        "UPDATE lab_members SET magic = 123 WHERE node_id = ?1",
        rusqlite::params![node.id],
    )?;
    connection.execute(
        "UPDATE nodes SET rpc_port = 'unreadable' WHERE id = ?1",
        rusqlite::params![node.id],
    )?;
    let error = super::super::history::review_peer_context(&repo)
        .expect_err("an unreadable fleet must fail the history peer context");
    assert!(
        error
            .to_string()
            .contains("failed to read the fleet for the history review"),
        "the failure names the read: {error:#}"
    );
    Ok(())
}
