use super::super::{Follow, PolicyChange};
use super::*;
use crate::{
    repository::Repository,
    types::{Network, NewNode, NodeType, StorageEngine},
};

#[test]
fn cache_policy_is_atomic_scoped_and_drops_with_network_or_node() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let make = |name: &str, network, port| NewNode {
        name: name.into(),
        network,
        node_type: NodeType::NeoGo,
        binary_path: "/opt/neo-go".into(),
        args: vec![],
        runtime_version: "test".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: port,
        p2p_port: port + 1,
        ws_port: None,
    };
    let a = repo.create_node(make("first", Network::Testnet, 10332))?;
    let b = repo.create_node(make("second", Network::Testnet, 20332))?;
    let c = repo.create_node(make("public", Network::Mainnet, 30332))?;
    assert!(PolicyChange::prepare(&repo, &a, Some(0)).is_err());
    assert!(PolicyChange::prepare(&repo, &a, Some(65537)).is_err());
    let stale = PolicyChange::prepare(&repo, &b, Some(16))?;
    PolicyChange::prepare(&repo, &a, Some(1))?.apply(&repo, &a)?;
    assert!(stale.apply(&repo, &b).is_err());
    assert_eq!(Follow::current(&repo, &b)?.unwrap().node_id, a.id);
    assert!(Follow::current(&repo, &c)?.is_none());
    PolicyChange::prepare(&repo, &c, Some(65536))?.apply(&repo, &c)?;
    assert_eq!(Follow::current(&repo, &c)?.unwrap().max_bytes(), 1u64 << 36);
    repo.update_node_network(&a, &make("first", Network::Mainnet, 10332))?;
    assert!(Follow::current(&repo, &b)?.is_none());
    assert_eq!(repo.cache_sources()?.len(), 1);
    repo.delete_node(&c.id)?;
    assert!(repo.cache_sources()?.is_empty());
    assert!(!dir.path().join("n3-blocks.sqlite3").exists());
    Ok(())
}

fn transaction(nonce: u8) -> (Vec<u8>, [u8; 32]) {
    let mut tx = vec![0; 25];
    tx[1] = nonce;
    tx.push(1);
    tx.extend([0; 20]);
    tx.extend([0, 0, 1, 0x40]);
    let hash = Sha256::digest(&tx).into();
    tx.extend([1, 0, 0]);
    (tx, hash)
}

#[test]
fn merkle_commits_to_order_and_duplicates_the_last_odd_leaf() {
    let (a, x) = transaction(1);
    let (b, y) = transaction(2);
    let (c, z) = transaction(3);
    let pair = |a: [u8; 32], b: [u8; 32]| -> [u8; 32] {
        Sha256::digest(Sha256::digest([a, b].concat())).into()
    };
    let root = pair(pair(x, y), pair(z, z));
    assert_eq!(verify(&[0], &[0; 32]).unwrap(), 0);
    assert_eq!(verify(&[vec![1], a.clone()].concat(), &x).unwrap(), 1);
    assert_eq!(
        verify(&[vec![3], a.clone(), b.clone(), c.clone()].concat(), &root).unwrap(),
        3
    );
    assert!(verify(&[vec![3], b, a.clone(), c].concat(), &root).is_err());
    assert!(verify(&[vec![2], a.clone(), a].concat(), &pair(x, x)).is_err());
}

#[test]
fn block_body_checks_lengths_and_witness_boundaries() {
    let (tx, hash) = transaction(1);
    let mut block = [vec![1], tx].concat();
    for n in 0..block.len() {
        assert!(verify(&block[..n], &hash).is_err());
    }
    assert!(verify(&[&[0xfd, 1, 0], &block[1..]].concat(), &hash).is_err());
    block.push(0);
    assert!(verify(&block, &hash).is_err());
    block.pop();
    block[51] = 0;
    assert!(verify(&block, &hash).is_err());
    block[51] = 1;
    block[47] = 0xff;
    assert!(verify(&block, &hash).is_err());
}

