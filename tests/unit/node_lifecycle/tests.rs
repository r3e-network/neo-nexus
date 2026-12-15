use std::path::{Path, PathBuf};

use super::*;
use crate::{
    launch::LaunchPlanner,
    repository::Repository,
    supervisor::{log_path_for, ProcessSupervisor},
    types::{Network, NewNode, NodeType, StorageEngine},
};

fn workspace() -> (tempfile::TempDir, Repository) {
    let directory = tempfile::tempdir().expect("temporary workspace");
    let repository = Repository::open(directory.path().join("workspace.db")).expect("workspace");
    (directory, repository)
}

fn node(repository: &Repository, name: &str, binary_path: PathBuf) -> NodeConfig {
    repository
        .create_node(NewNode {
            name: name.to_string(),
            node_type: NodeType::NeoGo,
            network: Network::Testnet,
            binary_path,
            args: Vec::new(),
            runtime_version: "integration".to_string(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port: 30332,
            p2p_port: 30333,
            ws_port: None,
        })
        .expect("node")
}

fn launch_paths(root: &Path, node: &NodeConfig) -> (PathBuf, PathBuf, PathBuf) {
    let work_dir =
        crate::types::node_workspace_path(root.join("nodes"), &node.id).expect("work dir");
    let config = ConfigExporter::managed_target_path(&work_dir, node);
    let log = log_path_for(root.join("logs"), node);
    (work_dir, config, log)
}

fn launch(
    repository: &Repository,
    supervisor: &mut ProcessSupervisor,
    root: &Path,
    node: &NodeConfig,
) -> NodeLaunchOutcome {
    let (work_dir, config_path, log_path) = launch_paths(root, node);
    let plan = LaunchPlanner::plan(node, &config_path, &work_dir);
    execute_node_launch(
        repository,
        supervisor,
        NodeLaunchRequest {
            signer_registry: None,
            node,
            plan: &plan,
            log_path,
            action: LaunchAction::Start,
            managed_config: Some(ManagedConfig {
                path: &config_path,
                plugins: &[],
            }),
        },
    )
}

fn failure_message(outcome: NodeLaunchOutcome) -> String {
    match outcome {
        NodeLaunchOutcome::Failed { message } => message,
        NodeLaunchOutcome::Started { pid, .. } => format!("unexpectedly started pid {pid}"),
    }
}

fn stored_status(repository: &Repository, node_id: &str) -> NodeStatus {
    repository
        .list_nodes()
        .expect("nodes")
        .into_iter()
        .find(|node| node.id == node_id)
        .expect("stored node")
        .status
}

fn refuse_status_writes(database: &Path, status: &str, message: &str) {
    let db = rusqlite::Connection::open(database).expect("database");
    db.execute_batch(&format!(
        "CREATE TRIGGER refuse_status BEFORE UPDATE OF status ON nodes \
         WHEN NEW.status = '{status}' \
         BEGIN SELECT RAISE(ABORT, '{message}'); END;"
    ))
    .expect("trigger");
}

#[test]
fn a_failed_start_whose_error_status_cannot_be_written_says_the_row_still_looks_starting() {
    let (dir, repository) = workspace();
    let node = node(
        &repository,
        "uninstalled",
        dir.path().join("not-installed").join("neo-go"),
    );
    refuse_status_writes(
        &dir.path().join("workspace.db"),
        "error",
        "status write blocked",
    );
    let mut supervisor = ProcessSupervisor::default();
    let message = failure_message(launch(&repository, &mut supervisor, dir.path(), &node));

    assert!(
        message.contains("could not record the failed start"),
        "the failure does not say the status write failed: {message}"
    );
    assert!(
        message.contains("status write blocked"),
        "the failure does not name the write error: {message}"
    );
    assert_eq!(stored_status(&repository, &node.id), NodeStatus::Starting);
}

#[test]
fn a_runtime_that_dies_on_startup_and_cannot_be_marked_error_says_the_row_still_looks_starting() {
    let (dir, repository) = workspace();
    let node = node(
        &repository,
        "crashing",
        crate::stub_runtime::crashing_runtime_binary(),
    );
    refuse_status_writes(
        &dir.path().join("workspace.db"),
        "error",
        "status write blocked",
    );
    let mut supervisor = ProcessSupervisor::default();
    let message = failure_message(launch(&repository, &mut supervisor, dir.path(), &node));

    assert!(
        message.contains("exited during startup"),
        "the runtime reason is missing: {message}"
    );
    assert!(
        message.contains("could not record that the failed start is over"),
        "the failure does not say the status write failed: {message}"
    );
    assert!(
        message.contains("status write blocked"),
        "the failure does not name the write error: {message}"
    );
    assert_eq!(stored_status(&repository, &node.id), NodeStatus::Starting);
}

#[test]
fn a_launch_abandoned_before_spawning_whose_status_cannot_be_restored_says_the_row_is_still_starting(
) {
    let (dir, repository) = workspace();
    let node = node(
        &repository,
        "blocked-config",
        crate::stub_runtime::stub_runtime_binary(),
    );
    let (_work_dir, config_path, _log_path) = launch_paths(dir.path(), &node);
    std::fs::create_dir_all(&config_path).expect("directory where the config belongs");
    refuse_status_writes(
        &dir.path().join("workspace.db"),
        "stopped",
        "restore write blocked",
    );
    let mut supervisor = ProcessSupervisor::default();
    let message = failure_message(launch(&repository, &mut supervisor, dir.path(), &node));

    assert!(
        message.contains("could not restore the previous status"),
        "the failure does not say the claim was not released: {message}"
    );
    assert!(
        message.contains("restore write blocked"),
        "the failure does not name the write error: {message}"
    );
    assert_eq!(stored_status(&repository, &node.id), NodeStatus::Starting);
}
