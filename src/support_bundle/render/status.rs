use crate::{
    diagnostics::FleetDiagnostics, metrics::MetricsSnapshot,
    workspace_integrity::WorkspaceIntegrityReport,
};

use super::super::SupportBundleLogDiagnosisReport;

pub(in crate::support_bundle) fn bundle_status(
    diagnostics: &FleetDiagnostics,
    integrity: &WorkspaceIntegrityReport,
    log_diagnosis: &SupportBundleLogDiagnosisReport,
    metrics: &MetricsSnapshot,
) -> &'static str {
    if !integrity.is_success() {
        "failed"
    } else if diagnostics.critical_count > 0 {
        "blocked"
    } else if diagnostics.warning_count > 0
        || log_diagnosis.critical_count > 0
        || log_diagnosis.warning_count > 0
        // A node with no log evidence cannot be called fine: the bundle simply
        // has nothing to say about it. Reporting "ok" over a workspace whose
        // logs were moved, or never written, tells the recipient the evidence
        // is complete when it is missing.
        || log_diagnosis.no_log_count() > 0
        || log_diagnosis.quiet_count() > 0
        // A log that could not be read is missing evidence too, and the
        // recipient must not read "ok" over a bundle that never saw it.
        || log_diagnosis.unreadable_count > 0
        || !metrics.is_success()
    {
        "review"
    } else {
        "ok"
    }
}
