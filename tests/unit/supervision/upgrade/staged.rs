use super::*;
use crate::supervision::state::LoopState;
use crate::supervision::upgrade::PendingFleetJournal;
use crate::{
    repository::Repository,
    signing::SignerRegistry,
    types::{Network, NewNode, NodeType},
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use ed25519_dalek::{Signer, SigningKey};
use std::fs;

/// Launch ports are handed out once per workspace.
///
/// `launch_port_checks` decides whether a port is free by binding it, so two
/// tests that share a port race: whichever probes second sees the first one
/// listener and the launch is refused as `readiness blocked` before it ever
/// reaches the check the test was written for. That reads as an unrelated
/// failure in whichever test lost, which is how a changed-file launch check
/// came to fail on a message about ports.
static NEXT_LAUNCH_PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(21202);

fn setup(
    root: &std::path::Path,
) -> Result<(
    EngineState,
    RuntimeUpgradePolicy,
    RuntimeCatalogProfile,
    RuntimeInstallation,
)> {
    let repository = Repository::open(root.join("workspace.db"))?;
    let package = |id: &str, version: &str| -> Result<RuntimeInstallation> {
        let path = root.join(id);
        fs::write(&path, id)?;
        let p = RuntimeInstallation {
            package_id: id.into(),
            label: id.into(),
            version: version.into(),
            node_type: NodeType::NeoRs,
            platform: RuntimePlatform::current(),
            binary_path: path,
            bytes: id.len() as u64,
            sha256: crate::snapshots::sha256_bytes(id.as_bytes()),
            signature_verified: false,
            signer_public_key: None,
            installed_at_unix: 1,
        };
        repository.upsert_runtime_installation(&p)?;
        Ok(p)
    };
    let old = package("old-rs", "0.20.0")?;
    let new = package("new-rs", "0.24.0")?;
    let base = NEXT_LAUNCH_PORT.fetch_add(4, std::sync::atomic::Ordering::Relaxed);
    for port in [base, base + 2] {
        repository.create_node(NewNode {
            name: format!("worker-{port}"),
            node_type: old.node_type,
            network: Network::Testnet,
            binary_path: old.binary_path.clone(),
            args: vec!["--custom".into()],
            runtime_version: old.version.clone(),
            storage_engine: old.node_type.default_storage_engine(),
            rpc_port: port,
            p2p_port: port + 1,
            ws_port: None,
        })?;
    }
    let catalog=serde_json::json!({"schema_version":1,"releases":[{
        "id":new.package_id,"label":new.label,"node_type":"neo-rs","version":new.version,
        "platform":{"os":new.platform.os,"arch":new.platform.arch},
        "url":"https://downloads.example.com/neo-node","file_name":"neo-node","executable_name":"neo-node",
        "expected_sha256":new.sha256
    }]}).to_string();
    let key = SigningKey::from_bytes(&[72; 32]);
    let file = root.join("catalog.json");
    let sig = root.join("catalog.sig");
    fs::write(&file, &catalog)?;
    fs::write(
        &sig,
        STANDARD.encode(key.sign(catalog.as_bytes()).to_bytes()),
    )?;
    let profile = RuntimeCatalogProfile {
        id: "local".into(),
        label: "staging".into(),
        source: file.display().to_string(),
        signature_source: Some(sig.display().to_string()),
        ed25519_public_key: Some(STANDARD.encode(key.verifying_key().to_bytes())),
        max_bytes: RuntimePackageManager::DEFAULT_CATALOG_MAX_BYTES,
        enabled: true,
        last_loaded_at_unix: Some(2),
        last_signature_verified: Some(true),
        last_bytes: None,
    };
    repository.upsert_runtime_catalog_profile(&profile)?;
    let policy = RuntimeUpgradePolicy {
        enabled: true,
        catalog_profile_id: Some(profile.id.clone()),
        require_signed_catalog: true,
        max_nodes_per_run: 2,
        ..RuntimeUpgradePolicy::disabled()
    };
    repository.save_runtime_upgrade_policy(&policy)?;
    let state = EngineState {
        repository,
        data_dir: root.into(),
        supervisor: Default::default(),
        signer_registry: SignerRegistry::empty(),
        metrics: Default::default(),
    };
    Ok((state, policy, profile, new))
}

#[test]
fn signed_upgrade_reuses_verified_package_and_preserves_each_binding() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _, _, new) = setup(root.path())?;
    let repo = &state.repository;
    LoopState::bootstrap(&state).probe_runtime_upgrade(&state);
    let p = repo.load_runtime_upgrade_policy()?;
    assert!(p.last_applied_at_unix.is_some());
    assert_eq!(p.last_checked_at_unix, p.last_applied_at_unix);
    assert_eq!(repo.list_runtime_installations()?.len(), 2);
    for n in repo.list_nodes()? {
        assert_eq!(n.binary_path, new.binary_path);
        assert!(n.status.is_stopped());
        assert_eq!(n.args, ["--custom"]);
        let h = crate::core::runtime_change::history(repo, &n, false)?;
        assert_eq!(h["current"]["signature_verified"], false);
        assert_eq!(h["changes"][0]["operation"], "scheduled");
        assert_eq!(h["rollback_candidate"]["package_id"], "old-rs");
        Plan::prepare(repo, &n, None)?.apply(repo)?;
        assert_eq!(repo.node_by_name_or_id(&n.id)?.runtime_version, "0.20.0");
    }
    Ok(())
}

