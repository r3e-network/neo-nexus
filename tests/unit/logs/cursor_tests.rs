//! Tests for log cursor management.

use std::path::PathBuf;

use crate::{
    logs::cursor::{CursorStore, FileIdentity, LogCursor},
    types::{Network, NodeConfig, NodeStatus, NodeType, StorageEngine},
};

fn create_test_node(id: &str, name: &str) -> NodeConfig {
    NodeConfig {
        id: id.to_string(),
        name: name.to_string(),
        node_type: NodeType::NeoCli,
        network: Network::Testnet,
        binary_path: PathBuf::from("neo-cli"),
        args: Vec::new(),
        runtime_version: "test".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    }
}

#[test]
fn test_cursor_new() {
    let file_id = FileIdentity::new(1, 12345, 1024);
    let cursor = LogCursor::new("node-1", file_id);

    assert_eq!(cursor.node_id, "node-1");
    assert_eq!(cursor.file_identity.generation, 1);
    assert_eq!(cursor.byte_offset, 0);
}

#[test]
fn test_cursor_advance() {
    let mut cursor = LogCursor::new("node-1", FileIdentity::default());
    cursor.advance(1024);

    assert_eq!(cursor.byte_offset, 1024);
}

#[test]
fn test_cursor_reset_on_rotation() {
    let mut cursor = LogCursor::new("node-1", FileIdentity::new(1, 100, 2048));

    let new_identity = FileIdentity::new(2, 100, 0); // Generation incremented
    cursor.reset(new_identity);

    assert_eq!(cursor.file_identity.generation, 2);
    assert_eq!(cursor.byte_offset, 0);
}

#[test]
fn test_cursor_is_stale() {
    let cursor = LogCursor::new("node-1", FileIdentity::default());

    assert!(!cursor.is_stale(60)); // Should not be stale within 60 seconds

    // Simulate old timestamp
    let stale_cursor = LogCursor {
        updated_at: 0, // Very old
        ..cursor.clone()
    };

    assert!(stale_cursor.is_stale(60));
}

#[test]
fn test_cursor_store_get_or_create() {
    let mut store = CursorStore::new();
    let node = create_test_node("node-1", "Test Node");

    let cursor = store.get_or_create(&node);
    assert_eq!(cursor.node_id, "node-1");
}

#[test]
fn test_cursor_store_budget_enforcement() {
    let store = CursorStore::new();

    // Can accept within budget
    assert!(store.can_accept(1024, 10));
    assert!(store.can_accept(4 * 1024 * 1024, 8192)); // Max budget

    // Cannot exceed budget
    assert!(!store.can_accept(4 * 1024 * 1024 + 1, 8192));
    assert!(!store.can_accept(4 * 1024 * 1024, 8193));
}

#[test]
fn test_cursor_store_acquire_release_budget() {
    let mut store = CursorStore::new();

    let (allowed_bytes, allowed_lines) = store.acquire_budget(1024, 10);
    assert_eq!(allowed_bytes, 1024);
    assert_eq!(allowed_lines, 10);
    assert_eq!(store.pending_bytes, 1024);
    assert_eq!(store.pending_lines, 10);

    store.release_budget(1024, 10);
    assert_eq!(store.pending_bytes, 0);
    assert_eq!(store.pending_lines, 0);
}

#[test]
fn test_cursor_store_round_robin() {
    let mut store = CursorStore::new();

    let node1 = create_test_node("node-1", "Node 1");
    let node2 = create_test_node("node-2", "Node 2");
    let node3 = create_test_node("node-3", "Node 3");

    store.get_or_create(&node1);
    store.get_or_create(&node2);
    store.get_or_create(&node3);

    // Queue should contain all nodes in insertion order
    let ids: Vec<_> = store.round_robin_queue.iter().collect();
    assert_eq!(ids.len(), 3);
    assert_eq!(ids[0], "node-1");
    assert_eq!(ids[1], "node-2");
    assert_eq!(ids[2], "node-3");
}

#[test]
fn test_file_identity_rotation_detection() {
    let file_id = FileIdentity::new(1, 100, 2048);
    let rotated = file_id.rotate();

    assert_eq!(rotated.generation, 2);
    assert_eq!(rotated.device_id, 100);
    assert_eq!(rotated.file_size, 0);
}

