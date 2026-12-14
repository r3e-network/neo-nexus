use std::path::{Path, PathBuf};

use crate::{
    logs::{LogDiagnosisStatus, LogReader},
    redaction::redact_sensitive_text,
    supervisor::log_path_for,
    types::NodeConfig,
};

use super::{
    render::truncate_log_excerpt, SupportBundleLogDiagnosis, SupportBundleLogDiagnosisReport,
    SupportBundleLogFinding,
};

const LOG_DIAGNOSIS_MAX_BYTES: usize = 256 * 1024;

/// The status an entry carries when its log could not be read at all.
///
/// It is deliberately not a `LogDiagnosisStatus` variant: nothing was
/// diagnosed, so the entry must not be counted as a warning, a critical
/// finding, a missing log or a quiet one.
const UNREADABLE_STATUS: &str = "unreadable";

pub(super) fn default_log_dir(database: &Path) -> PathBuf {
    database
        .parent()
        .map_or_else(|| PathBuf::from("logs"), |parent| parent.join("logs"))
}

/// One entry per node, always.
///
/// A log that cannot be read is evidence the bundle is missing, not a reason
/// to refuse to write the bundle. The operator who asks for diagnostics while
/// one node's log is locked or unreadable is exactly the operator who needs
/// the rest of the workspace, and a bundle that fails outright hands them
/// nothing.
pub(super) fn log_diagnosis_report(
    nodes: &[NodeConfig],
    log_dir: &Path,
) -> SupportBundleLogDiagnosisReport {
    let entries = nodes
        .iter()
        .map(|node| support_log_diagnosis(node, log_dir))
        .collect::<Vec<_>>();
    let warning_count = entries
        .iter()
        .filter(|entry| entry.status == LogDiagnosisStatus::Warning.label())
        .count();
    let critical_count = entries
        .iter()
        .filter(|entry| entry.status == LogDiagnosisStatus::Critical.label())
        .count();
    let unreadable_count = entries
        .iter()
        .filter(|entry| entry.read_error.is_some())
        .count();

    SupportBundleLogDiagnosisReport {
        schema_version: 1,
        log_dir: log_dir.display().to_string(),
        node_count: nodes.len(),
        warning_count,
        critical_count,
        unreadable_count,
        entries,
    }
}

fn support_log_diagnosis(node: &NodeConfig, log_dir: &Path) -> SupportBundleLogDiagnosis {
    let log_path = log_path_for(log_dir, node);
    let snapshot = match LogReader::snapshot_with_file_positions(&log_path, LOG_DIAGNOSIS_MAX_BYTES)
    {
        Ok(snapshot) => snapshot,
        Err(error) => return unreadable_log_diagnosis(node, &log_path, &error),
    };
    let diagnosis = LogReader::diagnose(&snapshot);
    let findings = diagnosis
        .findings
        .iter()
        .map(|finding| SupportBundleLogFinding {
            label: finding.label.clone(),
            line_number: finding.line_number,
            excerpt: truncate_log_excerpt(&redact_sensitive_text(&finding.excerpt)),
            recommendation: finding.recommendation.clone(),
            status: finding.status.label().to_string(),
        })
        .collect::<Vec<_>>();

    SupportBundleLogDiagnosis {
        node_id: node.id.clone(),
        node_name: node.name.clone(),
        node_type: node.node_type.to_string(),
        log_path: log_path.display().to_string(),
        exists: Some(snapshot.exists),
        bytes: snapshot.bytes,
        truncated: snapshot.truncated,
        line_numbers_are_file_positions: snapshot.numbers_are_file_positions(),
        status: diagnosis.status.label().to_string(),
        summary: diagnosis.summary,
        finding_count: findings.len(),
        findings,
        recommendations: diagnosis.recommendations,
        read_error: None,
    }
}

/// The entry for a node whose log could not be read.
///
/// Nothing here was judged. `exists` answers only what the filesystem could
/// still tell us about the path, and the status says the log was not read
/// rather than that it held nothing.
fn unreadable_log_diagnosis(
    node: &NodeConfig,
    log_path: &Path,
    error: &anyhow::Error,
) -> SupportBundleLogDiagnosis {
    let reason = format!("{error:#}");
    SupportBundleLogDiagnosis {
        node_id: node.id.clone(),
        node_name: node.name.clone(),
        node_type: node.node_type.to_string(),
        log_path: log_path.display().to_string(),
        exists: log_path_exists(log_path),
        bytes: 0,
        truncated: false,
        line_numbers_are_file_positions: false,
        status: UNREADABLE_STATUS.to_string(),
        summary: format!("the log could not be read, so this node was not judged: {reason}"),
        finding_count: 0,
        findings: Vec::new(),
        recommendations: vec![
            "Check that the log file is readable by the account running NeoNexus, then export the bundle again.".to_string(),
        ],
        read_error: Some(reason),
    }
}

/// Whether the log path can be reported as present or absent.
///
/// Only a successful metadata read or NotFound answers the question; any
/// other failure returns None instead of reporting a log as absent.
fn log_path_exists(log_path: &Path) -> Option<bool> {
    match std::fs::metadata(log_path) {
        Ok(_) => Some(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/support_bundle/logs.rs"]
mod tests;
