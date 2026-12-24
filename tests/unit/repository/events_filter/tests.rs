use std::path::PathBuf;

use crate::{
    events::{EventKind, EventSeverity, NewRuntimeEvent, RuntimeEventFilter},
    repository::Repository,
    types::{Network, NewNode, NodeType, StorageEngine},
};

fn workspace() -> (tempfile::TempDir, Repository) {
    let dir = tempfile::tempdir().unwrap();
    let repository = Repository::open(dir.path().join("n.db")).unwrap();
    (dir, repository)
}

fn node(repository: &Repository, name: &str, rpc_port: u16) -> (String, String) {
    let node = repository
        .create_node(NewNode {
            name: name.to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: PathBuf::from("/opt/neo/neo-go"),
            args: Vec::new(),
            runtime_version: "0.122".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port,
            p2p_port: rpc_port + 1,
            ws_port: None,
        })
        .unwrap();
    (node.id, node.name)
}

fn record(repository: &Repository, node: Option<(&str, &str)>, kind: EventKind, message: &str) {
    repository
        .record_event(NewRuntimeEvent {
            node_id: node.map(|(id, _)| id.to_string()),
            node_name: node.map(|(_, name)| name.to_string()),
            kind,
            severity: EventSeverity::Info,
            message: message.to_string(),
        })
        .unwrap();
}

/// The journal holds 93 kinds and the page offered no way to pick one, so
/// "show me every watchdog decision" meant guessing a substring that happened
/// to appear in the message text.
#[test]
fn the_journal_can_be_narrowed_to_one_kind() {
    let (_dir, repository) = workspace();
    let (id, name) = node(&repository, "rpc-1", 30332);
    record(
        &repository,
        Some((&id, &name)),
        EventKind::NodeStarted,
        "up",
    );
    record(
        &repository,
        Some((&id, &name)),
        EventKind::WatchdogExhausted,
        "gave up",
    );
    record(
        &repository,
        Some((&id, &name)),
        EventKind::NodeStopped,
        "down",
    );

    let filter = RuntimeEventFilter::of_kind(EventKind::WatchdogExhausted, 50);
    assert_eq!(repository.count_events(&filter).unwrap(), 1);
    let found = repository.list_events(filter).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].kind, EventKind::WatchdogExhausted);
}

/// Every other per-node surface accepts a node scope; the journal did not, so
/// the node page's "view the journal" link dumped the whole workspace and left
/// the operator to find their node in it.
#[test]
fn the_journal_can_be_narrowed_to_one_node() {
    let (_dir, repository) = workspace();
    let (mine, my_name) = node(&repository, "mine", 30332);
    let (theirs, their_name) = node(&repository, "theirs", 30432);
    record(
        &repository,
        Some((&mine, &my_name)),
        EventKind::NodeStarted,
        "up",
    );
    record(
        &repository,
        Some((&theirs, &their_name)),
        EventKind::NodeStarted,
        "up",
    );
    record(
        &repository,
        None,
        EventKind::BackupExported,
        "workspace-wide",
    );

    let filter = RuntimeEventFilter::new(None, "", 50).for_node(&mine);
    let found = repository.list_events(filter).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].node_id.as_deref(), Some(mine.as_str()));
}

/// An empty node scope is not a node. Treating one as a filter would return
/// nothing and read to an operator as "this node has no history".
#[test]
fn an_empty_node_scope_matches_everything_rather_than_nothing() {
    let (_dir, repository) = workspace();
    let (id, name) = node(&repository, "rpc-1", 30332);
    record(
        &repository,
        Some((&id, &name)),
        EventKind::NodeStarted,
        "up",
    );
    record(
        &repository,
        None,
        EventKind::BackupExported,
        "workspace-wide",
    );

    let filter = RuntimeEventFilter::new(None, "", 50).for_node("   ");
    assert_eq!(repository.list_events(filter).unwrap().len(), 2);
}

#[test]
fn journal_workspace_scope_keeps_literal_search_and_disjoint_node_counts() {
    let (_dir, repo) = workspace();
    let (id, name) = node(&repo, "sample", 30332);
    let kind = EventKind::BackupExported;
    record(&repo, None, kind, "workspace TEST_%");
    record(&repo, None, kind, "workspace test-ab");
    record(&repo, Some((&id, &name)), kind, "node test_%");
    let all = RuntimeEventFilter::new(None, "   ", 1).for_node("  ");
    assert_eq!(repo.count_events(&all).unwrap(), 3);
    assert_eq!(repo.list_events(all).unwrap().len(), 1);
    let workspace = RuntimeEventFilter::new(None, "", 10).workspace_level_only();
    assert_eq!(repo.count_events(&workspace).unwrap(), 2);
    assert_eq!(repo.list_events(workspace).unwrap().len(), 2);
    let scoped = RuntimeEventFilter::new(Some(EventSeverity::Info), "test_%", 10)
        .of(Some(kind))
        .workspace_level_only();
    assert_eq!(repo.count_events(&scoped).unwrap(), 1);
    assert_eq!(
        repo.list_events(scoped.clone()).unwrap()[0].message,
        "workspace TEST_%"
    );
    let disjoint = scoped.for_node(id);
    assert_eq!(repo.count_events(&disjoint).unwrap(), 0);
    assert!(repo.list_events(disjoint).unwrap().is_empty());
}

