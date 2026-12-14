use super::*;

#[test]
fn reads_actual_view_change_messages_and_resets_on_next_block() {
    let mut snapshot = LogSnapshot {
        exists: true,
        path: Default::default(),
        bytes: 0,
        truncated: true,
        first_line_number: None,
        lines: vec![
            "INFO\tinitializing dbft\t{\"height\":31,\"view\":0,\"index\":2,\"role\":\"Backup\"}"
                .into(),
            "INFO\tskip change view\t{\"nc\":0,\"nf\":2}".into(),
            "INFO\tchanging dbft view\t{\"height\":31,\"view\":1,\"index\":2,\"role\":\"Backup\"}"
                .into(),
            "INFO\tchanging dbft view\t{\"height\":31,\"view\":2,\"index\":2,\"role\":\"Primary\"}"
                .into(),
        ],
    };
    let row = latest(&snapshot).unwrap();
    assert_eq!(
        (row.height, row.view, row.role, row.skipped_view_changes),
        (31, 2, "Primary", 1)
    );
    assert!(row.struggling());
    snapshot.lines.push(
        "INFO\tinitializing dbft\t{\"height\":32,\"view\":0,\"index\":2,\"role\":\"Backup\"}"
            .into(),
    );
    let row = latest(&snapshot).unwrap();
    assert_eq!(row.skipped_view_changes, 0);
    assert!(!row.struggling());
}
#[test]
fn reports_local_dbft_progress_and_clears_stale_rounds() {
    let mut snapshot = LogSnapshot {
        exists: true,
        path: Default::default(),
        bytes: 0,
        truncated: true,
        first_line_number: None,
        lines: vec![
            "INFO\tsending Commit\t{\"height\":34,\"view\":0}".into(),
            "INFO\tapproving block\t{\"height\":34}".into(),
            "INFO\tinitializing dbft\t{\"height\":35,\"view\":0,\"index\":3,\"role\":\"Primary\"}"
                .into(),
            "INFO\tskip change view\t{\"nc\":0,\"nf\":2}".into(),
        ],
    };
    let first = latest(&snapshot).unwrap();
    assert_eq!(first.last_approved, Some(34));
    assert_eq!(first.last_commit_sent, Some(34));
    assert!(!first.struggling());
    snapshot.lines.push("INFO\tskip change view\t{}".into());
    assert!(latest(&snapshot).unwrap().struggling());
    snapshot.lines.push("INFO\tinitializing dbft\t{\"height\":36,\"view\":0,\"index\":3,\"role\":\"untrusted text\"}".into());
    let resumed = latest(&snapshot).unwrap();
    assert!(!resumed.struggling());
    assert!(!resumed.summary().contains("untrusted"));
    snapshot
        .lines
        .push("INFO\tstarting consensus service".into());
    assert!(latest(&snapshot).is_none());
    snapshot.lines.push(
        "INFO\tinitializing dbft\t{\"height\":38,\"view\":0,\"index\":-1,\"role\":\"WatchOnly\"}"
            .into(),
    );
    let round = latest(&snapshot).unwrap();
    assert!(round.watch_only() && round.struggling());
    snapshot.lines.push("== NeoNexus launch 4123 ==".into());
    assert!(latest(&snapshot).is_none());
    snapshot.lines.push(
        "INFO\tinitializing dbft\t{\"height\":39,\"view\":0,\"index\":1,\"role\":\"Backup\"}"
            .into(),
    );
    assert!(!latest(&snapshot).unwrap().struggling());
    snapshot.lines.push("== NeoNexus stop 4124 ==".into());
    assert!(latest(&snapshot).is_none());
}
