//! Staged, verified runtime changes under the workspace upgrade policy.
//! Recheck the live schedule and inventory before a process is interrupted.
use super::{launch::launch_node, state::EngineState};
use crate::{
    core::{consensus::quorum, lifecycle::LaunchAction, runtime_change::Plan},
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    runtime::{
        RuntimeCatalogProfile, RuntimeInstallation, RuntimePackageManager, RuntimePlatform,
        RuntimeRelease, RuntimeUpgradePolicy,
    },
    types::NodeConfig,
};
use anyhow::{ensure, Context, Result};
use std::collections::HashSet;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |v| v.as_secs())
}

/// Fleet-wide upgrade events the journal refused when first written.
///
/// The worker retries them on its next pass instead of losing the only
/// record that an automatic upgrade pass was triggered or completed.
#[derive(Default)]
pub(super) struct PendingFleetJournal {
    pending: Vec<NewRuntimeEvent>,
}

impl PendingFleetJournal {
    pub(super) fn record(
        &mut self,
        state: &EngineState,
        kind: EventKind,
        severity: EventSeverity,
        message: String,
    ) {
        let event = NewRuntimeEvent {
            node_id: None,
            node_name: None,
            kind,
            severity,
            message: crate::redaction::redact_multiline(&message),
        };
        if let Err(error) = state.repository.record_event(event.clone()) {
            log::warn!(
                "neo-nexus: could not journal the {} runtime upgrade event, keeping it for a later pass: {error}",
                kind.label()
            );
            self.pending.push(event);
        }
    }

    pub(super) fn flush(&mut self, state: &EngineState) {
        if self.pending.is_empty() {
            return;
        }
        let mut remaining = Vec::new();
        for event in std::mem::take(&mut self.pending) {
            if let Err(error) = state.repository.record_event(event.clone()) {
                log::warn!(
                    "neo-nexus: could not journal the pending {} runtime upgrade event yet: {error}",
                    event.kind.label()
                );
                remaining.push(event);
            }
        }
        self.pending = remaining;
    }
}

use super::observation::UpgradeAdvisor;
use crate::core::chain_comparison::upgrade as review;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};

