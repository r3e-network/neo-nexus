use serde::Serialize;

use crate::logs::LogDiagnosisStatus;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SupportBundleLogDiagnosisReport {
    pub schema_version: u32,
    pub log_dir: String,
    pub node_count: usize,
    pub warning_count: usize,
    pub critical_count: usize,
    /// Nodes whose log could not be read at all. They are counted as neither
    /// warnings, critical findings nor missing logs: nothing was judged.
    pub unreadable_count: usize,
    pub entries: Vec<SupportBundleLogDiagnosis>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SupportBundleLogDiagnosis {
    pub node_id: String,
    pub node_name: String,
    pub node_type: String,
    pub log_path: String,
    /// Whether the log file was there when the entry was built. `None` means
    /// the filesystem could not be inspected, so neither presence nor absence
    /// is claimed.
    pub exists: Option<bool>,
    pub bytes: u64,
    pub truncated: bool,
    pub line_numbers_are_file_positions: bool,
    pub status: String,
    pub summary: String,
    pub finding_count: usize,
    pub findings: Vec<SupportBundleLogFinding>,
    pub recommendations: Vec<String>,
    /// Why this node's log could not be read. `None` means it was read and
    /// the fields above describe it; `Some` means nothing above was judged.
    pub read_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SupportBundleLogFinding {
    pub label: String,
    pub line_number: usize,
    pub excerpt: String,
    pub recommendation: String,
    pub status: String,
}

impl SupportBundleLogDiagnosisReport {
    /// Nodes this bundle has no log for at all.
    pub fn no_log_count(&self) -> usize {
        self.count_status(LogDiagnosisStatus::NoLog)
    }

    /// Nodes whose log exists but holds no retained runtime output.
    pub fn quiet_count(&self) -> usize {
        self.count_status(LogDiagnosisStatus::Quiet)
    }

    fn count_status(&self, status: LogDiagnosisStatus) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.status == status.label())
            .count()
    }
}
