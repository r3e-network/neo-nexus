use super::*;
use crate::{
    federation::RemoteFederationMonitorPolicy as Policy, supervision::tests::log_collection_state,
};

fn profile(id: &str, name: &str, enabled: bool) -> RemoteServerProfile {
    RemoteServerProfile {
        id: id.into(),
        name: name.into(),
        base_url: format!("https://{id}.invalid"),
        description: String::new(),
        enabled,
        created_at_unix: 1,
        updated_at_unix: 1,
    }
}

// Only select the next target. This fixture never runs a network probe.
#[test]
fn federation_snapshot_keeps_inventory_order_and_selects_one_due_profile() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (state, _) = log_collection_state(dir.path());
    let repo = &state.repository;
    let mut federation = Federation::default();
    assert_eq!(
        repo.federation_monitor_snapshot()?,
        (Policy::enabled_default(), vec![])
    );
    let mut a = profile("a", "alpha", true);
    let b = profile("b", "ALPHA", true);
    let inactive = profile("c", "Abc", false);
    for p in [&b, &inactive, &a] {
        repo.upsert_remote_server_profile(p)?;
    }
    let (_, ordered) = repo.federation_monitor_snapshot()?;
    assert_eq!(ordered, repo.list_remote_servers()?);
    assert_eq!(ordered, [a.clone(), b.clone(), inactive]);
    assert_eq!(federation.next_profile(&state), Some(a.clone()));
    assert_eq!(federation.last.len(), 1);
    assert_eq!(federation.next_profile(&state), Some(b.clone()));
    assert_eq!(federation.next_profile(&state), None);

    let now = Instant::now();
    federation.last.get_mut("a").unwrap().0 = now - Duration::from_secs(35);
    federation.last.get_mut("b").unwrap().0 = now - Duration::from_secs(45);
    assert_eq!(federation.next_profile(&state), None);
    repo.save_remote_federation_monitor_policy(Policy {
        enabled: true,
        interval_seconds: 30,
    })?;
    assert_eq!(federation.next_profile(&state), Some(b));
    assert_eq!(federation.next_profile(&state), Some(a.clone()));
    a.base_url = "https://new.invalid".into();
    repo.upsert_remote_server_profile(&a)?;
    assert_eq!(federation.next_profile(&state), Some(a.clone()));
    a.enabled = false;
    repo.upsert_remote_server_profile(&a)?;
    assert_eq!(federation.next_profile(&state), None);
    assert!(!federation.last.contains_key("a"));
    repo.delete_remote_server("b")?;
    assert_eq!(federation.next_profile(&state), None);
    assert!(federation.last.is_empty());
    Ok(())
}

#[test]
fn disabled_or_failed_federation_reads_leave_the_schedule_alone() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (state, _) = log_collection_state(dir.path());
    let repo = &state.repository;
    let mut federation = Federation::default();
    let a = profile("a", "alpha", true);
    repo.upsert_remote_server_profile(&a)?;
    assert_eq!(federation.next_profile(&state), Some(a));
    let before = federation.last.clone();
    let off = Policy {
        enabled: false,
        interval_seconds: 60,
    };
    repo.save_remote_federation_monitor_policy(off)?;
    let db = rusqlite::Connection::open(dir.path().join("workspace.db"))?;
    db.execute("ALTER TABLE remote_servers RENAME TO offline_profiles", [])?;
    assert_eq!(repo.federation_monitor_snapshot()?, (off, vec![]));
    assert_eq!(federation.next_profile(&state), None);
    assert_eq!(federation.last, before);
    repo.save_remote_federation_monitor_policy(Policy::enabled_default())?;
    assert!(repo.federation_monitor_snapshot().is_err());
    assert_eq!(federation.next_profile(&state), None);
    assert_eq!(federation.last, before);
    db.execute("ALTER TABLE offline_profiles RENAME TO remote_servers", [])?;
    db.execute("UPDATE remote_servers SET description=x'ff'", [])?;
    assert!(repo.federation_monitor_snapshot().is_err());
    assert_eq!(federation.next_profile(&state), None);
    assert_eq!(federation.last, before);
    db.execute("UPDATE remote_servers SET description='recovered'", [])?;
    assert_eq!(
        repo.federation_monitor_snapshot()?.1[0].description,
        "recovered"
    );
    assert_eq!(federation.next_profile(&state), None);
    assert_eq!(federation.last, before);
    Ok(())
}
