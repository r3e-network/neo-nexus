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
