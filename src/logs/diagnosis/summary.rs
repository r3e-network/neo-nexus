use std::collections::BTreeSet;

use super::{
    super::model::{LogDiagnosis, LogDiagnosisStatus, LogFinding, LogSnapshot},
    classifier::classify_log_line,
};

pub(in crate::logs) fn diagnose_snapshot(snapshot: &LogSnapshot) -> LogDiagnosis {
    if !snapshot.exists {
        return LogDiagnosis {
            status: LogDiagnosisStatus::NoLog,
            summary: "No runtime log has been captured for this node.".to_string(),
            findings: Vec::new(),
            recommendations: vec![
                "Start the node or run Smoke Runtime to create first evidence.".to_string(),
            ],
        };
    }

    if snapshot.lines.is_empty() {
        // A window that holds no newline is not a log that was never written.
        // The file has bytes in it; the last line simply has no end inside the
        // window, so nothing can be read from here.
        let (summary, recommendation) = if snapshot.holds_no_complete_line() {
            (
                "The log window holds no complete line: the file is larger than the window and \
                 the window ends inside a line that has no newline yet."
                    .to_string(),
                "Read the log file directly, or wait for the runtime to finish the line and read \
                 the window again."
                    .to_string(),
            )
        } else {
            (
                "The log exists but has no retained runtime output.".to_string(),
                "If startup failed, run Probe Binary and Smoke Runtime from Node Studio."
                    .to_string(),
            )
        };
        return LogDiagnosis {
            status: LogDiagnosisStatus::Quiet,
            summary,
            findings: Vec::new(),
            recommendations: vec![recommendation],
        };
    }

    let (findings, matched, distinct) = collect_findings(snapshot);
    if findings.is_empty() {
        return LogDiagnosis {
            status: LogDiagnosisStatus::Informational,
            summary: "No known failure pattern was found in the retained log window.".to_string(),
            findings,
            recommendations: vec![
                "Use RPC Health or search for runtime-specific errors if the node is unhealthy."
                    .to_string(),
            ],
        };
    }

    let status = findings
        .iter()
        .map(|finding| finding.status)
        .max_by_key(|status| status.rank())
        .unwrap_or(LogDiagnosisStatus::Informational);
    let recommendations = recommendations_for(&findings);
    let primary = findings.first().map_or_else(
        || "runtime output".to_string(),
        |finding| finding.label.clone(),
    );

    // The findings are one per kind and capped at five, so their length is not
    // the number of patterns the window holds. Saying "Found 5" over thirteen
    // matching lines reads as a total.
    let shown = findings.len();
    let summary = if matched == shown {
        format!("Found {shown} actionable log pattern(s); primary: {primary}.")
    } else {
        format!(
            "Found {matched} actionable log pattern(s) in {distinct} kind(s); showing the {shown} \
             most severe. Primary: {primary}."
        )
    };

    LogDiagnosis {
        status,
        summary,
        findings,
        recommendations,
    }
}

/// The findings to show, how many lines matched a rule, and how many distinct
/// kinds those matches fell into.
fn collect_findings(snapshot: &LogSnapshot) -> (Vec<LogFinding>, usize, usize) {
    let mut findings = Vec::new();
    let mut seen_labels = BTreeSet::new();
    let mut matched = 0_usize;

    for (index, line) in snapshot.lines.iter().enumerate() {
        let Some(finding) = classify_log_line(snapshot.line_number(index), line) else {
            continue;
        };
        matched += 1;
        if !seen_labels.insert(finding.label.clone()) {
            continue;
        }
        findings.push(finding);
    }
    let distinct = seen_labels.len();

    // A warning early in the window must not hide a later fatal error.
    findings.sort_by_key(|finding| std::cmp::Reverse(finding.status.rank()));
    findings.truncate(5);
    (findings, matched, distinct)
}

fn recommendations_for(findings: &[LogFinding]) -> Vec<String> {
    findings
        .iter()
        .map(|finding| finding.recommendation.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