/// The scopes compose, and the count agrees with the rows — a page that shows
/// "3 matching" above one row has lost the operator's trust in both numbers.
#[test]
fn the_scopes_compose_and_the_count_matches_the_rows() {
    let (_dir, repository) = workspace();
    let (mine, my_name) = node(&repository, "mine", 30332);
    let (theirs, their_name) = node(&repository, "theirs", 30432);
    record(
        &repository,
        Some((&mine, &my_name)),
        EventKind::NodeStarted,
        "up",
    );
    record(
        &repository,
        Some((&mine, &my_name)),
        EventKind::NodeStopped,
        "down",
    );
    record(
        &repository,
        Some((&theirs, &their_name)),
        EventKind::NodeStarted,
        "up",
    );

    let filter = RuntimeEventFilter::of_kind(EventKind::NodeStarted, 50).for_node(&mine);
    assert_eq!(repository.count_events(&filter).unwrap(), 1);
    assert_eq!(repository.list_events(filter).unwrap().len(), 1);
}

/// The agent action budgets count one kind after a cutoff through SQLite
/// instead of pulling two thousand rows per kind into memory.
#[test]
fn kind_counts_since_respect_kind_node_and_cutoff() {
    let (dir, repository) = workspace();
    let (mine, my_name) = node(&repository, "mine", 30332);
    let (theirs, their_name) = node(&repository, "theirs", 30432);
    record(
        &repository,
        Some((&mine, &my_name)),
        EventKind::NodeStarted,
        "up",
    );
    record(
        &repository,
        Some((&theirs, &their_name)),
        EventKind::NodeStarted,
        "up",
    );
    record(
        &repository,
        None,
        EventKind::BackupExported,
        "workspace-wide",
    );
    let db = rusqlite::Connection::open(dir.path().join("n.db")).unwrap();
    db.execute(
        "UPDATE runtime_events SET occurred_at_unix = 1000 WHERE node_id = ?1",
        rusqlite::params![mine],
    )
    .unwrap();
    db.execute(
        "UPDATE runtime_events SET occurred_at_unix = 2000 WHERE node_id = ?1",
        rusqlite::params![theirs],
    )
    .unwrap();
    db.execute(
        "UPDATE runtime_events SET occurred_at_unix = 500 WHERE node_id IS NULL",
        [],
    )
    .unwrap();

    assert_eq!(
        repository
            .count_events_since(EventKind::NodeStarted, Some(&mine), 999)
            .unwrap(),
        1
    );
    assert_eq!(
        repository
            .count_events_since(EventKind::NodeStarted, Some(&mine), 1000)
            .unwrap(),
        0,
        "the cutoff is exclusive like the in-memory filter it replaces"
    );
    assert_eq!(
        repository
            .count_events_since(EventKind::NodeStarted, Some(&theirs), 1500)
            .unwrap(),
        1
    );
    assert_eq!(
        repository
            .count_events_since(EventKind::NodeStarted, None, 1500)
            .unwrap(),
        1,
        "the workspace-wide count included the other node's older event"
    );
    assert_eq!(
        repository
            .count_events_since(EventKind::NodeStopped, Some(&mine), 0)
            .unwrap(),
        0
    );
    assert_eq!(
        repository
            .count_events_since(EventKind::BackupExported, None, 400)
            .unwrap(),
        1
    );
}

#[test]
fn monitoring_reads_one_warning_per_requested_kind_in_order() {
    let (dir, repo) = workspace();
    let warning = EventKind::NodeHistoryUnreadable;
    let other = EventKind::NodeHealthUnreadable;
    for (kind, severity, message, time) in [
        (warning, EventSeverity::Warning, "first", 6),
        (warning, EventSeverity::Warning, "second", 6),
        (warning, EventSeverity::Warning, "older", 4),
        (warning, EventSeverity::Info, "recovered", 7),
        (other, EventSeverity::Warning, "unrelated", 8),
    ] {
        repo.record_event_at(
            NewRuntimeEvent {
                node_id: None,
                node_name: None,
                kind,
                severity,
                message: message.to_owned(),
            },
            time,
        )
        .unwrap();
    }
    let kinds = [other, EventKind::NodeRolesUnreadable, warning];
    let latest = repo.latest_event_warnings(kinds.into_iter()).unwrap();
    assert_eq!(latest.len(), kinds.len());
    assert_eq!(latest[0].as_ref().unwrap().message, "unrelated");
    assert!(latest[1].is_none());
    assert_eq!(latest[2].as_ref().unwrap().message, "second");
    for (kind, event) in kinds.into_iter().zip(latest) {
        let filter = RuntimeEventFilter::of_kind(kind, 1).at_severity(EventSeverity::Warning);
        let baseline = repo.list_events(filter).unwrap();
        assert_eq!(event.map(|x| x.id), baseline.first().map(|x| x.id));
    }
    let db = rusqlite::Connection::open(dir.path().join("n.db")).unwrap();
    db.execute("ALTER TABLE runtime_events RENAME TO unavailable", [])
        .unwrap();
    assert!(repo.latest_event_warnings(kinds.into_iter()).is_err());
}

