use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    str::FromStr,
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result};

use crate::core::{
    distribution::{ReleasePackageVerifier, ReleasePackager},
    node::{validate_node_ports, Network, NodeConfig, NodeStatus, NodeType, StorageEngine},
    operations::{
        evaluate_fleet_with_roles, event_export_filter, preview_alert_route, probe_rpc_endpoint,
        AlertPreviewReport, AlertProvider, ConfigContextSource, EventJournalReporter, EventKind,
        EventSeverity, FleetDiagnostics, MetricsCollector, MetricsSnapshot, NewRuntimeEvent,
        RpcHealthReport, RpcHealthStatus, RuntimeEvent, RuntimeEventFilter,
        DEFAULT_EVENT_EXPORT_LIMIT, MAX_EVENT_EXPORT_LIMIT,
    },
    quality::{CiPolicyChecker, SourcePurityChecker, SourceQualityChecker},
    runtime::{smoke_runtime_command, RuntimeSmokeReport},
    security::NeoWalletValidator,
    workspace::{
        ConfigExporter, ConfigFormat, ConfigValidationReport, ConfigValidationSeverity,
        ConfigValidator, PrivateNetworkLaunchPackVerifier, Repository, WorkspaceBackupExport,
        WorkspaceBackupExporter, WorkspaceBackupImport, WorkspaceBackupImporter,
        WorkspaceConfigExport, WorkspaceConfigExporter, WorkspaceIntegrityChecker,
        WorkspaceIntegrityReport, WorkspaceReadinessReporter, WorkspaceSupportBundleExport,
        WorkspaceSupportBundleExporter,
    },
};

use super::{output::*, CliAction};

mod alerts;
mod api_tokens;
mod backup;
mod basics;
mod chain;
mod completions;
mod config;
mod dispatcher;
mod health;
mod launch_pack;
mod node_control;
mod quality;
mod release;
mod reports;
mod suggest;
mod wallet;
mod workspace;

pub(super) use self::basics::{help_text, self_check_text, version_text};
pub(super) use self::config::GeneratedNodeConfigReport;
pub(super) use self::dispatcher::action_from_args_vec;
use self::{
    alerts::*, api_tokens::*, backup::*, chain::*, completions::*, config::*, health::*,
    launch_pack::*, node_control::*, quality::*, release::*, reports::*, wallet::*, workspace::*,
};

fn current_unix_time() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .context("system clock is before Unix epoch")?
        .as_secs())
}

/// Record an audit event for a one-shot CLI action, answering the warning to
/// append to its text output when the write failed. The action has already
/// produced its result; the answer names the missing entry instead of dropping
/// it.
pub(super) fn journal_cli_event(repository: &Repository, event: NewRuntimeEvent) -> Option<String> {
    match repository.record_event(event) {
        Ok(_) => None,
        Err(error) => {
            log::warn!("CLI action was not journalled: {error}");
            Some(format!(
                "warning: the journal entry could not be recorded: {error}"
            ))
        }
    }
}

fn require_arg_count(args: &[String], expected: usize, option: &str) -> Result<()> {
    match args.len().cmp(&expected) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => {
            anyhow::bail!("{option} is missing required arguments; run neo-nexus --help for usage")
        }
        std::cmp::Ordering::Greater => {
            anyhow::bail!("{option} does not accept extra arguments")
        }
    }
}

/// What an input path turned out to be when a command checked it before use.
///
/// `is_file()` folds a path that is absent, a path that exists as another kind
/// and a metadata read that failed into the same `false`, so a command that only
/// said "does not exist" sent the operator looking for a typo when the file was
/// there under another name, held in a directory, or could not be inspected.
fn require_existing_file(
    metadata: std::io::Result<fs::Metadata>,
    subject: &str,
    hint: &str,
) -> Result<()> {
    match metadata {
        Ok(metadata) if metadata.is_file() => Ok(()),
        Ok(_) => anyhow::bail!("{subject} is not a regular file; pass an existing {hint}"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("{subject} does not exist; pass an existing {hint}")
        }
        Err(error) => {
            anyhow::bail!("{subject} could not be inspected ({error}); pass an existing {hint}")
        }
    }
}

fn ensure_existing_file(path: &Path, kind: &str, hint: &str) -> Result<()> {
    require_existing_file(
        fs::metadata(path),
        &format!("{kind} {}", path.display()),
        hint,
    )
}

/// Refuse a workspace database path that is not an existing regular file.
///
/// Opening creates the database when the path is absent, so the commands that
/// must act on an existing workspace need this check first.
fn ensure_workspace_database(db_path: &Path) -> Result<()> {
    ensure_existing_file(db_path, "workspace database", "neonexus.db")
}

#[cfg(test)]
#[path = "../../tests/unit/cli/actions/workspace_database.rs"]
mod tests;
