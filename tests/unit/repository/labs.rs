use super::*;
use crate::signing::SignerKeyRef;

fn node_input(name: &str, rpc_port: u16) -> NewNode {
    NewNode {
        name: name.to_owned(),
        node_type: NodeType::NeoGo,
        network: Network::Testnet,
        binary_path: "neo-go".into(),
        args: vec!["--debug".into()],
        runtime_version: "0.122".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port,
        p2p_port: rpc_port + 1,
        ws_port: None,
    }
}

#[test]
fn network_only_edits_keep_arguments_and_quarantine_and_refuse_stale_or_bound_changes() -> Result<()>
{
    let temp = tempfile::tempdir()?;
    let repo = Repository::open(temp.path().join("nodes.db"))?;
    let node = repo.create_node(node_input("repeated", 20001))?;
    let peer = repo.create_node(node_input("peer", 21001))?;
    repo.create_node(node_input(&peer.id, 22001))?;
    assert!(repo.node_by_name_or_id(&peer.id).is_err());
    assert!(repo
        .update_node_network(&node, &node_input("unused", 21001))
        .is_err());
    let mut change = node_input("unused", 23001);
    change.args.clear();
    repo.update_node_network(&node, &change)?;
    assert!(repo.update_node_network(&node, &change).is_err());
    let current = repo.node_by_name_or_id(&node.id)?;
    assert_eq!(current.name, node.name);
    assert_eq!(current.args, node.args);
    repo.set_node_signer_key(&node.id, Some(&SignerKeyRef::new("bound", "account")?))?;
    change.network = Network::Mainnet;
    assert!(repo.update_node_network(&current, &change).is_err());
    let other = Repository::open(temp.path().join("import.db"))?;
    other.restore_node_with_plugins(&node, &[])?;
    let quarantined = other.node_by_name_or_id(&node.id)?;
    other.update_node_network(&quarantined, &change)?;
    let after = other.node_by_name_or_id(&node.id)?;
    assert!(after.binary_path.as_os_str().is_empty());
    let spec = other.quarantined_runtime_spec(&node.id)?.unwrap();
    assert_eq!(spec.args, node.args);
    Ok(())
}

