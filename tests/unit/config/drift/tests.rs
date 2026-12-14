use std::fs;
use tempfile::tempdir;

use super::*;
use crate::types::{Network, NodeConfig, NodeStatus, NodeType, StorageEngine};

fn sample_test_node() -> NodeConfig {
    NodeConfig {
        id: "test-node-01".to_string(),
        name: "test-node-01".to_string(),
        node_type: NodeType::NeoRs,
        network: Network::Testnet,
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: None,
        binary_path: "neo-node".into(),
        args: Vec::new(),
        runtime_version: "0.1.0".to_string(),
        status: NodeStatus::Stopped,
        pid: None,
    }
}

#[test]
fn config_drift_status_labels() {
    assert_eq!(ConfigDriftStatus::InSync.label(), "in-sync");
    assert_eq!(ConfigDriftStatus::Drifted.label(), "drifted");
    assert_eq!(ConfigDriftStatus::Missing.label(), "missing");
    assert!(ConfigDriftStatus::InSync.is_in_sync());
    assert!(!ConfigDriftStatus::Drifted.is_in_sync());
    assert!(!ConfigDriftStatus::Missing.is_in_sync());
}

#[test]
fn in_sync_configuration_is_detected() {
    let temp_dir = tempdir().unwrap();
    let node = sample_test_node();
    let config_path = temp_dir.path().join("config.toml");

    let rendered = ConfigGenerator::render_for_node(&node, &[]).unwrap();
    fs::write(&config_path, &rendered.text).unwrap();

    let report = ConfigDriftDetector::check(&node, &config_path).unwrap();
    assert_eq!(report.status, ConfigDriftStatus::InSync);
    assert_eq!(report.exit_code(), 0);
    assert!(report.differences.is_empty());
    assert_eq!(report.expected_hash, report.actual_hash.as_deref().unwrap());

    let cli_text = report.to_cli_text();
    assert!(cli_text.contains("config-drift: in-sync"));
    assert!(cli_text.contains("differences: none"));
}

#[test]
fn missing_configuration_is_reported() {
    let temp_dir = tempdir().unwrap();
    let node = sample_test_node();
    let config_path = temp_dir.path().join("non_existent_config.toml");

    let report = ConfigDriftDetector::check(&node, &config_path).unwrap();
    assert_eq!(report.status, ConfigDriftStatus::Missing);
    assert_eq!(report.exit_code(), 1);
    assert!(!report.differences.is_empty());
    assert!(report.actual_hash.is_none());

    let cli_text = report.to_cli_text();
    assert!(cli_text.contains("config-drift: missing"));
}

#[test]
fn drifted_configuration_is_detected_with_differences() {
    let temp_dir = tempdir().unwrap();
    let node = sample_test_node();
    let config_path = temp_dir.path().join("config.toml");

    let tampered_text =
        "# Custom manual edits\n[Protocol]\nNetwork = 9999\n[Storage]\nEngine = 'Memory'\n";
    fs::write(&config_path, tampered_text).unwrap();

    let report = ConfigDriftDetector::check(&node, &config_path).unwrap();
    assert_eq!(report.status, ConfigDriftStatus::Drifted);
    assert_eq!(report.exit_code(), 1);
    assert!(!report.differences.is_empty());

    let cli_text = report.to_cli_text();
    assert!(cli_text.contains("config-drift: drifted"));
    assert!(cli_text.contains("content-hash"));
}

#[test]
fn reconciliation_fixes_drift_and_creates_backup() {
    let temp_dir = tempdir().unwrap();
    let node = sample_test_node();
    let config_path = temp_dir.path().join("config.toml");

    let tampered_text = "# Drifted manually\n[Storage]\nEngine = 'Memory'\n";
    fs::write(&config_path, tampered_text).unwrap();

    let reconcile_report = ConfigReconciler::reconcile(&node, &config_path, true).unwrap();
    assert!(reconcile_report.reconciled);
    assert!(reconcile_report.backup_path.is_some());
    assert_eq!(
        reconcile_report.post_check_status,
        ConfigDriftStatus::InSync
    );

    // Verify backup file exists and contains old text
    let backup_file = reconcile_report.backup_path.clone().unwrap();
    assert!(backup_file.exists());
    let backed_up_content = fs::read_to_string(&backup_file).unwrap();
    assert_eq!(backed_up_content, tampered_text);

    // Verify active file now in-sync
    let re_check = ConfigDriftDetector::check(&node, &config_path).unwrap();
    assert_eq!(re_check.status, ConfigDriftStatus::InSync);

    let cli_text = reconcile_report.to_cli_text();
    assert!(cli_text.contains("config-reconciliation: applied"));
    assert!(cli_text.contains("backup-saved-to"));
}

#[test]
fn reconciliation_skips_when_already_in_sync() {
    let temp_dir = tempdir().unwrap();
    let node = sample_test_node();
    let config_path = temp_dir.path().join("config.toml");

    let rendered = ConfigGenerator::render_for_node(&node, &[]).unwrap();
    fs::write(&config_path, &rendered.text).unwrap();

    let reconcile_report = ConfigReconciler::reconcile(&node, &config_path, true).unwrap();
    assert!(!reconcile_report.reconciled);
    assert!(reconcile_report.backup_path.is_none());
    assert_eq!(
        reconcile_report.post_check_status,
        ConfigDriftStatus::InSync
    );

    let cli_text = reconcile_report.to_cli_text();
    assert!(cli_text.contains("config-reconciliation: already-in-sync"));
}

