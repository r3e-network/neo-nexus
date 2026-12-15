use super::*;

fn setup() -> Result<(Connection, Tip)> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE n3_checkpoints(magic,height,hash,root,source_id,client,version);
        CREATE TABLE n3_blocks(magic,height,hash);",
    )?;
    for h in [32, 96, 128] {
        let hash = format!("0x{h:064x}");
        db.execute("INSERT INTO n3_blocks VALUES(42,?1,?2)", params![h, hash])?;
        db.execute(
            "INSERT INTO n3_checkpoints VALUES(42,?1,?2,?3,'source',?4,'v1')",
            params![
                h,
                hash,
                format!("0x{:064x}", h + 1),
                if h == 96 { "neo-rs" } else { "neo-go" }
            ],
        )?;
    }
    Ok((
        db,
        Tip {
            magic: 42,
            height: 128,
            genesis: format!("0x{:064x}", 0),
            hash: format!("0x{:064x}", 128),
            bytes: 1000,
            transactions: 1,
        },
    ))
}

#[test]
fn replica_seals_every_checkpoint_and_stops_on_first_failure() -> Result<()> {
    let (db, tip) = setup()?;
    let mut visited = vec![];
    let output = manifest(&db, &tip, NodeType::NeoRs, |h, _, _| {
        visited.push(h);
        Ok(())
    })?;
    assert_eq!(visited, [32, 96, 128]);
    assert_eq!(output.checkpoints, 3);
    assert_eq!(output.cross_client, 2);
    visited.clear();
    let error = manifest(&db, &tip, NodeType::NeoRs, |h, _, _| {
        visited.push(h);
        ensure!(h != 96, "different state at {h}");
        Ok(())
    })
    .unwrap_err();
    assert!(error.to_string().contains("96"));
    assert_eq!(visited, [32, 96]);
    db.execute(
        "UPDATE n3_checkpoints SET root=?1 WHERE height=32",
        [format!("0x{:064x}", 404)],
    )?;
    let revised = manifest(&db, &tip, NodeType::NeoRs, |_, _, _| Ok(()))?;
    assert_ne!(output.digest, revised.digest);
    Ok(())
}

#[test]
fn replica_rejects_gaps_missing_roots_and_corrupt_references() -> Result<()> {
    for mutation in [
        "DELETE FROM n3_checkpoints WHERE height=96",
        "DELETE FROM n3_checkpoints WHERE height=128",
        "UPDATE n3_checkpoints SET root=NULL WHERE height=32",
        "UPDATE n3_checkpoints SET root='invalid' WHERE height=96",
        "DELETE FROM n3_blocks WHERE height=32",
        "UPDATE n3_blocks SET hash='unrelated' WHERE height=96",
        "UPDATE n3_checkpoints SET client='neox-rs' WHERE height=96",
    ] {
        let (db, tip) = setup()?;
        db.execute(mutation, [])?;
        assert!(
            manifest(&db, &tip, NodeType::NeoGo, |_, _, _| Ok(())).is_err(),
            "{mutation}"
        );
    }
    Ok(())
}