#[test]
fn failed_or_stale_verification_never_advances_the_upgrade_wave() -> Result<()> {
    for reason in [
        "unsigned",
        "bad signature",
        "damaged file",
        "changed registration",
        "disabled",
    ] {
        let root = tempfile::tempdir()?;
        let (state, _, mut profile, mut new) = setup(root.path())?;
        let repo = &state.repository;
        match reason {
            "unsigned" => {
                profile.signature_source = None;
                profile.ed25519_public_key = None;
            }
            "bad signature" => fs::write(
                profile.signature_source.as_ref().unwrap(),
                STANDARD.encode([0; 64]),
            )?,
            "damaged file" => fs::write(&new.binary_path, "bad-rs")?,
            "changed registration" => {
                fs::write(&new.binary_path, "bad-rs")?;
                new.sha256 = crate::snapshots::sha256_bytes(b"bad-rs");
                repo.upsert_runtime_installation(&new)?;
            }
            _ => profile.enabled = false,
        }
        repo.upsert_runtime_catalog_profile(&profile)?;
        LoopState::bootstrap(&state).probe_runtime_upgrade(&state);
        let p = repo.load_runtime_upgrade_policy()?;
        assert!(p.last_checked_at_unix.is_some(), "{reason}");
        assert!(p.last_applied_at_unix.is_none(), "{reason}");
        for n in repo.list_nodes()? {
            assert_eq!(n.runtime_version, "0.20.0", "{reason}");
            assert!(repo.runtime_changes(&n.id)?.is_empty());
        }
    }
    Ok(())
}

#[test]
fn cancelled_upgrade_cannot_change_a_binding_or_overwrite_new_settings() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (state, policy, profile, new) = setup(root.path())?;
    let repo = &state.repository;
    let node = repo.list_nodes()?.remove(0);
    let plan = Plan::for_operation(repo, &node, &new, "scheduled")?;
    let mut edited = node.clone();
    edited.args.clear();
    assert!(plan.after_stop(&edited).is_err());
    repo.save_runtime_upgrade_policy(&RuntimeUpgradePolicy::disabled())?;
    assert!(apply_staged(
        &state,
        &node,
        &new,
        &policy,
        &profile,
        &AtomicBool::new(false)
    )
    .is_err());
    assert!(!repo.finish_runtime_upgrade_pass(&policy, now(), true)?);
    assert!(!repo.load_runtime_upgrade_policy()?.enabled);
    assert_eq!(repo.node_by_name_or_id(&node.id)?, node);
    assert!(repo.register_scheduled_package(&new).is_err());
    Ok(())
}

