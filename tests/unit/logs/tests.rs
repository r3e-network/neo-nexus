use std::path::PathBuf;

use super::*;

#[test]
fn neo_rs_signing_evidence_distinguishes_failure_and_launch_generations() {
    use super::neo_rs::ServiceEvidence;
    use crate::roles::NodeRole::{Consensus, StateValidator};
    let wallet = "INFO neo: wallet opened for local services path=private-identity.json";
    let dbft = "INFO neo: dBFT consensus enabled";
    let state = "INFO neo: state service verification enabled";
    let provider = "INFO neo: unified signer service initialized default_provider=local-nep6";
    let evidence = ServiceEvidence::read([wallet, provider, state]);
    assert!(evidence.ready(StateValidator));
    assert!(!evidence.ready(Consensus));
    assert!(!serde_json::to_string(&evidence)
        .unwrap()
        .contains("private-identity"));
    assert!(!ServiceEvidence::read([wallet, state]).ready(StateValidator));
    assert!(ServiceEvidence::read([wallet, dbft]).ready(Consensus));
    assert!(
        !ServiceEvidence::read([wallet, dbft, "== NeoNexus launch 2 ==", wallet]).ready(Consensus)
    );
    let denied = "dBFT validator mode requires an unlocked validator key at next block height 1";
    let last = ServiceEvidence::read([denied, "== NeoNexus stop 3 =="]);
    assert!(last.failure.unwrap().contains("资格检查"));
    assert!(
        ServiceEvidence::read([denied, "== NeoNexus launch 4 ==", wallet, dbft]).ready(Consensus)
    );
    assert!(
        !ServiceEvidence::read([wallet, dbft, "wallet opened for RPC signing"]).ready(Consensus)
    );
}

#[test]
fn diagnoses_storage_features_and_replay_without_turning_log_text_into_agent_advice() {
    let tx = "ab".repeat(32);
    let line = format!(
        r#"WARN queue: failed to add item into the blockchain {{"index":5209,"error":"transaction {tx} failed to verify: untrusted text"}}"#
    );
    let snapshot = snapshot_with_lines([
        "INFO started --config config.toml",
        "WARN skip change view",
        &line,
        "Error: storage backend 'rocksdb' is unavailable",
    ]);
    let report = LogReader::diagnose(&snapshot);
    assert_eq!(report.findings.len(), 3);
    assert_eq!(report.findings[0].label, "Block replay failed");
    assert!(report.findings[0]
        .recommendation
        .contains(&format!("Block 5209 · transaction 0x{tx}")));
    assert!(!report.findings[0].recommendation.contains("untrusted text"));
    assert_eq!(report.findings[1].label, "Storage backend unavailable");
}

#[test]
fn tail_keeps_an_exact_line_boundary_and_discards_partial_utf8() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("node.log");
    std::fs::write(&path, "older\r\n节点\nend")?;
    let window = "节点\nend".len();
    assert_eq!(LogReader::snapshot(&path, window)?.lines, ["节点", "end"]);
    assert_eq!(LogReader::snapshot(&path, window - 1)?.lines, ["end"]);
    Ok(())
}

#[test]
fn log_diagnosis_detects_port_binding_failures() {
    let snapshot = snapshot_with_lines([
        "INFO booting",
        "ERROR bind 127.0.0.1:10332: address already in use",
    ]);

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.status, LogDiagnosisStatus::Critical);
    assert_eq!(diagnosis.findings[0].label, "Port binding failure");
    assert!(diagnosis.recommendations[0].contains("Fix Ports"));
}

#[test]
fn log_diagnosis_detects_config_and_database_failures_once() {
    let snapshot = snapshot_with_lines([
        "failed to parse TOML at line 3",
        "invalid config value",
        "rocksdb LOCK resource busy",
    ]);

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.status, LogDiagnosisStatus::Critical);
    assert_eq!(diagnosis.findings.len(), 2);
    assert!(diagnosis
        .findings
        .iter()
        .any(|finding| finding.label == "Configuration parse failure"));
    assert!(diagnosis
        .findings
        .iter()
        .any(|finding| finding.label == "Database lock"));
}

#[test]
fn log_diagnosis_reports_quiet_logs_without_findings() {
    let snapshot = LogSnapshot {
        path: PathBuf::from("node.log"),
        exists: true,
        bytes: 0,
        truncated: false,
        lines: Vec::new(),
    };

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.status, LogDiagnosisStatus::Quiet);
    assert!(diagnosis.findings.is_empty());
    assert!(diagnosis.summary.contains("no retained runtime output"));
}

#[test]
fn log_diagnosis_detects_permission_and_runtime_crashes_once() {
    let snapshot = snapshot_with_lines([
        "ERROR permission denied opening /opt/neo-node",
        "fatal: segmentation fault while starting runtime",
        "panic: duplicate crash detail",
    ]);

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.status, LogDiagnosisStatus::Critical);
    assert_eq!(diagnosis.findings.len(), 2);
    assert!(diagnosis
        .findings
        .iter()
        .any(|finding| finding.label == "Permission failure"));
    assert!(diagnosis
        .findings
        .iter()
        .any(|finding| finding.label == "Runtime crash"));
}

#[test]
fn log_diagnosis_prefers_specific_config_rule_before_generic_failed_rule() {
    let snapshot = snapshot_with_lines([
        "failed to parse TOML at line 3",
        "failed while syncing block",
    ]);

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.status, LogDiagnosisStatus::Critical);
    assert_eq!(diagnosis.findings[0].label, "Configuration parse failure");
    assert!(diagnosis
        .findings
        .iter()
        .any(|finding| finding.label == "Runtime error"));
}

#[test]
fn log_diagnosis_reports_generic_runtime_warnings() {
    let snapshot = snapshot_with_lines(["INFO ready", "warning: peer retry scheduled"]);

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.status, LogDiagnosisStatus::Warning);
    assert_eq!(diagnosis.findings[0].label, "Runtime warning");
    assert!(diagnosis.recommendations[0].contains("RPC Health"));
}

fn snapshot_with_lines<const N: usize>(lines: [&str; N]) -> LogSnapshot {
    LogSnapshot {
        path: PathBuf::from("node.log"),
        exists: true,
        bytes: lines.iter().map(|line| line.len() as u64).sum(),
        truncated: false,
        lines: lines.iter().map(ToString::to_string).collect(),
    }
}
