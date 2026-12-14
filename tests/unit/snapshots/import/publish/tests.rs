use super::*;

fn staged_file(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
}

/// What an apply does before it publishes: unpack the cached archive into a
/// fresh staging directory.
fn stage_snapshot(staging: &Path) {
    fs::create_dir_all(staging).unwrap();
    staged_file(&staging.join("A/one"), "one");
    staged_file(&staging.join("A/two"), "two");
    staged_file(&staging.join("b"), "from the snapshot");
}

/// A publish that stops halfway used to leave the entries it had already
/// moved inside the node's chain data directory, where nothing removed them
/// and where they made the next attempt fail with "already exists".
#[test]
fn a_publish_that_fails_halfway_leaves_the_data_directory_as_it_was() {
    let temp = tempfile::tempdir().unwrap();
    let staging = temp.path().join("staging");
    let import_dir = temp.path().join("data");
    fs::create_dir_all(&import_dir).unwrap();
    stage_snapshot(&staging);
    // A file of the node's own is in the way. Preflight would refuse the whole
    // publish before anything moved, so drive the publisher itself to reach
    // the point where part of the tree is already in place.
    fs::write(import_dir.join("b"), "the node's own").unwrap();

    let error = publish_entries_with_rollback(&staging, &staging, &import_dir).unwrap_err();
    let rendered = format!("{error:#}");

    assert!(
        rendered.contains("already exists"),
        "unexpected error: {rendered}"
    );
    assert!(
        rendered.contains("nothing was left in"),
        "unexpected error: {rendered}"
    );
    assert!(
        !import_dir.join("A").exists(),
        "the directories this publish created must be gone"
    );
    assert_eq!(
        fs::read_to_string(import_dir.join("b")).unwrap(),
        "the node's own"
    );

    // A rollback takes the moved entries away with it, so the next attempt
    // unpacks the archive again — and this time nothing is in the way.
    fs::remove_file(import_dir.join("b")).unwrap();
    stage_snapshot(&staging);
    publish_entries_with_rollback(&staging, &staging, &import_dir).unwrap();
    assert_eq!(fs::read_to_string(import_dir.join("A/one")).unwrap(), "one");
    assert_eq!(fs::read_to_string(import_dir.join("A/two")).unwrap(), "two");
    assert_eq!(
        fs::read_to_string(import_dir.join("b")).unwrap(),
        "from the snapshot"
    );
}

/// When the rollback itself cannot finish, the operator has to be told what is
/// still in the data directory — silence would read as "nothing was left".
#[test]
fn a_rollback_that_cannot_remove_everything_names_what_is_left() {
    let temp = tempfile::tempdir().unwrap();
    let import_dir = temp.path().join("data");
    fs::create_dir_all(import_dir.join("chain")).unwrap();
    fs::write(
        import_dir.join("chain/CURRENT"),
        "written by something else",
    )
    .unwrap();

    let mut journal = PublishJournal::default();
    journal.record_directories(vec![import_dir.join("chain")]);

    let rendered = format!(
        "{:#}",
        journal.rollback(anyhow::anyhow!("the publish failed"), &import_dir)
    );

    assert!(
        rendered.contains("could not remove everything"),
        "unexpected error: {rendered}"
    );
    assert!(rendered.contains("chain"), "unexpected error: {rendered}");
    assert!(
        rendered.contains("the publish failed"),
        "the cause must survive: {rendered}"
    );
}

#[test]
fn a_rollback_ignores_what_is_already_gone() {
    let temp = tempfile::tempdir().unwrap();
    let import_dir = temp.path().join("data");
    fs::create_dir_all(&import_dir).unwrap();

    let mut journal = PublishJournal::default();
    journal.record_file(import_dir.join("never-made-it"));

    let rendered = format!(
        "{:#}",
        journal.rollback(anyhow::anyhow!("the publish failed"), &import_dir)
    );

    assert!(
        rendered.contains("nothing was left in"),
        "unexpected error: {rendered}"
    );
}