#[test]
fn supplemental_prefix_respects_creation_time_and_detects_damage() -> Result<()> {
    let home = tempfile::tempdir()?;
    let repo = Repository::open(home.path().join("history.db"))?;
    let mut db = writer(&repo)?;
    let tip = Tip {
        magic: 42,
        height: 4,
        genesis: format!("0x{:064x}", 0),
        hash: format!("0x{:064x}", 4),
        bytes: 4,
        transactions: 0,
    };
    for h in 0..=4 {
        let hash = format!("0x{h:064x}");
        db.execute(
            "INSERT INTO n3_blocks VALUES(42,?1,?2,X'00',?3,?1,0)",
            params![h, hash, format!("{h:064x}")],
        )?;
        if h == 2 || h == 4 {
            db.execute(
                "INSERT INTO n3_checkpoints VALUES(42,?1,?2,?3,'origin','neo-go','1')",
                params![h, hash, format!("0x{:064x}", 100 + h)],
            )?;
        }
    }
    let read = |db: &Connection| manifest(db, &tip, NodeType::NeoGo, |_, _, _| Ok(()));
    let old = read(&db)?;
    assert_eq!(old.checkpoints, 2);
    assert_eq!(old.backfilled_through, None);
    for h in 1..=4 {
        db.execute(
            "INSERT INTO n3_rechecks VALUES(42,?1,?2,?3,?4,?5,'a','neo-go','1','b','neo-rs','2')",
            params![
                h,
                format!("0x{h:064x}"),
                format!("0x{:064x}", 100 + h),
                format!("{h:064x}"),
                if h % 2 == 0 { 2 } else { 0 }
            ],
        )?;
        db.execute(
            "INSERT OR REPLACE INTO n3_recheck_heads VALUES(42,?1,?2)",
            params![h, format!("0x{h:064x}")],
        )?;
        let current = read(&db)?;
        assert_eq!(current.backfilled_through, Some(h));
        assert_eq!(current.cross_client, h);
        assert_eq!(current.checkpoints, 2 + h.div_ceil(2));
        assert_eq!(
            manifest_at(&db, &tip, NodeType::NeoGo, 0, |_, _, _| Ok(()))?,
            old
        );
    }
    assert_eq!(backfill::frontier(&db, 43)?, 0);
    for mutation in [
        "DELETE FROM n3_rechecks WHERE height=1",
        "DELETE FROM n3_rechecks WHERE height=4",
        "DELETE FROM n3_recheck_heads",
        "DELETE FROM n3_checkpoints WHERE height=2",
        "UPDATE n3_checkpoints SET root=NULL WHERE height=2",
        "UPDATE n3_blocks SET digest='changed' WHERE height=1",
        "UPDATE n3_rechecks SET witness_client='neox-rs' WHERE height=1",
        "UPDATE n3_rechecks SET root=hash WHERE height=2",
    ] {
        let tx = db.transaction()?;
        tx.execute(mutation, [])?;
        assert!(read(&tx).is_err(), "{mutation}");
    }
    db.execute("UPDATE n3_checkpoints SET root=NULL WHERE height=2", [])?;
    db.execute("UPDATE n3_rechecks SET baseline=1 WHERE height=2", [])?;
    assert!(manifest_at(&db, &tip, NodeType::NeoGo, 0, |_, _, _| Ok(())).is_err());
    assert_eq!(read(&db)?.checkpoints, 4);
    Ok(())
}

#[test]
fn replica_rejection_names_a_failed_journal_write() -> Result<()> {
    use crate::events::EventKind;
    use crate::types::{Network, NodeConfig, NodeStatus, StorageEngine};
    let home = tempfile::tempdir()?;
    let repo = Repository::open(home.path().join("replica-audit.db"))?;
    let source = NodeConfig {
        id: "node-source".to_string(),
        name: "source".to_string(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: home.path().join("neo-go"),
        args: vec![],
        runtime_version: "0.106.0".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 30332,
        p2p_port: 30333,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    };
    let replica = Replica {
        source,
        target: NewNode {
            name: "replica-target".to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: home.path().join("missing-neo-go"),
            args: vec![],
            runtime_version: "0.106.0".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 30334,
            p2p_port: 30335,
            ws_port: None,
        },
        package: RuntimeInstallation {
            package_id: "missing-package".to_string(),
            label: "missing".to_string(),
            node_type: NodeType::NeoGo,
            version: "0.106.0".to_string(),
            platform: RuntimePlatform::current(),
            binary_path: home.path().join("missing-neo-go"),
            sha256: "0".repeat(64),
            signature_verified: false,
            signer_public_key: None,
            bytes: 0,
            installed_at_unix: 0,
        },
        profile: None,
        tip: Tip {
            magic: 42,
            height: 128,
            genesis: format!("0x{:064x}", 0),
            hash: format!("0x{:064x}", 128),
            bytes: 1000,
            transactions: 1,
        },
        manifest: Manifest {
            backfilled_through: None,
            checkpoints: 1,
            cross_client: 0,
            digest: "0".repeat(64),
        },
    };
    // The build refuses a missing installation binary before touching the
    // workspace, and that refusal is journalled as a rejected replica.
    let baseline = replica
        .execute(&repo)
        .expect_err("missing installation binary is refused")
        .to_string();
    assert!(!baseline.is_empty());
    let db = rusqlite::Connection::open(repo.db_path())?;
    db.execute_batch(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
    )?;
    let error = replica
        .execute(&repo)
        .expect_err("missing installation binary is refused")
        .to_string();
    assert!(
        error.contains(&baseline),
        "the refusal reason stays: {error}"
    );
    assert!(error.contains("审计事件未能记录"), "{error}");
    assert!(error.contains("journal unavailable test"), "{error}");
    db.execute_batch("DROP TRIGGER refuse_journal")?;
    let recovered = replica
        .execute(&repo)
        .expect_err("missing installation binary is refused")
        .to_string();
    assert_eq!(recovered, baseline);
    let recorded = repo
        .list_recent_events(20)?
        .iter()
        .filter(|event| event.kind == EventKind::ReplicaRejected)
        .count();
    assert_eq!(recorded, 2, "baseline and the retried attempt are recorded");
    Ok(())
}
