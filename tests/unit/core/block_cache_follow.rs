use super::*;
use crate::types::{Network, NewNode, NodeStatus, NodeType, StorageEngine};

/// A result describing a source set the workspace no longer has is dropped —
/// but dropping it silently left the last journal entry claiming the cache was
/// healthy at a height nobody had checked since. The operator has to be told
/// that this round was discarded.
#[test]
fn a_result_for_a_changed_source_set_is_journalled_as_not_adopted() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let mut node = repo.create_node(NewNode {
        name: "source".into(),
        network: Network::Testnet,
        node_type: NodeType::NeoGo,
        binary_path: "/opt/neo-go".into(),
        args: vec![],
        runtime_version: "test".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 21332,
        p2p_port: 21333,
        ws_port: None,
    })?;
    node.status = NodeStatus::Running;
    let magic = crate::config::network_magic(Network::Testnet);
    let policy = Follow {
        magic,
        node_id: node.id.clone(),
        max_mib: 16,
    };
    let progress = Progress {
        tip: Tip {
            magic,
            genesis: format!("0x{:064x}", 0),
            height: 7,
            hash: format!("0x{:064x}", 7),
            bytes: 1,
            transactions: 0,
        },
        source_height: 7,
        appended: 1,
        paired_blocks: 0,
        witness_height: None,
        remaining: 0,
    };
    // The worker finished against a policy this workspace no longer lists.
    let worker = std::thread::spawn(move || (policy, Ok(progress)));
    let mut monitor = Monitor {
        worker: Some(worker),
        prior: HashMap::new(),
        cursor: 0,
    };
    while !monitor.worker.as_ref().is_some_and(|w| w.is_finished()) {
        std::thread::yield_now();
    }
    monitor.tick(&repo, std::slice::from_ref(&node), false, |_, _| {});

    let event = repo
        .list_recent_events(10)?
        .into_iter()
        .find(|e| e.kind == EventKind::BlockCacheHealthChanged)
        .context("the discarded result must be journalled")?;
    assert_eq!(event.severity, EventSeverity::Warning);
    assert!(event.message.contains("未采纳"));
    Ok(())
}
