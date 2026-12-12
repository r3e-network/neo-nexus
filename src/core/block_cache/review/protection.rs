use super::*;

/// Independent clients can agree at the moving tip after a temporary
/// disagreement. Check the stored holds and a live indexed boundary even
/// before the background sampler has visited the pair.
pub(crate) fn protect(
    repo: &Repository,
    nodes: &[&NodeConfig],
    network_id: u64,
    genesis: &str,
    through: u64,
) -> Result<()> {
    let Some(first) = nodes.first() else {
        return Ok(());
    };
    if first.node_type.family() != ChainFamily::NeoN3 {
        return Ok(());
    }
    let magic = u32::try_from(network_id)?;
    repo.require_clear_cache(magic)?;
    let mut reviewed = false;
    for node in nodes {
        if let Some(record) = repo.cache_review(&node.id, magic)? {
            record.require_clear(genesis)?;
            reviewed = true;
        }
    }
    if !path(repo)?.try_exists()? {
        ensure!(!reviewed, "已巡检的共享区块库缺失，暂停核验。");
        return Ok(());
    }
    let db = reader(repo)?;
    let tip = tip_at(&db, magic, u32::MAX)?;
    let Some(tip) = tip else {
        ensure!(!reviewed, "已巡检的网络缓存缺失，暂停核验。");
        return Ok(());
    };
    ensure!(tip.genesis == genesis, "共享区块库与在线创世块不一致。");
    let end = through.min(tip.height.into());
    let height: Option<u32> = db.query_row(
        "SELECT MAX(height) FROM n3_checkpoints WHERE magic=?1 AND height<=?2",
        params![magic, end],
        |r| r.get(0),
    )?;
    let marker = backfill::frontier(&db, magic)?.min(u32::try_from(end)?);
    let height = height.max((marker > 0).then_some(marker));
    if end == u64::from(tip.height) {
        ensure!(height == Some(tip.height), "区块库末块检查点缺失。");
    }
    let Some(h) = height else { return Ok(()) };
    let (pin, saved) = point(&db, magic, h)?;
    let read = checkpoint_reader(Duration::from_secs(6));
    for node in nodes {
        let (hash, root) = read(node, h)?;
        ensure!(
            hash == pin.hash,
            "{} 在高度 {h} 与共享区块库的哈希不一致。请执行「巡检区块库」。",
            node.name
        );
        if let Some(expected) = &saved.root {
            ensure!(
                root.is_some(),
                "{} 缺少高度 {h} 的状态根，请检查历史状态服务。",
                node.name
            );
            ensure!(
                root.as_ref() == Some(expected),
                "{} 在高度 {h} 与共享区块库的状态根不一致。请执行「巡检区块库」。",
                node.name
            );
        }
    }
    Ok(())
}
