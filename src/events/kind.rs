use std::{fmt, str::FromStr};

macro_rules! define_event_kinds {
    ($($variant:ident => $label:literal,)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum EventKind {
            $($variant,)+
        }

        impl EventKind {
            pub const ALL: &[Self] = &[
                $(Self::$variant,)+
            ];

            pub fn label(self) -> &'static str {
                match self {
                    $(Self::$variant => $label,)+
                }
            }
        }

        impl FromStr for EventKind {
            type Err = anyhow::Error;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                match value {
                    $($label => Ok(Self::$variant),)+
                    other => anyhow::bail!("unsupported event kind: {other}"),
                }
            }
        }
    };
}

define_event_kinds! {
    NodeCreated => "node-created",
    NodeUpdated => "node-updated",
    NodeDeleted => "node-deleted",
    NodeStarted => "node-started",
    NodeRestarted => "node-restarted",
    NodeStopped => "node-stopped",
    NodePortsAssigned => "node-ports-assigned",
    NodeExited => "node-exited",
    NodeStartFailed => "node-start-failed",
    NodeSignerBound => "node-signer-bound",
    SignerBackendRegistered => "signer-backend-registered",
    SignerBackendRemoved => "signer-backend-removed",
    SignerRouteChanged => "signer-route-changed",
    PluginUpdated => "plugin-updated",
    PluginInstalled => "plugin-installed",
    PluginPackageRemoved => "plugin-package-removed",
    RoleApplied => "role-applied",
    PrivateNetworkMaterialized => "private-network-materialized",
    PrivateNetworkLaunchPackExported => "private-network-launch-pack-exported",
    PrivateNetworkLaunchPackValidated => "private-network-launch-pack-validated",
    PrivateNetworkSignerSidecarStarted => "private-network-signer-sidecar-started",
    PrivateNetworkSignerSidecarStopped => "private-network-signer-sidecar-stopped",
    PrivateNetworkSignerSidecarExited => "private-network-signer-sidecar-exited",
    PrivateNetworkSignerSidecarStartFailed => "private-network-signer-sidecar-start-failed",
    PrivateNetworkSignerSidecarExecutionBlocked => "private-network-signer-sidecar-execution-blocked",
    PrivateNetworkSignerSidecarPolicyUpdated => "private-network-signer-sidecar-policy-updated",
    PrivateNetworkSignerSidecarHealthChecked => "private-network-signer-sidecar-health-checked",
    SnapshotSaved => "snapshot-saved",
    SnapshotVerified => "snapshot-verified",
    SnapshotDownloaded => "snapshot-downloaded",
    SnapshotCached => "snapshot-cached",
    SnapshotApplied => "snapshot-applied",
    SnapshotRemoved => "snapshot-removed",
    BlockCacheAdvanced => "block-cache-advanced",
    BlockCacheReplayed => "block-cache-replayed",
    ReplicaVerified => "replica-verified",
    ReplicaRejected => "replica-rejected",
    BlockCachePolicyChanged => "block-cache-policy-changed",
    BlockCacheHealthChanged => "block-cache-health-changed",
    BlockCacheReviewed => "block-cache-reviewed",
    // The historical recheck jobs could not be read, so this round started
    // no step. A kind of its own for the reason the unreadable policies
    // have one: a job whose progress has stopped looks exactly like one
    // that is waiting, and the recheck page keeps showing the last progress.
    BackfillJobsUnreadable => "backfill-jobs-unreadable",
    IdentityWatchChanged => "identity-watch-changed",
    IdentityStatusChanged => "identity-status-changed",
    InspectionSourceChanged => "inspection-source-changed",
    ConfigExported => "config-exported",
    ConfigApplied => "config-applied",
    LogCleared => "log-cleared",
    BackupExported => "backup-exported",
    BackupValidated => "backup-validated",
    BackupImported => "backup-imported",
    RuntimeDownloaded => "runtime-downloaded",
    RuntimeInstalled => "runtime-installed",
    RuntimeInstallationRemoved => "runtime-installation-removed",
    RuntimeUpgradeReview => "runtime-upgrade-review",
    RuntimeApplied => "runtime-applied",
    RuntimeRecovered => "runtime-recovered",
    RuntimeStateReconciled => "runtime-state-reconciled",
    RuntimeSmokeTested => "runtime-smoke-tested",
    RuntimeFleetUpgradeRun => "runtime-fleet-upgrade-run",
    RuntimeUpgradePolicyUpdated => "runtime-upgrade-policy-updated",
    RuntimeUpgradePolicyRun => "runtime-upgrade-policy-run",
    // The automatic upgrade probe could not read its policy, so this pass
    // evaluated no schedule and ran no upgrade. A kind of its own for the
    // reason the unreadable restart policy has one: nothing else in the
    // journal distinguishes "the schedule was not due" from "the workspace
    // did not answer", and the Settings page keeps showing the schedule.
    RuntimeUpgradePolicyUnreadable => "runtime-upgrade-policy-unreadable",
    RuntimeCatalogProfileUpdated => "runtime-catalog-profile-updated",
    NeoWalletProfileImported => "neo-wallet-profile-imported",
    NeoWalletProfileUsed => "neo-wallet-profile-used",
    TransactionSubmission => "transaction-submission",
    NeoWalletProfileDeleted => "neo-wallet-profile-deleted",
    RpcHealthChecked => "rpc-health-checked",
    RpcConsoleCommand => "rpc-console-command",
    NodeHealthChanged => "node-health-changed",
    ChainComparisonChanged => "chain-comparison-changed",
    // The private lab membership could not be read, so this round scheduled
    // no pair and started no comparison. A kind of its own for the reason
    // the unreadable policies have one: nothing else in the journal
    // distinguishes "no pair needed comparing" from "the workspace did not
    // answer", and the saved audits stop being refreshed either way.
    LabGroupsUnreadable => "lab-groups-unreadable",
    // The recorded node duties could not be read, so this round judged no
    // validator and scheduled no consensus witness check. A kind of its own
    // for the reason the others have one: nothing else in the journal
    // distinguishes "no validator had anything to report" from "the
    // workspace did not answer", and the last verdicts stay on show.
    NodeRolesUnreadable => "node-roles-unreadable",
    // The N3 identity targets could not be read, so this round scheduled
    // no identity check and pruned none. A kind of its own for the reason
    // the others have one: nothing else in the journal distinguishes "no
    // node needed checking" from "the workspace did not answer", and the
    // retained membership results keep answering as if they were current.
    IdentityTargetsUnreadable => "identity-targets-unreadable",
    RouteResponseMismatch => "route-response-mismatch",
    RouteResponseMatched => "route-response-matched",
    ConsensusHealthChanged => "consensus-health-changed",
    ConsensusWitnessChanged => "consensus-witness-changed",
    AgentAssessment => "agent-assessment",
    AgentActionRefused => "agent-action-refused",
    AgentActionFailed => "agent-action-failed",
    // An action an agent carried out, beside the lifecycle entry the
    // supervision layer already wrote for it. A kind of its own because the
    // breaker counts lifecycle entries: recording who asked and why under
    // the counted kind spent two of an agent's five for one action.
    AgentActionExecuted => "agent-action-executed",
    AgentSkillProposed => "agent-skill-proposed",
    AgentSkillEnabled => "agent-skill-enabled",
    AgentSkillDisabled => "agent-skill-disabled",
    AgentSkillRejected => "agent-skill-rejected",
    AgentSkillDeleted => "agent-skill-deleted",
    AgentSkillUsed => "agent-skill-used",
    // A procedure an operator wrote on the instance page. A kind of its own,
    // so the writes of an operator never count against the hourly proposal
    // budget of the agent, which is counted from the journal.
    OperatorSkillAuthored => "operator-skill-authored",
    NeoFsHealthChanged => "neofs-health-changed",
    // The registered NeoFS services could not be read, so this round sampled
    // none and recorded no NeoFS health change. Nothing else in the journal
    // distinguishes that from a service with nothing to report, and the panel
    // keeps showing the last readings.
    NeoFsMonitorsUnreadable => "neofs-monitors-unreadable",
    RpcHealthMonitorPolicyUpdated => "rpc-health-monitor-policy-updated",
    // The observation loop could not read the RPC health monitor policy, so
    // the whole pass — sampling, the fleet verdict, the block cache, NeoFS,
    // backfill and the consistency checks — ran nothing. A kind of its own
    // for the same reason the unreadable restart policy has one: nothing else
    // in the journal distinguishes "the operator switched monitoring off"
    // from "the workspace did not answer".
    RpcHealthMonitorPolicyUnreadable => "rpc-health-monitor-policy-unreadable",
    // The fleet's stored verdicts could not be read, so this round judged
    // no node and built no quorum view. A kind of its own for the reason
    // the two unreadable policies have one: nothing else in the journal
    // distinguishes "nothing was judged" from "nothing needed judging",
    // and every surface keeps reading the last verdicts back as current.
    NodeHealthUnreadable => "node-health-unreadable",
    // The fleet verdict or its timeline entry could not be stored, so every
    // surface keeps reading the previous verdict back as current. A kind of
    // its own for the reason the unreadable policies have one: nothing else
    // in the journal distinguishes a verdict that held from one that could
    // not be written down.
    NodeHealthUnrecorded => "node-health-unrecorded",
    // One node's sample history could not be read while the fleet snapshot
    // path was being worked around, so this round left its stored verdict
    // unchanged. A kind of its own because judging it from an empty history
    // would replace a real verdict with one derived from missing samples.
    NodeHistoryUnreadable => "node-history-unreadable",
    AlertRoutingPolicyUpdated => "alert-routing-policy-updated",
    RemoteServerCreated => "remote-server-created",
    RemoteServerUpdated => "remote-server-updated",
    RemoteServerProbed => "remote-server-probed",
    RemoteFederationMonitorPolicyUpdated => "remote-federation-monitor-policy-updated",
    RemoteServerDeleted => "remote-server-deleted",
    WatchdogScheduled => "watchdog-scheduled",
    WatchdogRestarted => "watchdog-restarted",
    WatchdogExhausted => "watchdog-exhausted",
    WatchdogSkipped => "watchdog-skipped",
    WatchdogPolicyUpdated => "watchdog-policy-updated",
    // The supervision loop could not read the restart policy, so it is
    // running under a policy that relaunches nothing and says so. A kind of
    // its own because nothing else in the journal distinguishes "the
    // operator switched automatic restarts off" from "the workspace did
    // not answer".
    WatchdogPolicyUnreadable => "watchdog-policy-unreadable",
    WorkspaceReadinessReportExported => "workspace-readiness-report-exported",
    WorkspaceIntegrityChecked => "workspace-integrity-checked",
    SupportBundleExported => "support-bundle-exported",
    EventJournalExported => "event-journal-exported",
    ReleasePackaged => "release-packaged",
    ReleasePackageVerified => "release-package-verified",
    EventsPruned => "events-pruned",
    ApiTokenCreated => "api-token-created",
    ApiTokenRotated => "api-token-rotated",
    ApiTokenDeleted => "api-token-deleted",
    // Node-Type-Specific Lifecycle Events
    NeoCliPluginLoaded => "neo-cli-plugin-loaded",
    NeoCliPluginUnloaded => "neo-cli-plugin-unloaded",
    NeoGoModuleEnabled => "neo-go-module-enabled",
    NeoRsConsensusStarted => "neo-rs-consensus-started",
    NeoXGethChainInitialized => "neox-geth-chain-initialized",
    NeoXRethSnapshotCreated => "neox-reth-snapshot-created",
    // Metrics Integration Events
    MetricsExporterStarted => "metrics-exporter-started",
    MetricsExporterFailed => "metrics-exporter-failed",
    NeoCliMetricsExported => "neo-cli-metrics-exported",
    NeoGoMetricsCollected => "neo-go-metrics-collected",
    NeoRsMetricsNormalized => "neo-rs-metrics-normalized",
    NeoXGethMetricsExposed => "neox-geth-metrics-exposed",
    NeoXRethMetricsExposed => "neox-reth-metrics-exposed",
    PrometheusScrapeCompleted => "prometheus-scrape-completed",
    PrometheusScrapeFailed => "prometheus-scrape-failed",
    // Logging Events
    LogParserInitialized => "log-parser-initialized",
    LogFatalErrorDetected => "log-fatal-error-detected",
    SyncProgressRecorded => "sync-progress-recorded",
    LogRotationTriggered => "log-rotation-triggered",
    LogArchiveCreated => "log-archive-created",
    // Plugin/Module Management Events
    PluginVersionMismatch => "plugin-version-mismatch",
    ModuleEnabled => "module-enabled",
    ModuleLoadFailed => "module-load-failed",
    PluginDependenciesResolved => "plugin-dependencies-resolved",
    PluginConfigurationValidated => "plugin-configuration-validated",
}

impl fmt::Display for EventKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

#[cfg(test)]
#[path = "../../tests/unit/events/kind/tests.rs"]
mod tests;