/// The watchdog must be able to notice exits during downloads and RPC checks.
/// Continue reviewing committed changes even after scheduling is disabled.
pub(super) fn worker(state: EngineState, stop: Arc<AtomicBool>) {
    let mut advisor = UpgradeAdvisor::default();
    let mut probe_state = Probe::default();
    while !stop.load(Ordering::Relaxed) {
        let at = now();
        match state.repository.pending_upgrades() {
            Err(e) => log::warn!("Cannot load scheduled runtime reviews: {e}"),
            Ok(rows) => {
                for (id, entry) in rows {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    if at.checked_sub(entry.checked_at).is_some_and(|age| age < 5) {
                        continue;
                    }
                    match review::inspect(&state.repository, &id, &entry, now()) {
                        Ok(Some((n, change)))
                            if change.status.severity() != EventSeverity::Info =>
                        {
                            advisor.enqueue(
                                &state,
                                &n,
                                "scheduled runtime verification",
                                change.brief(),
                            );
                        }
                        Err(e) => log::warn!("Scheduled verification deferred: {e}"),
                        _ => {}
                    }
                }
            }
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        probe_state.pass(&state, &stop);
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

#[cfg(test)]
impl super::state::LoopState {
    pub(super) fn probe_runtime_upgrade(&mut self, state: &EngineState) {
        Probe::default().pass(state, &AtomicBool::new(false));
    }
}
/// What the probe remembers between passes, so one failing read is
/// reported once rather than on every second of the loop.
#[derive(Default)]
pub(super) struct Probe {
    /// Whether the last pass could not read the upgrade policy.
    policy_read_failing: bool,
    /// Fleet events the journal refused and this probe still owes it.
    journal: PendingFleetJournal,
}

impl Probe {
    /// One pass: read the policy, and run the upgrade when it is due.
    pub(super) fn pass(&mut self, state: &EngineState, stop: &AtomicBool) {
        self.journal.flush(state);
        let policy = match state.repository.load_runtime_upgrade_policy() {
            Ok(policy) => {
                if self.policy_read_failing {
                    self.policy_read_failing = false;
                    log::info!(
                        "neo-nexus: the runtime upgrade policy could be read again; the schedule resumes"
                    );
                    if let Err(write_error) = state.repository.record_read_recovered(
                        EventKind::RuntimeUpgradePolicyUnreadable,
                        "The runtime upgrade policy could be read again, so the automatic upgrade \
                         schedule resumes: the policy the workspace holds decides when the next \
                         pass runs.",
                    ) {
                        log::error!(
                            "neo-nexus: could not journal that the runtime upgrade policy is readable again: {write_error}"
                        );
                    }
                }
                policy
            }
            Err(error) => {
                // Nothing below runs without this read: no schedule is
                // evaluated and no upgrade pass starts, while the Settings
                // page keeps showing the schedule the workspace holds.
                if !self.policy_read_failing {
                    self.policy_read_failing = true;
                    log::warn!(
                        "neo-nexus: could not read the runtime upgrade policy, running no upgrade pass: {error}"
                    );
                    let message = crate::redaction::redact_multiline(&format!(
                        "The runtime upgrade policy could not be read, so this pass evaluated no \
                         schedule and ran no automatic upgrade: the schedule the Settings page shows \
                         is not being applied. {error}"
                    ));
                    if let Err(write_error) = state.repository.record_event(NewRuntimeEvent {
                        node_id: None,
                        node_name: None,
                        kind: EventKind::RuntimeUpgradePolicyUnreadable,
                        severity: EventSeverity::Warning,
                        message,
                    }) {
                        log::error!(
                            "neo-nexus: could not journal that the runtime upgrade policy is unreadable: {write_error}"
                        );
                    }
                }
                return;
            }
        };
        probe_due(state, policy, stop, &mut self.journal);
    }
}

fn probe_due(
    state: &EngineState,
    policy: RuntimeUpgradePolicy,
    stop: &AtomicBool,
    journal: &mut PendingFleetJournal,
) {
    if !policy.is_due(now()) {
        return;
    }
    let applied = match run(state, &policy, stop, journal) {
        Ok(n) => n > 0,
        Err(err) => {
            journal.record(
                state,
                EventKind::RuntimeUpgradePolicyRun,
                EventSeverity::Warning,
                format!("Automatic upgrade skipped. {err}"),
            );
            false
        }
    };
    if let Err(e) = state
        .repository
        .finish_runtime_upgrade_pass(&policy, now(), applied)
    {
        log::warn!("Cannot record automatic upgrade result: {e}");
    }
}

fn run(
    state: &EngineState,
    policy: &RuntimeUpgradePolicy,
    stop: &AtomicBool,
    journal: &mut PendingFleetJournal,
) -> Result<usize> {
    let repo = &state.repository;
    let pinned = repo.pinned_runtime_ids()?;
    let mut nodes = repo.list_nodes()?;
    let groups = repo.lab_groups()?;
    let pending = repo.pending_upgrades()?;
    let held_nodes: HashSet<_> = pending.iter().map(|(id, _)| id).collect();
    let held_networks: HashSet<_> = pending.iter().map(|(_, r)| &r.baseline.scope).collect();
    nodes.retain(|n| {
        !pinned.contains(&n.id)
            && !held_nodes.contains(&n.id)
            && !held_networks.contains(&review::scope(n, &groups))
    });
    if nodes.is_empty() {
        return Ok(0);
    }
    let profile = repo
        .list_runtime_catalog_profiles()?
        .into_iter()
        .find(|p| Some(&p.id) == policy.catalog_profile_id.as_ref() && p.enabled)
        .context("Select an enabled release catalogue profile.")?;
    let catalog = RuntimePackageManager::load_release_catalog(&profile.load_request()).context(
        "Cannot load or verify the configured release catalogue. Check the source and signature.",
    )?;
    ensure!(!policy.require_signed_catalog||catalog.signature_verified==Some(true),
        "This policy requires a verified Ed25519 catalogue signature. Configure the public key and signature source.");
    let plan = RuntimePackageManager::plan_catalog_fleet_upgrades(
        &nodes,
        &catalog.catalog,
        &RuntimePlatform::current(),
    );
    if plan.ready_count() == 0 {
        return Ok(0);
    }
    let count = plan.ready_count().min(policy.max_nodes_per_run);
    journal.record(
        state,
        EventKind::RuntimeUpgradePolicyRun,
        EventSeverity::Info,
        format!(
            "Runtime upgrade policy triggered. {}. Catalogue signature verified {}.",
            plan.ready_breakdown_label(),
            catalog.signature_verified == Some(true)
        ),
    );
    let mut done = 0;
    let mut live_networks = HashSet::new();
    let mut attempts = 0;
    for candidate in plan.into_ready_candidates() {
        if attempts == count || stop.load(Ordering::Relaxed) {
            break;
        }
        let Some(node) = nodes.iter().find(|n| n.id == candidate.node_id) else {
            continue;
        };
        if node.status.is_running() && !live_networks.insert(review::scope(node, &groups)) {
            continue;
        }
        attempts += 1;
        let result = (|| -> Result<()> {
            check_policy(state, policy, &profile)?;
            ensure!(
                repo.quarantined_runtime_spec(&node.id)?.is_none(),
                "Imported runtime remains quarantined. Bind a trusted runtime manually."
            );
            lab_guard(state, node)?;
            repo.allow_upgrade(node)?;
            let package = stage(state, &candidate.release, &profile)?;
            apply_staged(state, node, &package, policy, &profile, stop)
        })();
        match result {
            Ok(()) => {
                done += 1;
                state.journal(node,EventKind::RuntimeApplied,EventSeverity::Info,format!("Upgraded {} to {}. Catalogue signature verified {}. Package SHA-256 {}. {}",
                    node.runtime_version,candidate.to_version,catalog.signature_verified==Some(true),candidate.release.expected_sha256,
                    if node.status.is_running(){"Restart requested. Awaiting chain verification before another upgrade on this network."}else{"Left stopped."}));
            }
            Err(e) => {
                state.journal(
                    node,
                    EventKind::RuntimeApplied,
                    EventSeverity::Warning,
                    crate::redaction::redact_multiline(&format!(
                        "Automatic upgrade to {} did not complete. {e}",
                        candidate.to_version
                    )),
                );
            }
        }
    }
    journal.record(
        state,
        EventKind::RuntimeFleetUpgradeRun,
        if done == attempts {
            EventSeverity::Info
        } else {
            EventSeverity::Warning
        },
        format!("Runtime upgrade batch completed. {done}/{attempts} applied. Running nodes require separate chain verification."),
    );
    Ok(done)
}

fn check_policy(
    state: &EngineState,
    policy: &RuntimeUpgradePolicy,
    profile: &RuntimeCatalogProfile,
) -> Result<()> {
    let repo = &state.repository;
    ensure!(
        repo.load_runtime_upgrade_policy()? == *policy && policy.is_due(now()),
        "Upgrade policy changed or the maintenance window closed."
    );
    ensure!(
        repo.list_runtime_catalog_profiles()?
            .iter()
            .any(|p| p.id == profile.id && p.enabled && p.load_request() == profile.load_request()),
        "The release catalogue was changed or disabled."
    );
    Ok(())
}

fn lab_guard(state: &EngineState, node: &NodeConfig) -> Result<()> {
    if !node.status.is_running() || state.repository.lab_validator_key(&node.id)?.is_none() {
        return Ok(());
    }
    let report = quorum::for_node(&state.repository, &node.id, now())?
        .context("Missing validator roster")?;
    ensure!(
        report.monitor_enabled
            && report.running > report.required
            && report.aligned > report.required
            && report.condition != quorum::Condition::IncompleteRoster,
        "Cannot confirm enough remaining validators for automatic maintenance. {}",
        report.summary()
    );
    Ok(())
}

fn stage(
    state: &EngineState,
    release: &RuntimeRelease,
    profile: &RuntimeCatalogProfile,
) -> Result<RuntimeInstallation> {
    let repo = &state.repository;
    let sha = crate::snapshots::normalize_sha256(&release.expected_sha256)?;
    if let Some(p) = repo
        .list_runtime_installations()?
        .into_iter()
        .find(|p| p.package_id == release.id)
    {
        ensure!(
            p.node_type == release.node_type
                && p.platform == release.platform
                && p.version == release.version
                && crate::snapshots::normalize_sha256(&p.sha256)? == sha,
            "This package ID is already bound to different contents. Review the release catalogue."
        );
        // apply_staged checks the actual file before any stop or binding change.
        return Ok(p);
    }
    let download = RuntimePackageManager::download_https(
        &release.download_request(),
        state.workspace_child_dir("runtimes/downloads"),
    )?;
    // An entry that publishes a signature is asking for its package to be
    // authenticated; an unattended upgrade has no operator to ask, so a
    // signature with no key to check it against stops the run.
    let signature = match release.signature_url.as_deref() {
        Some(url) => {
            let public_key = profile.ed25519_public_key.as_deref().context(
                "This release publishes a detached signature, but the catalogue profile has no Ed25519 public key to verify it with.",
            )?;
            let path = RuntimePackageManager::download_signature_https(
                url,
                state.workspace_child_dir("runtimes/downloads"),
                &release.file_name,
            )?;
            Some((path, public_key.to_string()))
        }
        None => None,
    };
    let manifest = release.manifest_for_source(&download.path, signature);
    // A fleet shares one immutable install per digest. Per-node directories
    // used to overwrite the one catalogue registration for the same ID.
    let root = state
        .workspace_child_dir("runtimes/installed/catalog")
        .join(sha);
    let package = RuntimePackageManager::install(&manifest, root)?;
    repo.register_scheduled_package(&package)?;
    Ok(package)
}

fn apply_staged(
    state: &EngineState,
    node: &NodeConfig,
    package: &RuntimeInstallation,
    policy: &RuntimeUpgradePolicy,
    profile: &RuntimeCatalogProfile,
    stop: &AtomicBool,
) -> Result<()> {
    let repo = &state.repository;
    let plan = Plan::for_operation(repo, node, package, "scheduled")?;
    let authorize = || -> Result<()> {
        ensure!(
            !stop.load(Ordering::Relaxed),
            "Maintenance cancelled during shutdown."
        );
        repo.allow_upgrade(node)?;
        check_policy(state, policy, profile)?;
        ensure!(
            repo.quarantined_runtime_spec(&node.id)?.is_none(),
            "Runtime is quarantined."
        );
        Ok(())
    };
    if node.status.is_stopped() {
        plan.apply_checked(repo, authorize, None)?;
        return Ok(());
    }
    ensure!(
        node.status.is_running() && node.pid.is_some(),
        "Node is not ready for a managed restart."
    );
    let prior=plan.prior_package(&repo.list_runtime_installations()?).cloned()
        .context("No unique registered fallback for this running node. Stop it manually and select a trusted package.")?;
    RuntimePackageManager::verify_installation(&prior)?;
    RuntimePackageManager::verify_installation(package)?;
    authorize()?;
    let baseline = review::capture(repo, node)?;
    authorize()?;
    lab_guard(state, node)?;
    ensure!(
        repo.node_by_name_or_id(&node.id)? == *node
            && Plan::for_operation(repo, node, package, "scheduled")? == plan,
        "Node or package inventory changed during staging."
    );
    let exit = crate::node_lifecycle::stop_for_upgrade(repo, &mut state.supervisor(), node)?;
    state.journal(
        node,
        EventKind::NodeStopped,
        exit.event_severity(),
        format!("Scheduled maintenance · {}", exit.operator_summary()),
    );
    if !exit.graceful || exit.forced || exit.exit_code != Some(0) {
        let stopped = repo.node_by_name_or_id(&node.id)?;
        plan.after_stop(&stopped)?;
        let message=format!("Unclean shutdown during maintenance ({}). Left stopped on the original runtime. Check chain data before starting.",exit.operator_summary());
        state.journal(
            node,
            EventKind::RuntimeApplied,
            EventSeverity::Critical,
            message.clone(),
        );
        // Pinning is a consequence of the unclean shutdown, not the conclusion.
        // A pin that cannot be written used to replace the Critical reason the
        // node was left stopped on its original runtime, so the caller was told
        // about a pin and not about the shutdown.
        if let Err(pin_error) =
            crate::core::runtime_change::PinChange::prepare(repo, &stopped, true)
                .and_then(|pin| pin.apply(repo))
        {
            log::error!(
                "Could not pin {} after an unclean shutdown: {pin_error:#}",
                node.id
            );
            anyhow::bail!("{message} The version could also not be pinned: {pin_error:#}")
        }
        anyhow::bail!("{message}")
    }
    activate_staged(state, &plan, &prior, Some(&baseline), authorize)
}

fn activate_staged(
    state: &EngineState,
    plan: &Plan,
    prior: &RuntimeInstallation,
    baseline: Option<&review::Baseline>,
    authorize: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let repo = &state.repository;
    let node = &plan.node;
    let package = &plan.target;
    let stopped = repo.node_by_name_or_id(&node.id)?;
    let after = plan.after_stop(&stopped)?;
    let receipt = match after.apply_checked(repo, authorize, baseline) {
        Ok(value) => value,
        Err(error) => {
            let restart = restart_verified(state, &stopped, prior, after.revision);
            return recovery_result(state, node, error, restart);
        }
    };
    let mut updated = stopped.clone();
    updated.binary_path.clone_from(&package.binary_path);
    updated.runtime_version.clone_from(&package.version);
    let revision = receipt["sequence"]
        .as_i64()
        .context("Missing version revision")?;
    if let Err(error) = restart_verified(state, &updated, package, Some(revision)) {
        let restart = (|| -> Result<()> {
            let failed = repo.node_by_name_or_id(&updated.id)?;
            ensure!(
                !failed.status.is_active() && failed.pid.is_none(),
                "Process exit not confirmed."
            );
            updated.status = failed.status;
            ensure!(failed == updated, "Node was edited during restart.");
            let restore = Plan::for_operation(repo, &failed, prior, "recovery")?;
            ensure!(
                restore.revision == Some(revision),
                "Version history has changed."
            );
            let reverted = restore.apply(repo)?;
            let mut restored = stopped.clone();
            restored.status = failed.status;
            restart_verified(state, &restored, prior, reverted["sequence"].as_i64())
        })();
        return recovery_result(state, node, error, restart);
    }
    Ok(())
}

fn restart_verified(
    state: &EngineState,
    expected: &NodeConfig,
    package: &RuntimeInstallation,
    revision: Option<i64>,
) -> Result<()> {
    let repo = &state.repository;
    RuntimePackageManager::verify_installation(package)?;
    ensure!(
        repo.list_runtime_installations()?.contains(package)
            && repo
                .runtime_changes(&expected.id)?
                .first()
                .map(|entry| entry.sequence)
                == revision
            && repo.node_by_name_or_id(&expected.id)? == *expected
            && expected.binary_path == package.binary_path
            && expected.runtime_version == package.version,
        "Runtime binding or package changed before restart."
    );
    launch_node(state, expected, LaunchAction::Start)?;
    Ok(())
}

fn recovery_result(
    state: &EngineState,
    node: &NodeConfig,
    error: anyhow::Error,
    restart: Result<()>,
) -> Result<()> {
    match restart {
        Ok(()) => anyhow::bail!("{error}. Prior runtime restarted. Check live health."),
        Err(failure) => {
            let message=crate::redaction::redact_multiline(&format!("Upgrade interrupted. {error}. Recovery failed. {failure}. Check process and database compatibility before starting manually."));
            state.journal(
                node,
                EventKind::RuntimeApplied,
                EventSeverity::Critical,
                message.clone(),
            );
            anyhow::bail!("{message}")
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/supervision/upgrade/staged.rs"]
mod staged;
