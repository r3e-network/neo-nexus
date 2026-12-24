use std::path::PathBuf;

use super::*;

#[test]
fn redacted_windows_keep_boundaries_and_mask_a_continuation_at_the_cut() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("window.log");
    for limit in [32 * 1024, 64 * 1024, 256 * 1024] {
        for (before, after) in [
            ("WARN token=\"private\n", "fixture-hidden\"\n"),
            ("{\"accessToken\":\"private\n", "fixture-hidden\"}\n"),
            ("--password\n", "fixture-hidden\n"),
        ] {
            let tail = "INFO end\n";
            let filler = "x".repeat(limit - after.len() - 1 - tail.len());
            let log = format!("INFO before\n{before}{after}{filler}\n{tail}");
            std::fs::write(&file, log).unwrap();
            let raw = LogReader::snapshot_with_file_positions(&file, limit).unwrap();
            assert_eq!(raw.line_number(0), 3);
            assert!(raw.lines[0].contains("fixture-hidden"));
            let shown = LogReader::redacted_snapshot_with_file_positions(&file, limit).unwrap();
            let tail = LogReader::redacted_snapshot(&file, limit).unwrap();
            assert_eq!(tail.lines, shown.lines);
            assert_eq!(tail.line_number(0), 1);
            assert!(shown.truncated);
            assert_eq!(shown.lines.len(), 3);
            assert!(shown.lines[0].contains("<redacted>"));
            assert!(!shown.lines[0].contains("fixture-hidden"));
            assert_eq!(shown.lines[1], filler);
            assert_eq!(shown.line_number(2), 5);
            assert_eq!(shown.lines[2], "INFO end");
        }
    }
}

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
fn log_diagnosis_keeps_first_evidence_and_counts_every_kind_before_limiting() {
    let first = r#"FaIlEd To PeRsIsT bLoCk {"index":61}"#;
    let mut snapshot = snapshot_with_lines([
        " warning ",
        " [WARN] duplicate ",
        " \t ",
        first,
        r#"failed to persist block {"index":62}"#,
        "INFO 恢复 🦀",
        "error: failed to parse config",
        "panic: crashed",
        "permission denied",
        "file not found",
        "address already in use",
    ]);
    snapshot.first_line_number = Some(100);
    let report = LogReader::diagnose(&snapshot);
    assert_eq!(report.status, LogDiagnosisStatus::Critical);
    assert!(report
        .summary
        .contains("Found 9 actionable log pattern(s) in 7 kind(s); showing the 5 most severe"));
    let shown = report
        .findings
        .iter()
        .map(|finding| (finding.label.as_str(), finding.line_number))
        .collect::<Vec<_>>();
    assert_eq!(
        shown,
        [
            ("Block replay failed", 103),
            ("Configuration parse failure", 106),
            ("Runtime crash", 107),
            ("Permission failure", 108),
            ("Missing file or command", 109),
        ]
    );
    assert_eq!(report.findings[0].excerpt, first);
    assert!(report.findings[0].recommendation.starts_with("Block 61. "));
    // The set of seen labels does not outlive the window.
    let next = LogReader::diagnose(&snapshot_with_lines([" warning "]));
    assert_eq!(next.status, LogDiagnosisStatus::Warning);
    assert_eq!(next.findings[0].excerpt, "warning");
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
        first_line_number: Some(1),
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

#[test]
fn diagnosis_numbers_a_finding_by_its_position_in_the_file() {
    let mut snapshot = snapshot_with_lines([
        "INFO booting",
        "ERROR bind 127.0.0.1:10332: address already in use",
    ]);
    snapshot.first_line_number = Some(41);

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.findings[0].label, "Port binding failure");
    assert_eq!(diagnosis.findings[0].line_number, 42);
}

/// A lookup that found nothing is not a missing file.
///
/// neo-go and neo-rs write "not found" for peers, transactions, accounts and
/// blocks. A rule matching the bare phrase reported a Critical "Missing file or
/// command" over those lines — with a recommendation to probe the binary path —
/// and, because it was evaluated before the crash and lock rules, it could also
/// hide the real cause on a line that mentioned both.
#[test]
fn a_lookup_that_found_nothing_is_not_reported_as_a_missing_file() {
    let snapshot = snapshot_with_lines([
        "INFO peer not found, retrying",
        "WARN transaction not found in pool",
    ]);

    let diagnosis = LogReader::diagnose(&snapshot);

    assert!(
        diagnosis
            .findings
            .iter()
            .all(|finding| finding.label != "Missing file or command"),
        "{:?}",
        diagnosis.findings
    );
    assert_ne!(diagnosis.status, LogDiagnosisStatus::Critical);
}

#[test]
fn a_path_that_really_is_missing_is_still_reported() {
    let snapshot =
        snapshot_with_lines(["ERROR open /opt/neo/config.json: no such file or directory"]);

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.findings[0].label, "Missing file or command");
}

/// The number in the summary is the number of patterns the window holds, not
/// the number of rows shown.
///
/// Findings are one per kind and capped at five, so "Found 5" over thirteen
/// matching lines reads as a total.
#[test]
fn the_summary_counts_every_match_and_says_how_many_it_shows() {
    let snapshot = snapshot_with_lines([
        "warning: peer retry scheduled",
        "warning: peer retry scheduled again",
        "panic: duplicate crash detail",
    ]);

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.findings.len(), 2);
    assert!(
        diagnosis
            .summary
            .contains("Found 3 actionable log pattern(s) in 2 kind(s)"),
        "{}",
        diagnosis.summary
    );
    assert!(
        diagnosis.summary.contains("showing the 2 most severe"),
        "{}",
        diagnosis.summary
    );
}

/// A window that holds no newline is not a log that was never written.
///
/// The file has bytes in it; the window simply ends inside a line. Telling an
/// operator the node wrote nothing sends them looking for the wrong problem.
#[test]
fn a_window_that_holds_no_complete_line_is_not_reported_as_an_empty_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("node.log");
    std::fs::write(&path, "x".repeat(4096)).expect("write log");

    let snapshot = LogReader::snapshot(&path, 512).expect("snapshot");

    assert!(snapshot.lines.is_empty());
    assert!(snapshot.truncated);
    assert!(snapshot.holds_no_complete_line());

    let diagnosis = LogReader::diagnose(&snapshot);

    assert_eq!(diagnosis.status, LogDiagnosisStatus::Quiet);
    assert!(
        diagnosis.summary.contains("no complete line"),
        "{}",
        diagnosis.summary
    );
    assert!(!diagnosis.summary.contains("no retained runtime output"));
}

fn snapshot_with_lines<const N: usize>(lines: [&str; N]) -> LogSnapshot {
    LogSnapshot {
        path: PathBuf::from("node.log"),
        exists: true,
        bytes: lines.iter().map(|line| line.len() as u64).sum(),
        truncated: false,
        first_line_number: Some(1),
        lines: lines.iter().map(ToString::to_string).collect(),
    }
}