use crate::stub_runtime;

#[test]
fn rejected_start_recovers_verified_process_and_pins_the_previous_version() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (state, policy, profile, mut target) = setup(root.path())?;
    let repo = &state.repository;
    let mut old = repo
        .list_runtime_installations()?
        .into_iter()
        .find(|p| p.package_id == "old-rs")
        .unwrap();
    old.binary_path = stub_runtime::stub_runtime_binary();
    target.binary_path = stub_runtime::rejecting_runtime_binary();
    for p in [&mut old, &mut target] {
        (p.sha256, p.bytes) = crate::snapshots::sha256_file(&p.binary_path)?;
        repo.upsert_runtime_installation(p)?;
    }
    let id = repo.list_nodes()?.remove(0).id;
    let node = repo.rebind_node_runtime(&id, old.binary_path.clone(), vec![])?;
    launch_node(&state, &node, LaunchAction::Start)?;
    let running = repo.node_by_name_or_id(&id)?;
    let plan = Plan::for_operation(repo, &running, &target, "scheduled")?;
    // The sleeping fixture has no graceful exit handler. Disconnect its
    // test process explicitly and exercise the post-stop activation stage.
    crate::supervision::stop_node(&state, &running)?;
    let error = activate_staged(&state, &plan, &old, None, || {
        check_policy(&state, &policy, &profile)
    })
    .unwrap_err();
    let recovered = repo.node_by_name_or_id(&id)?;
    let history = repo.runtime_changes(&id)?;
    // A changed registration must not kill the restored process on restart.
    old.sha256 = "0".repeat(64);
    repo.upsert_runtime_installation(&old)?;
    let warning = launch_node(&state, &recovered, LaunchAction::Restart).unwrap_err();
    let unchanged = repo.node_by_name_or_id(&id)?;
    let alive = crate::supervisor::process_is_live(recovered.pid.unwrap());
    state.shutdown_owned()?;
    assert!(warning.to_string().contains("版本历史"), "{warning}");
    assert_eq!(unchanged, recovered);
    assert!(alive);
    assert!(
        error.to_string().contains("Prior runtime restarted"),
        "{error}"
    );
    assert!(recovered.status.is_running());
    assert_eq!(recovered.binary_path, old.binary_path);
    assert_ne!(recovered.pid, running.pid);
    assert_eq!(history.len(), 2);
    assert!(history[0].current);
    assert_eq!(history[0].record.operation, "recovery");
    assert_eq!(repo.runtime_pin(&id)?.unwrap().reason, "recovery");
    Ok(())
}

#[test]
fn pinned_node_neither_consumes_a_wave_nor_accepts_a_prepared_upgrade() -> Result<()> {
    use crate::core::runtime_change::PinChange;
    let root = tempfile::tempdir()?;
    let (state, mut policy, _, new) = setup(root.path())?;
    let repo = &state.repository;
    policy.max_nodes_per_run = 1;
    repo.save_runtime_upgrade_policy(&policy)?;
    let nodes = repo.list_nodes()?;
    let first = &nodes[0];
    let plan = Plan::for_operation(repo, first, &new, "scheduled")?;
    PinChange::prepare(repo, first, true)?.apply(repo)?;
    assert!(plan.apply(repo).is_err());
    assert_eq!(
        run(
            &state,
            &policy,
            &AtomicBool::new(false),
            &mut PendingFleetJournal::default()
        )?,
        1
    );
    assert_eq!(repo.node_by_name_or_id(&first.id)?, *first);
    assert_eq!(
        repo.node_by_name_or_id(&nodes[1].id)?.binary_path,
        new.binary_path
    );
    PinChange::prepare(repo, first, false)?.apply(repo)?;
    assert_eq!(
        run(
            &state,
            &policy,
            &AtomicBool::new(false),
            &mut PendingFleetJournal::default()
        )?,
        1
    );
    assert_eq!(
        repo.node_by_name_or_id(&first.id)?.binary_path,
        new.binary_path
    );
    Ok(())
}

