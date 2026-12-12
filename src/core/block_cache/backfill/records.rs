use super::*;
use crate::types::NodeType;

#[derive(Debug)]
pub(in crate::core::block_cache) struct ConflictingRoots {
    pub height: u32,
    pub source: String,
    pub hash: String,
    pub original: String,
    pub rechecked: String,
}

impl std::fmt::Display for ConflictingRoots {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "高度 {} 的原始检查点与补验记录状态根不一致。",
            self.height
        )
    }
}
impl std::error::Error for ConflictingRoots {}

#[derive(Serialize)]
pub(in crate::core::block_cache) struct Proof {
    pub height: u32,
    pub hash: String,
    pub root: String,
    digest: String,
    pub id: String,
    pub client: String,
    pub version: String,
    witness_id: String,
    pub witness_client: String,
    pub witness_version: String,
    original: Option<(String, String, String, bool)>,
}

// Validate both sides of a supplemented prefix. In particular a missing
// original root must not mask the later removal of a previously known root.
pub(in crate::core::block_cache) fn read(
    db: &Connection,
    magic: u32,
    from: u32,
    end: u32,
    mut check: impl FnMut(&Proof) -> Result<()>,
) -> Result<()> {
    let mut q=db.prepare("SELECT r.height,r.hash,r.root,r.digest,r.source_id,r.client,r.version,
        r.witness_id,r.witness_client,r.witness_version,r.baseline,b.hash,b.digest,c.hash,c.root,c.source_id,c.client,c.version
        FROM n3_rechecks r LEFT JOIN n3_blocks b ON b.magic=r.magic AND b.height=r.height
        LEFT JOIN n3_checkpoints c ON c.magic=r.magic AND c.height=r.height
        WHERE r.magic=?1 AND r.height BETWEEN ?2 AND ?3 ORDER BY r.height")?;
    let mut rows = q.query(params![magic, from, end])?;
    for height in from..=end {
        let row = rows
            .next()?
            .with_context(|| format!("高度 {height} 的补验记录缺失。"))?;
        let hash: String = row.get(1)?;
        let root: String = row.get(2)?;
        let digest: String = row.get(3)?;
        let valid = |s: &str| {
            s.len() == 66 && s.starts_with("0x") && s[2..].bytes().all(|b| b.is_ascii_hexdigit())
        };
        ensure!(
            row.get::<_, u32>(0)? == height
                && valid(&hash)
                && valid(&root)
                && digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit())
                && row.get::<_, Option<String>>(11)?.as_ref() == Some(&hash)
                && row.get::<_, Option<String>>(12)?.as_ref() == Some(&digest),
            "高度 {height} 的补验记录与缓存数据不符。"
        );
        let baseline: u8 = row.get(10)?;
        let original = if let Some(pin) = row.get::<_, Option<String>>(13)? {
            let saved: Option<String> = row.get(14)?;
            if let Some(prior) = saved
                .as_ref()
                .filter(|v| baseline == 2 && pin == hash && *v != &root)
            {
                return Err(ConflictingRoots {
                    height,
                    source: row.get(15)?,
                    hash,
                    original: prior.clone(),
                    rechecked: root,
                }
                .into());
            }
            ensure!(
                pin == hash
                    && ((baseline == 1 && saved.is_none())
                        || (baseline == 2 && saved.as_ref() == Some(&root))),
                "高度 {height} 的原始检查点已变化。"
            );
            Some((row.get(15)?, row.get(16)?, row.get(17)?, saved.is_some()))
        } else {
            ensure!(baseline == 0, "高度 {height} 的原始检查点缺失。");
            None
        };
        let p = Proof {
            height,
            hash,
            root,
            digest,
            id: row.get(4)?,
            client: row.get(5)?,
            version: row.get(6)?,
            witness_id: row.get(7)?,
            witness_client: row.get(8)?,
            witness_version: row.get(9)?,
            original,
        };
        ensure!(
            !p.id.is_empty()
                && !p.witness_id.is_empty()
                && p.witness_id != p.id
                && p.client.parse::<NodeType>()?.family() == ChainFamily::NeoN3
                && p.witness_client.parse::<NodeType>()?.family() == ChainFamily::NeoN3,
            "高度 {height} 的补验来源无效。"
        );
        check(&p)?;
    }
    Ok(())
}
