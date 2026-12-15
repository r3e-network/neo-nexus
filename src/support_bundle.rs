mod context;
mod discovery;
mod exporter;
mod files;
mod io;
mod logs;
mod model;
mod render;

#[cfg(test)]
#[path = "../tests/unit/support_bundle/tests.rs"]
mod tests;

pub use discovery::{
    list_support_bundle_archives, support_bundle_archive_path, SupportBundleArchiveError,
    SupportBundleArchiveListing,
};
pub use exporter::WorkspaceSupportBundleExporter;
pub use model::{
    SupportBundleFile, SupportBundleLogDiagnosis, SupportBundleLogDiagnosisReport,
    SupportBundleLogFinding, SupportBundleNode, WorkspaceSupportBundleExport,
    WorkspaceSupportBundleManifest,
};

const PRIVACY_POLICY: &str = "diagnostics-only-no-private-keys-passwords-or-webhook-secrets";
const LOG_DIAGNOSIS_MAX_EXCERPT_CHARS: usize = 160;