#[test]
fn version_log_is_bounded_and_external_rebind_invalidates_undo() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _, _, _) = setup(root.path())?;
    let repo = &state.repository;
    let mut node = repo.list_nodes()?.remove(0);
    let stale = Plan::prepare(repo, &node, Some("new-rs"))?;
    for _ in 0..17 {
        for id in ["new-rs", "old-rs"] {
            Plan::prepare(repo, &node, Some(id))?.apply(repo)?;
            node = repo.node_by_name_or_id(&node.id)?;
        }
    }
    assert!(stale.apply(repo).is_err());
    let entries = repo.runtime_changes(&node.id)?;
    assert_eq!(entries.len(), 32);
    assert_eq!(entries.iter().filter(|e| e.current).count(), 1);
    assert_eq!(entries.last().unwrap().sequence, 3);
    repo.rebind_node_runtime(&node.id, root.path().join("other"), vec![])?;
    let back = repo.rebind_node_runtime(&node.id, node.binary_path.clone(), node.args.clone())?;
    assert!(!repo.runtime_changes(&back.id)?[0].current);
    assert!(Plan::prepare(repo, &back, None).is_err());
    Ok(())
}

#[test]
fn changed_file_after_switch_cannot_launch_or_leave_a_starting_lease() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _, _, mut new) = setup(root.path())?;
    let repo = &state.repository;
    let old = repo.list_nodes()?.remove(0);
    new.binary_path = root.path().join("fixture.exe");
    fs::copy(stub_runtime::stub_runtime_binary(), &new.binary_path)?;
    (new.sha256, new.bytes) = crate::snapshots::sha256_file(&new.binary_path)?;
    repo.upsert_runtime_installation(&new)?;
    Plan::selected(repo, &old, &new)?.apply(repo)?;
    let node = repo.node_by_name_or_id(&old.id)?;
    fs::copy(stub_runtime::rejecting_runtime_binary(), &new.binary_path)?;
    let error = launch_node(&state, &node, LaunchAction::Start).unwrap_err();
    assert!(error.to_string().contains("SHA-256"), "{error}");
    assert_eq!(repo.node_by_name_or_id(&node.id)?, node);
    Ok(())
}

#[test]
fn automatic_stop_refuses_force_and_keeps_the_live_process_owned() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _, _, _) = setup(root.path())?;
    let repo = &state.repository;
    *state.supervisor() =
        crate::supervisor::ProcessSupervisor::with_stop_grace_period(std::time::Duration::ZERO);
    let id = repo.list_nodes()?.remove(0).id;
    let node = repo.rebind_node_runtime(&id, stub_runtime::stub_runtime_binary(), vec![])?;
    launch_node(&state, &node, LaunchAction::Start)?;
    let running = repo.node_by_name_or_id(&id)?;
    let error = crate::node_lifecycle::stop_for_upgrade(repo, &mut state.supervisor(), &running)
        .unwrap_err();
    let after = repo.node_by_name_or_id(&id)?;
    let owned = state.supervisor().is_managing(&id);
    let alive = crate::supervisor::process_is_live(running.pid.unwrap());
    state.shutdown_owned()?;
    assert!(error.to_string().contains("graceful"), "{error}");
    assert!(alive && owned);
    assert_eq!(running, after);
    Ok(())
}