#[test]
fn neo_cli_plugin_sidecar_drift_is_detected_and_reconciled() {
    use crate::catalog::{PluginId, PluginState};

    let temp_dir = tempdir().unwrap();
    let mut node = sample_test_node();
    node.node_type = NodeType::NeoCli;
    node.storage_engine = StorageEngine::LevelDb;
    let config_path = temp_dir.path().join("config.json");
    let plugins = vec![PluginState {
        plugin_id: PluginId::RpcServer,
        enabled: true,
    }];
    let context = GenerationContext::default().with_node_dir(temp_dir.path());
    let rendered =
        ConfigGenerator::render_for_node_with_context(&node, &plugins, None, &context).unwrap();
    fs::write(&config_path, &rendered.text).unwrap();

    // Primary matches, but sidecars are missing -> must report Drifted (sidecar).
    let missing_sidecar_report =
        ConfigDriftDetector::check_with_context(&node, &plugins, &context, &config_path).unwrap();
    assert_eq!(missing_sidecar_report.status, ConfigDriftStatus::Drifted);
    assert!(missing_sidecar_report
        .differences
        .iter()
        .any(|diff| diff.category == "sidecar"));

    let reconciled =
        ConfigReconciler::reconcile_with_context(&node, &plugins, &context, &config_path, true)
            .unwrap();
    assert!(reconciled.reconciled);
    assert_eq!(reconciled.post_check_status, ConfigDriftStatus::InSync);

    let clean_check =
        ConfigDriftDetector::check_with_context(&node, &plugins, &context, &config_path).unwrap();
    assert_eq!(clean_check.status, ConfigDriftStatus::InSync);
    assert!(clean_check.differences.is_empty());
}

#[test]
fn reconciliation_avoids_overwriting_existing_backup_file() {
    let temp_dir = tempdir().unwrap();
    let node = sample_test_node();
    let config_path = temp_dir.path().join("config.toml");

    fs::write(&config_path, "# edit 1\n[Storage]\nEngine = 'Memory'\n").unwrap();
    let first = ConfigReconciler::reconcile(&node, &config_path, true).unwrap();
    let first_backup = first.backup_path.unwrap();
    assert_eq!(
        fs::read_to_string(&first_backup).unwrap(),
        "# edit 1\n[Storage]\nEngine = 'Memory'\n"
    );

    fs::write(&config_path, "# edit 2\n[Storage]\nEngine = 'Memory'\n").unwrap();
    let second = ConfigReconciler::reconcile(&node, &config_path, true).unwrap();
    let second_backup = second.backup_path.unwrap();
    assert_ne!(first_backup, second_backup);
    assert_eq!(
        fs::read_to_string(&first_backup).unwrap(),
        "# edit 1\n[Storage]\nEngine = 'Memory'\n"
    );
    assert_eq!(
        fs::read_to_string(&second_backup).unwrap(),
        "# edit 2\n[Storage]\nEngine = 'Memory'\n"
    );
}

/// A config path the host refuses to inspect is not a missing configuration.
#[test]
fn an_uninspectable_config_path_is_not_reported_as_missing() {
    let node = sample_test_node();
    let error = ConfigDriftDetector::check(&node, std::path::Path::new("config\0.toml"))
        .expect_err("a path that cannot be inspected must be refused");
    let text = error.to_string();
    assert!(text.contains("could not be inspected"), "{text}");
    assert!(!text.contains("does not exist"), "{text}");
}

/// A backup name that cannot be checked for occupancy is refused rather than
/// handed out as free.
#[test]
fn a_backup_path_that_cannot_be_inspected_is_not_assumed_free() {
    let config_path = std::path::Path::new("inspectable\0dir/config.toml");
    let error = unique_backup_path(config_path, "config.toml", "drift-bak", 42)
        .expect_err("an uninspectable backup path must be refused");
    let text = error.to_string();
    assert!(text.contains("could not be inspected"), "{text}");
    assert!(text.contains("inspectable"), "{text}");
}

/// A config file whose backup metadata cannot be read stops the reconcile
/// instead of being overwritten without a copy.
#[test]
fn a_config_backup_that_cannot_be_inspected_stops_the_reconcile() -> Result<()> {
    let missing = config_backup_is_present(
        std::path::Path::new("nodes/a/config.toml"),
        true,
        Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
    )?;
    assert!(!missing);

    let skipped = config_backup_is_present(
        std::path::Path::new("nodes/a/config.toml"),
        false,
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "access denied",
        )),
    )?;
    assert!(!skipped);

    let error = config_backup_is_present(
        std::path::Path::new("nodes/a/config.toml"),
        true,
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "access denied",
        )),
    )
    .err()
    .map(|error| format!("{error:#}"))
    .unwrap_or_default();
    assert!(
        error.contains("could not be inspected for backup"),
        "unexpected error: {error}"
    );
    assert!(error.contains("access denied"), "unexpected error: {error}");
    Ok(())
}