#[test]
fn an_uninspectable_cache_path_is_not_reported_as_missing() -> Result<()> {
    let path = std::path::Path::new("/workspace/n3-blocks.sqlite3");
    let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "not found");
    assert_eq!(
        super::super::classify_cache_database(path, Err(missing))?,
        super::super::CacheDatabaseState::Missing
    );
    let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
    let error = super::super::classify_cache_database(path, Err(denied))
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("无法检查共享区块库"), "{error}");
    assert!(error.contains("access denied"), "{error}");

    let directory = tempfile::tempdir()?;
    let file = directory.path().join("n3-blocks.sqlite3");
    std::fs::write(&file, b"cache")?;
    let metadata = std::fs::symlink_metadata(&file)?;
    assert_eq!(
        super::super::classify_cache_database(&file, Ok(metadata))?,
        super::super::CacheDatabaseState::File
    );
    let folder = directory.path().join("folder");
    std::fs::create_dir(&folder)?;
    let metadata = std::fs::symlink_metadata(&folder)?;
    assert_eq!(
        super::super::classify_cache_database(&folder, Ok(metadata))?,
        super::super::CacheDatabaseState::NotFile
    );
    Ok(())
}

#[test]
fn requiring_the_shared_cache_names_a_wrong_kind_instead_of_no_cache() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let repo = Repository::open(directory.path().join("workspace.db"))?;
    let missing = super::super::require_cache_database(&repo, "there is no cache")
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert_eq!(missing, "there is no cache");
    let cache = directory.path().join("n3-blocks.sqlite3");
    std::fs::create_dir(&cache)?;
    let error = super::super::require_cache_database(&repo, "there is no cache")
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("存在但不是普通文件"), "{error}");
    assert_ne!(error, "there is no cache");
    std::fs::remove_dir(&cache)?;
    std::fs::write(&cache, b"cache")?;
    super::super::require_cache_database(&repo, "there is no cache")?;
    assert!(super::super::review::available(&repo)?);
    std::fs::remove_file(&cache)?;
    assert!(!super::super::review::available(&repo)?);
    Ok(())
}

#[test]
fn a_chain_database_file_that_cannot_be_inspected_is_not_called_incomplete() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let current = directory.path().join("CURRENT");
    assert!(!super::super::chain_database_file_exists(&current)?);
    std::fs::write(&current, b"manifest")?;
    assert!(super::super::chain_database_file_exists(&current)?);
    let directory_as_file = directory.path().join("folder");
    std::fs::create_dir(&directory_as_file)?;
    assert!(!super::super::chain_database_file_exists(
        &directory_as_file
    )?);
    let invalid = std::path::Path::new("bad\0path");
    let error = super::super::chain_database_file_exists(invalid)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("无法检查链数据库文件"), "{error}");
    Ok(())
}

#[test]
fn a_replay_path_entry_is_classified_without_folding_inspection_failures() -> Result<()> {
    let path = std::path::Path::new("/workspace/nodes/example");
    let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "not found");
    assert_eq!(
        super::super::classify_path_entry(path, Err(missing))?,
        super::super::PathEntryState::Missing
    );
    let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access denied");
    let error = super::super::classify_path_entry(path, Err(denied))
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("无法检查路径"), "{error}");
    assert!(error.contains("access denied"), "{error}");
    let directory = tempfile::tempdir()?;
    let metadata = std::fs::symlink_metadata(directory.path())?;
    assert_eq!(
        super::super::classify_path_entry(directory.path(), Ok(metadata))?,
        super::super::PathEntryState::Directory
    );
    let file = directory.path().join("data");
    std::fs::write(&file, b"x")?;
    let metadata = std::fs::symlink_metadata(&file)?;
    assert_eq!(
        super::super::classify_path_entry(&file, Ok(metadata))?,
        super::super::PathEntryState::File
    );
    let absent = directory.path().join("absent");
    assert_eq!(
        super::super::path_entry_state(&absent)?,
        super::super::PathEntryState::Missing
    );
    Ok(())
}