#[test]
fn next_check_obeys_wave_delay_interval_and_cross_midnight_window() {
    let hour = 3600;
    let mut p = RuntimeUpgradePolicy::disabled();
    assert_eq!(p.next_check_at(0), None);
    p.enabled = true;
    p.maintenance_window_enabled = true;
    p.maintenance_window_start_minute_utc = 23 * 60;
    p.maintenance_window_end_minute_utc = 2 * 60;
    p.interval_minutes = 60;
    p.wave_delay_minutes = 180;
    assert_eq!(p.next_check_at(2 * hour), Some(23 * hour));
    p = p.with_applied_at(23 * hour);
    assert_eq!(p.next_check_at(24 * hour), Some(47 * hour));
    assert!(!p.is_due(47 * hour - 1));
    assert!(p.is_due(47 * hour));
    p.wave_delay_minutes = 30;
    assert_eq!(p.next_check_at(23 * hour), Some(24 * hour));
    p.last_checked_at_unix = Some(u64::MAX);
    assert_eq!(p.next_check_at(0), None);
}

/// Removing a registration is not only a bookkeeping change: the launch check
/// resolves a node's recorded version switch against the registered packages,
/// so a node bound to the removed package refuses to start until the release is
/// registered again. The confirmation page asks this in advance.
#[test]
fn removing_a_registration_is_predicted_to_block_a_bound_node_start() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (state, _, _, _) = setup(root.path())?;
    let repo = &state.repository;
    let mut nodes = repo.list_nodes()?;
    let unbound = nodes.remove(1);
    let bound = nodes.remove(0);
    Plan::prepare(repo, &bound, Some("new-rs"))?.apply(repo)?;
    let bound = repo.node_by_name_or_id(&bound.id)?;
    let refused = crate::core::runtime_change::start_would_be_refused_without;
    assert!(refused(repo, &bound, "new-rs")?);
    assert!(!refused(repo, &bound, "old-rs")?);
    assert!(!refused(repo, &unbound, "new-rs")?);
    Ok(())
}

#[test]
fn malformed_policy_values_cannot_silently_relax_maintenance_constraints() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("policy.db");
    let repo = Repository::open(&path)?;
    let db = rusqlite::Connection::open(&path)?;
    let policy = RuntimeUpgradePolicy {
        enabled: true,
        catalog_profile_id: Some("releases".into()),
        maintenance_window_enabled: true,
        ..RuntimeUpgradePolicy::disabled()
    };
    for key in [
        "require_signed_catalog",
        "maintenance_window.enabled",
        "maintenance_window.start_minute_utc",
        "max_nodes_per_run",
        "last_checked_at_unix",
    ] {
        repo.save_runtime_upgrade_policy(&policy)?;
        assert_eq!(repo.load_runtime_upgrade_policy()?, policy);
        db.execute(
            "UPDATE workspace_settings SET value='invalid' WHERE key=?1",
            [format!("runtime_upgrade.{key}")],
        )?;
        assert!(repo.load_runtime_upgrade_policy().is_err());
        assert!(repo
            .finish_runtime_upgrade_pass(&policy, 120, true)
            .is_err());
    }
    Ok(())
}

/// Two workspaces built in the same run must not share launch ports. The
/// readiness check probes each port by binding it, so shared ports let one
/// test refuse another test launch as blocked — and the refusal arrives before
/// the check that test was written for, so the failure names the wrong thing.
#[test]
fn two_workspaces_in_one_run_do_not_share_launch_ports() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let (first_state, _, _, _) = setup(first.path())?;
    let (second_state, _, _, _) = setup(second.path())?;

    let ports = |state: &EngineState| -> Result<std::collections::BTreeSet<u16>> {
        Ok(state
            .repository
            .list_nodes()?
            .iter()
            .flat_map(|node| [Some(node.rpc_port), Some(node.p2p_port), node.ws_port])
            .flatten()
            .filter(|port| *port != 0)
            .collect())
    };
    let overlap: Vec<u16> = ports(&first_state)?
        .intersection(&ports(&second_state)?)
        .copied()
        .collect();
    assert!(
        overlap.is_empty(),
        "two workspaces in one run share launch ports {overlap:?}"
    );
    Ok(())
}