#[cfg(windows)]
#[test]
fn a_replacement_windows_file_is_not_an_append_at_the_same_path() {
    use std::os::windows::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("same.log");
    std::fs::write(&path, [0; 79]).unwrap();
    let first = std::fs::metadata(&path).unwrap();
    let initial = super::file_identity(&path, &first);
    let node = create_test_node("node-1", "node");
    let mut store = CursorStore::new();
    store.get_or_create(&node).reset(initial);
    use std::io::Write;
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    let appended = super::file_identity(&path, &std::fs::metadata(&path).unwrap());
    assert!(store.detect_file_change(&node.id, Some(appended)).is_none());
    std::thread::sleep(std::time::Duration::from_millis(30));
    for length in [79, 100] {
        let other = dir.path().join(format!("replacement-{length}.log"));
        std::fs::write(&other, vec![1; length]).unwrap();
        let replacement = std::fs::metadata(&other).unwrap();
        assert_ne!(replacement.creation_time(), first.creation_time());
        let changed = super::file_identity(&path, &replacement);
        store.get_or_create(&node).reset(initial);
        assert!(store.detect_file_change(&node.id, Some(changed)).is_some());
    }
}

#[test]
fn test_cursor_store_does_not_duplicate_round_robin_entries() {
    let mut store = CursorStore::new();
    let node1 = create_test_node("node-1", "Node 1");
    for _ in 0..10 {
        store.get_or_create(&node1);
    }
    assert_eq!(store.round_robin_queue.len(), 1);
}

#[test]
fn a_successful_inventory_releases_only_removed_cursors_and_queue_entries() {
    let mut store = CursorStore::new();
    for id in ["one", "two", "three"] {
        let cursor = store.get_or_create(&create_test_node(id, id));
        cursor.advance(42);
        cursor.updated_at = 0;
    }
    store.retain(&std::collections::HashSet::from(["one", "three"]));
    assert_eq!(store.get_cursor("one").unwrap().byte_offset, 42);
    assert!(store.get_cursor("two").is_none());
    assert_eq!(store.round_robin_queue, ["one", "three"]);
    store.retain(&std::collections::HashSet::new());
    assert!(store.cursors.is_empty());
    assert!(store.round_robin_queue.is_empty());
}

#[test]
fn test_cursor_store_preserves_other_nodes_across_30s_ticks() {
    let mut store = CursorStore::new();
    let node1 = create_test_node("node-1", "Node 1");
    let node2 = create_test_node("node-2", "Node 2");

    let old_time = super::unix_timestamp().saturating_sub(35);
    store.get_or_create(&node1);
    store.get_or_create(&node2);
    store.get_cursor_mut("node-2").unwrap().updated_at = old_time;

    let (bytes, lines) = store.acquire_budget(128, 2);
    store.release_budget(bytes, lines);

    assert!(
        store.get_cursor("node-2").is_some(),
        "sibling node cursor from 35s ago must survive release_budget"
    );
}

#[test]
fn a_line_allowance_is_bounded_by_the_global_line_budget() {
    let mut store = CursorStore::new();

    let (_bytes, lines) = store.acquire_budget(0, usize::MAX);
    assert_eq!(lines, super::GLOBAL_LINE_LIMIT);
    assert_eq!(store.pending_lines, super::GLOBAL_LINE_LIMIT);

    // The budget is spent, so the next caller gets nothing rather than a
    // share of a cap that was never a line count.
    let (_bytes, lines) = store.acquire_budget(0, 10);
    assert_eq!(lines, 0);
}
/// A log that cannot be read is not a log that did not change. The cursor used
/// to keep a position inside a file that was gone, so the file that replaced
/// it was read from the middle - past its beginning, and possibly in the
/// middle of a line - and the fatal errors in what it skipped were never seen.
#[test]
fn a_log_that_cannot_be_read_releases_the_cursor_instead_of_claiming_no_change() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("node-1.log");
    std::fs::write(&path, b"first line\n").unwrap();

    let node = create_test_node("node-1", "Node 1");
    let mut store = CursorStore::new();
    let identity = super::file_identity(&path, &std::fs::metadata(&path).unwrap());
    let cursor = store.get_or_create(&node);
    cursor.reset(identity);
    cursor.advance(11);
    assert_eq!(store.get_cursor("node-1").unwrap().byte_offset, 11);

    std::fs::remove_file(&path).unwrap();

    let changed = store.detect_file_change(
        "node-1",
        std::fs::metadata(&path)
            .ok()
            .map(|metadata| super::file_identity(&path, &metadata)),
    );
    assert!(
        changed.is_some(),
        "a log that disappeared must be reported as a change, not as no change"
    );
    assert_eq!(
        store.get_cursor("node-1").unwrap().byte_offset,
        0,
        "the cursor must not keep a position inside a file that is gone"
    );
}
