use crate::logs::LogDiagnosisStatus;

use super::model::{LogFailureRule, LogRuleMatcher};

const PERMISSION_MARKERS: &[&str] = &[
    "permission denied",
    "operation not permitted",
    "access is denied",
    "not executable",
];

/// Phrases that mean a path or an executable is missing.
///
/// A bare `not found` is deliberately absent. Neo-go and neo-rs write it for
/// ordinary lookups — a peer, a transaction, an account, a block — and a rule
/// that matched it reported a Critical "Missing file or command" over a line
/// that says nothing of the sort, with a recommendation to probe the binary
/// path. A line that really is about a missing path says so in one of these
/// forms.
const MISSING_FILE_MARKERS: &[&str] = &[
    "no such file or directory",
    "cannot find the path",
    "the system cannot find the file specified",
    "file not found",
    "path not found",
    "command not found",
    "executable not found",
    "binary not found",
];

const CONFIG_PARSE_MARKERS: &[&str] = &[
    "failed to parse",
    "parse error",
    "invalid config",
    "configuration error",
    "toml parse",
    "yaml parse",
    "yaml: unmarshal",
    "invalid node configuration",
    "unknown field `",
    "json parse",
];

const RUNTIME_CRASH_MARKERS: &[&str] = &[
    "panic",
    "fatal",
    "unhandled exception",
    "segmentation fault",
];

const RUNTIME_ERROR_MARKERS: &[&str] = &[" error ", "error:", "[error]", "failed"];

const RUNTIME_WARNING_MARKERS: &[&str] = &[" warning ", "warning:", "[warn]", " warn "];

pub(super) fn known_failure_rules() -> &'static [LogFailureRule] {
    &KNOWN_FAILURE_RULES
}

const KNOWN_FAILURE_RULES: [LogFailureRule; 13] = [
    LogFailureRule {
        label: "Storage backend unavailable",
        recommendation: "Check the runtime build features. For persistent neo-rs storage select a build with RocksDB support and run --check-all before launch.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::ContainsAny(&["rocksdb provider is not compiled in", "storage backend 'rocksdb' is unavailable"]),
    },
    LogFailureRule {
        label: "Block replay failed",
        recommendation: "Compare this block on an independent node. Check the client version, hardfork heights and network-specific replay settings before restarting.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::ContainsAny(&["failed to add item into the blockchain", "failed to persist block", "block verification failed"]),
    },
    LogFailureRule {
        label: "Consensus signing failure",
        recommendation: "Check the configured validator public key, wallet unlock permissions and signer availability before restarting.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::ContainsAny(&["failed to sign", "cannot sign block", "failed to decrypt wallet", "failed to unlock wallet", "no account matching validator"]),
    },
    LogFailureRule {
        label: "Consensus quorum unavailable",
        recommendation: "Compare elected keys, block heights and connectivity across validators. Restore missing peers before changing the committee.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::ContainsAny(&["insufficient quorum","quorum not reached","not enough validators","failed to reach consensus"]),
    },
    LogFailureRule {
        label: "Consensus view change",
        recommendation: "Check whether blocks resume. Repeated view changes at one height can indicate missing proposals, slow peers or clock skew.",
        status: LogDiagnosisStatus::Warning,
        matcher: LogRuleMatcher::ContainsAny(&["skip change view", "sending change view", "sending changeview", "consensus timeout", "change view request"]),
    },
    LogFailureRule {
        label: "Port binding failure",
        recommendation: "Use Node Studio Fix Ports, then restart the stopped node.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::PortBinding,
    },
    LogFailureRule {
        label: "Permission failure",
        recommendation:
            "Check binary permissions, working directory access, and platform security prompts.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::ContainsAny(PERMISSION_MARKERS),
    },
    LogFailureRule {
        label: "Missing file or command",
        recommendation: "Probe the binary path and verify referenced config/data paths exist.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::ContainsAny(MISSING_FILE_MARKERS),
    },
    LogFailureRule {
        label: "Configuration parse failure",
        recommendation:
            "Re-export managed config and compare runtime arguments for custom config overrides.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::ContainsAny(CONFIG_PARSE_MARKERS),
    },
    LogFailureRule {
        label: "Database lock",
        recommendation:
            "Stop duplicate node processes and confirm the managed data directory is not shared.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::DatabaseLock,
    },
    LogFailureRule {
        label: "Runtime crash",
        recommendation:
            "Open the latest log tail, run Smoke Runtime, and verify runtime version compatibility.",
        status: LogDiagnosisStatus::Critical,
        matcher: LogRuleMatcher::ContainsAny(RUNTIME_CRASH_MARKERS),
    },
    LogFailureRule {
        label: "Runtime error",
        recommendation:
            "Inspect the surrounding log lines and run Operations readiness before retrying.",
        status: LogDiagnosisStatus::Warning,
        matcher: LogRuleMatcher::ContainsAny(RUNTIME_ERROR_MARKERS),
    },
    LogFailureRule {
        label: "Runtime warning",
        recommendation: "Review warning context and confirm RPC Health after startup.",
        status: LogDiagnosisStatus::Warning,
        matcher: LogRuleMatcher::ContainsAny(RUNTIME_WARNING_MARKERS),
    },
];