#[test]
fn action_budget_counts_all_four_kinds_in_one_window_and_fails_closed() {
    let (dir, repo) = workspace();
    let db = rusqlite::Connection::open(dir.path().join("n.db")).unwrap();
    let kinds = [
        EventKind::NodeStarted,
        EventKind::NodeStopped,
        EventKind::NodeRestarted,
        EventKind::NodeStartFailed,
    ];
    let (id, _) = node(&repo, "mine", 30332);
    let (other, _) = node(&repo, "other", 30432);
    for kind in kinds {
        db.execute(
            "INSERT INTO runtime_events(occurred_at_unix,node_id,kind,severity,message)
             VALUES (100,?1,?3,'info','old'),(101,?1,?3,'info','new'),(101,?2,?3,'info','other')",
            rusqlite::params![id, other, kind.label()],
        )
        .unwrap();
    }
    record(&repo, None, EventKind::BackupExported, "other kind");
    let workspace = crate::core::workspace_queries::WorkspaceQueries::new(repo);
    let budget = |node| workspace.count_event_kinds_since(&kinds, node, 100);
    let padded = format!(" {id} ");
    assert_eq!(budget(Some(&padded)).unwrap(), 4);
    assert_eq!(budget(None).unwrap(), 8);
    assert_eq!(budget(Some("  ")).unwrap(), 8);
    assert_eq!(
        workspace
            .count_event_kinds_since(&kinds, Some(&id), 101)
            .unwrap(),
        0
    );
    assert_eq!(
        workspace
            .count_event_kinds_since(&[], Some(&id), 0)
            .unwrap(),
        0
    );
    db.execute("ALTER TABLE runtime_events RENAME TO unavailable", [])
        .unwrap();
    assert!(budget(Some(&id)).is_err());
    db.execute("ALTER TABLE unavailable RENAME TO runtime_events", [])
        .unwrap();
    assert_eq!(budget(Some(&id)).unwrap(), 4);
}

/// The monitor tile used to read the newest two hundred exhausted entries, so
/// a busy journal could push an older node out, and a later start or stop
/// never cleared the old marker.
#[test]
fn watchdog_exhaustion_is_cleared_by_later_lifecycle_events_and_idle_nodes_drop_out() {
    let (_dir, repository) = workspace();
    let (id, name) = node(&repository, "crash-loop", 30332);
    let queries = crate::core::workspace_queries::WorkspaceQueries::new(repository.clone());
    repository
        .update_node_status(&id, crate::types::NodeStatus::Error, None)
        .unwrap();
    record(
        &repository,
        Some((&id, &name)),
        EventKind::WatchdogExhausted,
        "exhausted",
    );
    assert_eq!(queries.nodes_the_watchdog_gave_up_on().unwrap().len(), 1);

    record(
        &repository,
        Some((&id, &name)),
        EventKind::NodeStarted,
        "operator started it",
    );
    assert!(
        queries.nodes_the_watchdog_gave_up_on().unwrap().is_empty(),
        "an old exhaustion marker survived the start that settled it"
    );

    record(
        &repository,
        Some((&id, &name)),
        EventKind::WatchdogExhausted,
        "exhausted again",
    );
    assert_eq!(queries.nodes_the_watchdog_gave_up_on().unwrap().len(), 1);
    repository
        .update_node_status(&id, crate::types::NodeStatus::Stopped, None)
        .unwrap();
    assert!(
        queries.nodes_the_watchdog_gave_up_on().unwrap().is_empty(),
        "a manually stopped node is not waiting for retries"
    );
    repository
        .update_node_status(&id, crate::types::NodeStatus::Error, None)
        .unwrap();
    assert_eq!(queries.nodes_the_watchdog_gave_up_on().unwrap().len(), 1);
    record(
        &repository,
        Some((&id, &name)),
        EventKind::NodeStopped,
        "stopped",
    );
    assert!(queries.nodes_the_watchdog_gave_up_on().unwrap().is_empty());
}