#[test]
fn guarded_route_rechecks_monitors_inside_the_publication_transaction() -> Result<()> {
    use crate::core::chain_comparison::{ReadRoute, RouteAudit};
    let tmp = tempfile::tempdir()?;
    let repo = Repository::open(tmp.path().join("routes.db"))?;
    let a = repo.create_node(node_input("current", 23171))?;
    let b = repo.create_node(node_input("witness", 23181))?;
    let pin: ReadRoute = serde_json::from_value(serde_json::json!({
        "name":"checked","node_id":a.id,"network_id":1,"genesis":"genesis","height":10,
        "block_hash":"block","state_root":"state","guard":{"witness_id":b.id,"standby_id":null}
    }))?;
    let proofs = [RouteAudit {
        first: std::cmp::min(&a.id, &b.id).clone(),
        second: std::cmp::max(&a.id, &b.id).clone(),
        revision: 0,
    }];
    repo.save_route(&pin, None, &[&a, &b], &proofs)?;
    let mut next = pin.clone();
    next.height = 11;
    let mut swap = next.clone();
    swap.node_id = b.id.clone();
    swap.guard.as_mut().unwrap().witness_id = a.id.clone();
    let publish = || repo.save_route(&swap, Some(&pin), &[&b, &a], &proofs);
    let finish = || {
        repo.finish_route_read(
            &pin,
            &next,
            [&a, &b],
            &proofs,
            ("getcommittee", b"q", None),
            None,
        )
    };
    for difference in [None, Some("$[0]")] {
        assert!(repo
            .finish_route_read(
                &pin,
                &next,
                [&a, &b],
                &proofs,
                ("getcommittee", b"q", difference),
                Some(&|| false)
            )
            .is_err());
        assert!(repo.route_incidents(&pin.name)?.is_empty());
    }
    assert!(repo
        .save_route_while(&next, Some(&pin), &[&a, &b], &proofs, Some(&|| false))
        .is_err());
    assert_eq!(repo.read_route("checked")?, Some(pin.clone()));
    // Only the first check and external commits need a new grant review.
    let members = [&a, &b];
    let verify = repo.route_verifier(&pin, &members, None)?;
    assert!(verify()?);
    assert!(!verify()?);
    repo.connection()?.execute(
        "INSERT INTO runtime_events(occurred_at_unix,node_id,kind,severity,message)
         VALUES (0,?1,'rpc-health-changed','info','unrelated')",
        [&a.id],
    )?;
    assert!(verify()?);
    assert!(!verify()?);
    // Simulate the monitor committing after a clean RPC check.
    let monitor = repo.connection()?;
    let held = cache_conflicts::Conflict {
        magic: 1,
        genesis: "genesis".into(),
        height: 8,
        local_hash: "block".into(),
        local_root: Some("old".into()),
        live_hash: "block".into(),
        live_root: "live".into(),
        baseline: 2,
    };
    held.retain(&monitor)?;
    assert!(verify().is_err());
    assert!(publish().is_err());
    assert!(finish().is_err());
    assert!(repo.confirm_route(&pin, &[&a]).is_err());
    assert_eq!(repo.read_route("checked")?, Some(pin.clone()));
    assert!(Repository::open(repo.db_path())?
        .require_clear_cache(1)
        .is_err());
    repo.require_clear_cache(2)?;
    assert!(cache_conflicts::release(&monitor, 1, "genesis", 8, &[1]).is_err());
    assert!(cache_conflicts::release(&monitor, 1, "other", 8, &[2]).is_err());
    assert!(cache_conflicts::release(&monitor, 1, "genesis", 9, &[2]).is_err());
    assert_eq!(
        cache_conflicts::release(&monitor, 1, "genesis", 6, &[0, 0])?,
        0
    );
    assert_eq!(repo.cache_conflict(1)?.as_ref(), Some(&held));
    let later = cache_conflicts::Conflict { height: 10, ..held };
    later.retain(&monitor)?;
    assert_eq!(repo.cache_conflict_window(1)?.1, [8, 10]);
    assert_eq!(
        cache_conflicts::release(&monitor, 1, "genesis", 8, &[2])?,
        1
    );
    assert_eq!(repo.cache_conflict(1)?, Some(later));
    assert!(publish().is_err());
    assert_eq!(
        cache_conflicts::release(&monitor, 1, "genesis", 9, &[0, 2])?,
        1
    );
    repo.require_clear_cache(1)?;
    monitor.execute("INSERT INTO chain_audits(first_node,second_node,network_id,genesis,last_height,disputed_span,sampled_at,revision)
        VALUES(min(?1,?2),max(?1,?2),'1','genesis','11',?3,123,1)",
        rusqlite::params![a.id,b.id,r#"{"from":8,"through":8}"#])?;
    assert!(publish().is_err());
    assert!(finish().is_err());
    monitor.execute("UPDATE chain_audits SET disputed_span=NULL,coverage=?1,revision=2",
        [r#"{"high_water":11,"pending":[{"from":7,"through":7}],"resume_at":0,"retried":0,"missing":0}"#])?;
    assert!(publish().is_err());
    assert!(finish().is_err());
    assert_eq!(repo.read_route("checked")?, Some(pin.clone()));
    // A newer clean pass should not interrupt reads or promotion.
    monitor.execute("UPDATE chain_audits SET coverage=NULL,revision=3", [])?;
    repo.finish_route_read(
        &pin,
        &pin,
        [&a, &b],
        &proofs,
        ("getcommittee", b"q", Some("$[0]")),
        None,
    )?;
    assert!(
        publish().is_err(),
        "a new reply incident must also stop a pending swap"
    );
    repo.finish_route_read(
        &pin,
        &pin,
        [&a, &b],
        &proofs,
        ("getcommittee", b"q", None),
        None,
    )?;
    publish()?;
    assert!(
        finish().is_err(),
        "a stale reply cannot overwrite the new guard"
    );
    assert_eq!(repo.read_route("checked")?, Some(swap));
    Ok(())
}

#[test]
fn migrate_old_workspaces_and_reject_unknown_future_versions() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("old.db");
    let repo = Repository::open(&path)?;
    let node = repo.create_node(node_input("existing", 21001))?;
    repo.connection()?
        .execute_batch("DROP TABLE lab_members; DROP TABLE read_routes; DROP TABLE neofs_monitors; PRAGMA user_version=2;")?;
    let repo = Repository::open(&path)?;
    assert!(repo.lab_groups()?.is_empty());
    assert!(repo.read_routes()?.is_empty());
    assert!(repo.neofs_monitors()?.is_empty());
    repo.connection()?
        .execute_batch("DROP TABLE chain_audits; PRAGMA user_version=5;")?;
    let repo = Repository::open(&path)?;
    assert!(repo.open_chain_disputes(None)?.is_empty());
    repo.connection()?.execute_batch(
        "ALTER TABLE chain_audits DROP COLUMN coverage;
        ALTER TABLE chain_audits DROP COLUMN revision; PRAGMA user_version=6;",
    )?;
    assert_eq!(repo.list_nodes()?, vec![node]);
    let node = repo.node_by_name_or_id("existing")?;
    let other = repo.create_node(node_input("replica", 21121))?;
    repo.connection()?.execute(
        "INSERT INTO chain_audits(first_node,second_node,network_id,genesis,last_height,disputed_span,evidence,sampled_at)
        VALUES(min(?1,?2),max(?1,?2),'1','genesis','90',?3,?4,555)",
        rusqlite::params![node.id,other.id,r#"{"from":5,"through":6}"#,r#"{"height":5}"#],
    )?;
    let repo = Repository::open(&path)?;
    let cursor = repo.chain_cursor(&other.id, &node.id, 1, "genesis")?;
    assert_eq!(cursor.revision, 0);
    assert_eq!(cursor.last, Some(90));
    assert_eq!(cursor.disputed.unwrap().through, 6);
    let records = repo.chain_progress(None)?;
    assert_eq!(records[0].high_water, 90);
    assert_eq!(records[0].remaining, 0);
    let disputes = repo.open_chain_disputes(None)?;
    assert_eq!(disputes[0].first_evidence.as_ref().unwrap()["height"], 5);
    assert_eq!(repo.unfinished_chain_pairs()?.len(), 1);
    repo.connection()?.execute_batch(
        "DROP TRIGGER clear_identity_on_network_change;
        DROP TABLE identity_watches; DROP TABLE identity_reports; PRAGMA user_version=7;",
    )?;
    let repo = Repository::open(&path)?;
    assert!(repo.identity_watches(&node.id)?.is_empty());
    assert!(repo.identity_report(&node.id)?.is_none());
    repo.connection()?.execute_batch(
        "DROP TRIGGER clear_replica_after_network_change;
        DROP TABLE n3_replica_receipts; PRAGMA user_version=8;",
    )?;
    let repo = Repository::open(&path)?;
    assert!(repo.replica_receipt(&node.id)?.is_none());
    repo.connection()?
        .execute_batch("DROP TABLE route_incidents; PRAGMA user_version=9;")?;
    let repo = Repository::open(&path)?;
    assert_eq!(
        repo.connection()?
            .query_row("SELECT count(*) FROM route_incidents", [], |r| r
                .get::<_, u64>(0))?,
        0
    );
    assert_eq!(repo.unfinished_chain_pairs()?.len(), 1);
    assert_eq!(repo.node_by_name_or_id("existing")?, node);
    repo.delete_node(&other.id)?;
    assert!(repo.chain_progress(None)?.is_empty());
    repo.connection()?
        .execute_batch("PRAGMA user_version=999;")?;
    assert!(Repository::open(path).is_err());
    Ok(())
}

#[test]
fn private_lab_persists_only_public_identity_and_refuses_replaced_wallets() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("nodes");
    let db = temp.path().join("test.db");
    let repo = Repository::open(&db)?;
    let binary = temp.path().join("fixture");
    let bytes = b"fixture";
    fs::write(&binary, bytes)?;
    let runtime = RuntimeInstallation {
        package_id: "test".into(),
        label: "fixture".into(),
        version: "0.122".into(),
        node_type: NodeType::NeoGo,
        platform: crate::runtime::RuntimePlatform::current(),
        binary_path: binary.clone(),
        bytes: bytes.len() as u64,
        sha256: crate::snapshots::sha256_bytes(bytes),
        signature_verified: false,
        signer_public_key: None,
        installed_at_unix: 1,
    };
    let solo = repo.create_private_lab(&root, PrivateNetworkTemplate::SingleValidator, &runtime)?;
    let node = &solo[0];
    assert_eq!(repo.load_node_role(&node.id)?, Some(NodeRole::Consensus));
    assert_eq!(repo.lab_expected_peers()?[&node.id], 0);
    assert!(repo.set_node_role(&node.id, None).is_err());
    assert!(repo
        .set_node_signer_key(&node.id, Some(&SignerKeyRef::new("bound", "account")?))
        .is_err());
    let dir = root.join(&node.id);
    let (wallet, key, magic) = repo.lab_wallet(node, &dir)?;
    assert_eq!(repo.lab_validator_key(&node.id)?, Some(key));
    assert_eq!(repo.lab_groups()?[&node.id], magic);
    let replica = repo.add_lab_replica(magic, &runtime)?;
    assert_ne!(replica.rpc_port, node.rpc_port);
    assert_eq!(repo.load_node_role(&replica.id)?, Some(NodeRole::Observer));
    assert!(repo.lab_validator_key(&replica.id)?.is_none());
    let profile = repo.lab_profile(&replica.id)?.unwrap();
    assert!(!profile.consensus_enabled);
    assert_eq!(
        profile.seed_nodes,
        vec![format!("127.0.0.1:{}", node.p2p_port)]
    );
    assert_eq!(
        profile.committee_public_keys,
        repo.lab_profile(&node.id)?.unwrap().committee_public_keys
    );
    assert!(repo.add_lab_replica(0, &runtime).is_err());
    let pass = wallet.password.unwrap();
    assert!(!fs::read(&db)?
        .windows(pass.len())
        .any(|w| w == pass.as_bytes()));
    fs::write(dir.join("lab-wallet.json"), "{}")?;
    assert!(repo.lab_wallet(node, &dir).is_err());
    fs::write(binary, b"changed")?;
    assert!(repo
        .create_private_lab(&root, PrivateNetworkTemplate::FourValidators, &runtime)
        .is_err());
    assert_eq!(repo.list_nodes()?.len(), 2);
    Ok(())
}

/// Readiness has to describe the file a launch writes, not a plain node.
///
/// Diagnostics rendered every node from its definition alone, so a lab
/// validator was reported on the default private magic with an empty seed list
/// and an empty committee - a network it does not join - and carried two
/// warnings no operator could clear while the file on disk held its own magic
/// and its own committee.
#[test]
fn readiness_describes_the_lab_network_a_launch_writes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("nodes");
    let repo = Repository::open(temp.path().join("test.db"))?;
    let binary = temp.path().join("fixture");
    let bytes = b"fixture";
    fs::write(&binary, bytes)?;
    let runtime = RuntimeInstallation {
        package_id: "test".into(),
        label: "fixture".into(),
        version: "0.122".into(),
        node_type: NodeType::NeoGo,
        platform: crate::runtime::RuntimePlatform::current(),
        binary_path: binary.clone(),
        bytes: bytes.len() as u64,
        sha256: crate::snapshots::sha256_bytes(bytes),
        signature_verified: false,
        signer_public_key: None,
        installed_at_unix: 1,
    };
    let solo = repo.create_private_lab(&root, PrivateNetworkTemplate::SingleValidator, &runtime)?;
    let node = solo[0].clone();
    let dir = root.join(&node.id);
    let managed = crate::config::ConfigExporter::managed_target_path(&dir, &node);
    let contexts = crate::diagnostics::ConfigContextSource::new(&repo, None);
    let readiness =
        crate::diagnostics::evaluate_launch_readiness(&node, &solo, &[], &managed, &dir, &contexts);

    let magic = repo.lab_groups()?[&node.id];
    assert!(
        readiness.checks.iter().any(|check| {
            check.title == "Config network" && check.detail.contains(&magic.to_string())
        }),
        "readiness validated the default private magic instead of the lab's: {:?}",
        readiness.checks
    );
    assert!(
        !readiness.checks.iter().any(|check| {
            check.severity == crate::diagnostics::CheckSeverity::Warning
                && (check.title == "Config seeds" || check.title == "Config consensus")
        }),
        "a single-validator lab still carries a finding it cannot clear: {:?}",
        readiness.checks
    );
    Ok(())
}

/// An exported configuration has to belong to the network the node runs in.
///
/// The workspace export rendered every node from its duty alone, so a lab
/// validator was exported with the default magic, no seeds and no committee -
/// a different network from the one it runs in, while the page said the export
/// was the same artifact the CLI writes.
#[test]
fn a_workspace_config_export_carries_the_lab_identity() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("nodes");
    let repo = Repository::open(temp.path().join("test.db"))?;
    let binary = temp.path().join("fixture");
    let bytes = b"fixture";
    fs::write(&binary, bytes)?;
    let runtime = RuntimeInstallation {
        package_id: "test".into(),
        label: "fixture".into(),
        version: "0.122".into(),
        node_type: NodeType::NeoGo,
        platform: crate::runtime::RuntimePlatform::current(),
        binary_path: binary.clone(),
        bytes: bytes.len() as u64,
        sha256: crate::snapshots::sha256_bytes(bytes),
        signature_verified: false,
        signer_public_key: None,
        installed_at_unix: 1,
    };
    let solo = repo.create_private_lab(&root, PrivateNetworkTemplate::SingleValidator, &runtime)?;
    let node = solo[0].clone();
    let magic = repo.lab_groups()?[&node.id];
    let key = repo.lab_validator_key(&node.id)?.expect("a validator key");

    let export = crate::config::WorkspaceConfigExporter::write(
        temp.path().join("export"),
        &repo,
        None,
        &[(node.clone(), Vec::new())],
        "test",
    )?;
    let text = fs::read_to_string(&export.report.nodes[0].path)?;

    assert!(
        text.contains(&magic.to_string()),
        "the export lost the lab magic:\n{text}"
    );
    assert!(
        text.to_ascii_lowercase()
            .contains(&key.to_ascii_lowercase()),
        "the export lost the committee key:\n{text}"
    );
    assert!(
        text.contains("lab-wallet.json"),
        "the export lost the validator wallet:\n{text}"
    );
    Ok(())
}

/// A lab member's network, peers and managed configuration are fixed, and the
/// workspace refuses the change rather than letting the frozen seed list keep
/// dialling a port nothing listens on.
///
/// The detail page renders the P2P port `readonly`, which is presentation. The
/// rule lives in the schema (`protect_lab_network`), so a forged form, the node
/// editor and the assistant's listener operation are refused in the same place.
/// Nothing pinned it: dropping the trigger would have broken every lab quietly.
#[test]
fn a_lab_member_cannot_change_its_network_or_p2p_port() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("nodes");
    let repo = Repository::open(temp.path().join("test.db"))?;
    let binary = temp.path().join("fixture");
    let bytes = b"fixture";
    fs::write(&binary, bytes)?;
    let runtime = RuntimeInstallation {
        package_id: "test".into(),
        label: "fixture".into(),
        version: "0.122".into(),
        node_type: NodeType::NeoGo,
        platform: crate::runtime::RuntimePlatform::current(),
        binary_path: binary.clone(),
        bytes: bytes.len() as u64,
        sha256: crate::snapshots::sha256_bytes(bytes),
        signature_verified: false,
        signer_public_key: None,
        installed_at_unix: 1,
    };
    let solo = repo.create_private_lab(&root, PrivateNetworkTemplate::SingleValidator, &runtime)?;
    let node = solo[0].clone();
    let input = |p2p_port: u16, rpc_port: u16| NewNode {
        name: node.name.clone(),
        node_type: node.node_type,
        network: node.network,
        binary_path: node.binary_path.clone(),
        args: node.args.clone(),
        runtime_version: node.runtime_version.clone(),
        storage_engine: node.storage_engine,
        rpc_port,
        p2p_port,
        ws_port: node.ws_port,
    };

    let moved = repo
        .update_node_network(&node, &input(node.p2p_port + 1, node.rpc_port))
        .expect_err("a lab member's P2P port is fixed");
    assert!(
        moved.to_string().contains("Private lab members"),
        "the refusal has to say what stopped it: {moved}"
    );
    assert_eq!(repo.node_by_name_or_id(&node.id)?.p2p_port, node.p2p_port);

    // The editor writes the whole row and is refused by the same rule.
    assert!(repo
        .update_node(&node.id, input(node.p2p_port + 1, node.rpc_port))
        .is_err());
    assert_eq!(repo.node_by_name_or_id(&node.id)?.p2p_port, node.p2p_port);

    // RPC and WebSocket are the two listeners a lab member may still move.
    repo.update_node_network(&node, &input(node.p2p_port, node.rpc_port + 100))?;
    assert_eq!(
        repo.node_by_name_or_id(&node.id)?.rpc_port,
        node.rpc_port + 100
    );
    Ok(())
}
