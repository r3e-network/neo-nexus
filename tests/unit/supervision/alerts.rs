use super::*;
use crate::{
    alerts::{AlertDeliveryReport, AlertDeliveryStatus, AlertRoutingPolicy},
    events::{EventSeverity as Level, NewRuntimeEvent},
    repository::RestoredRuntimeEvent,
};
use anyhow::Result;
use std::{
    io::{Read, Write},
    net::TcpListener,
};

fn policy(url: &str) -> AlertRoutingPolicy {
    AlertRoutingPolicy {
        enabled: true,
        webhook_url: Some(url.into()),
        ..Default::default()
    }
}
fn event(id: &str, level: Level) -> NewRuntimeEvent {
    NewRuntimeEvent {
        node_id: Some(id.into()),
        node_name: Some("node".into()),
        kind: EventKind::ConsensusWitnessChanged,
        severity: level,
        message: "test consensus status".into(),
    }
}
fn failure(id: i64) -> AlertDeliveryReport {
    AlertDeliveryReport {
        event_id: id,
        route_label: "generic".into(),
        target: "test".into(),
        status: AlertDeliveryStatus::Failed,
        http_status: Some(503),
        message: "temporary".into(),
    }
}

#[test]
fn outbox_is_atomic_scoped_prioritized_and_does_not_replay_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let repo = Repository::open(&path)?;
    repo.record_event(event("a", Level::Critical))?;
    let mut p = policy("http://127.0.0.1:1/test");
    p.kinds = vec![
        EventKind::ConsensusWitnessChanged,
        EventKind::NodeHealthChanged,
    ];
    p.node_ids = vec!["a".into(), "b".into()];
    repo.save_alert_routing_policy(p.clone())?;
    repo.restore_runtime_events(&[RestoredRuntimeEvent {
        occurred_at_unix: 1,
        event: event("a", Level::Critical),
    }])?;
    let mut out = event("a", Level::Critical);
    out.kind = EventKind::NodeExited;
    repo.record_event(out)?;
    let mut global = event("a", Level::Critical);
    global.node_id = None;
    repo.record_event(global)?;
    repo.record_event(event("ab", Level::Critical))?;
    repo.record_event(event("b", Level::Info))?;
    assert_eq!(repo.alert_summary(None)?.pending, 0);
    let db = rusqlite::Connection::open(&path)?;
    db.execute_batch(
        "BEGIN; INSERT INTO runtime_events(occurred_at_unix,node_id,kind,severity,message)
                    VALUES (1,'a','consensus-witness-changed','critical','rollback');ROLLBACK;",
    )?;
    assert_eq!(repo.alert_summary(None)?.pending, 0);
    let warning = repo.record_event(event("b", Level::Warning))?;
    let critical = repo.record_event(event("a", Level::Critical))?;
    let other = Repository::open(&path)?;
    assert_eq!(other.alert_summary(Some("a"))?.pending, 1);
    let a = repo.claim_alert(100)?.unwrap();
    let b = other.claim_alert(101)?.unwrap();
    assert_eq!((a.event.id, b.event.id), (critical.id, warning.id));
    assert!(repo.claim_alert(105)?.is_none());
    assert_eq!(other.alert_summary(None)?.in_flight, 2);
    repo.finish_alert(&a, failure(a.event.id), Some(8), 105)?;
    assert!(repo
        .finish_alert(&a, failure(a.event.id), Some(8), 105)
        .is_err());
    p.timeout_seconds = 10;
    repo.save_alert_routing_policy(p.clone())?;
    repo.prune_events_keep_recent(0)?;
    assert_eq!(other.alert_summary(None)?.next_retry, Some(113));
    assert!(other.claim_alert(112)?.is_none());
    let again = other.claim_alert(113)?.unwrap();
    assert_eq!(again.event.id, critical.id);
    other.finish_alert(&again, failure(critical.id), Some(1), 114)?;
    assert_eq!(other.alert_summary(None)?.next_retry, Some(144));
    let last = other.claim_alert(144)?.unwrap();
    other.finish_alert(&last, failure(last.event.id), Some(60), 145)?;
    assert_eq!(other.alert_summary(None)?.pending, 1);
    // A crash after a claim cannot cause a duplicate POST.
    assert!(other.claim_alert(180)?.is_none());
    assert_eq!(other.alert_summary(None)?.pending, 0);
    assert!(other.list_alert_deliveries(1)?[0]
        .message
        .contains("unknown"));
    assert!(other
        .finish_alert(&b, failure(b.event.id), None, 181)
        .is_err());
    Ok(())
}

#[test]
fn changing_route_never_redirects_older_jobs_or_retries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (state, n) = log_collection_state(dir.path());
    let repo = &state.repository;
    let mut p = policy("http://127.0.0.1:1/first");
    repo.save_alert_routing_policy(p.clone())?;
    repo.record_event(event(&n.id, Level::Warning))?;
    let a = repo.claim_alert(100)?.unwrap();
    repo.record_event(event(&n.id, Level::Warning))?;
    p.webhook_url = Some("http://127.0.0.1:1/other".into());
    repo.save_alert_routing_policy(p)?;
    assert_eq!(
        repo.list_alert_deliveries(1)?[0].status,
        AlertDeliveryStatus::Skipped
    );
    repo.finish_alert(&a, failure(a.event.id), Some(1), 110)?;
    assert!(repo.claim_alert(120)?.is_none());
    assert_eq!(repo.alert_summary(None)?.pending, 0);
    Ok(())
}

#[test]
fn narrowing_does_not_discard_eligible_jobs_or_revive_excluded_ones() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("db"))?;
    let mut p = policy("http://127.0.0.1:1/first");
    repo.save_alert_routing_policy(p.clone())?;
    repo.record_event(event("a", Level::Critical))?;
    let a = repo.claim_alert(100)?.unwrap();
    let b = repo.record_event(event("b", Level::Critical))?;
    repo.record_event(event("b", Level::Warning))?;
    p.node_ids = vec!["b".into()];
    p.min_severity = Level::Critical;
    repo.save_alert_routing_policy(p.clone())?;
    p.node_ids.clear();
    repo.save_alert_routing_policy(p)?;
    repo.finish_alert(&a, failure(a.event.id), Some(1), 110)?;
    assert_eq!(repo.alert_summary(None)?.pending, 1);
    assert_eq!(repo.claim_alert(120)?.unwrap().event.id, b.id);
    Ok(())
}

fn accept(listener: &TcpListener) -> Result<std::net::TcpStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        match listener.accept() {
            Ok((socket, _)) => {
                socket.set_nonblocking(false)?;
                socket.set_read_timeout(Some(Duration::from_secs(8)))?;
                use std::io::BufRead;
                let mut reader = std::io::BufReader::new(&socket);
                let mut bytes = 0usize;
                loop {
                    let mut line = String::new();
                    anyhow::ensure!(reader.read_line(&mut line)? > 0, "missing request");
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        bytes = v.trim().parse()?;
                    }
                }
                anyhow::ensure!(bytes < 65536, "unexpectedly large request");
                reader.read_exact(&mut vec![0; bytes])?;
                return Ok(socket);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(25))
            }
            Err(e) => return Err(e.into()),
        }
    }
}
#[test]
fn outbox_retry_after_is_persisted_and_never_copies_provider_body() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("workspace.db");
    let repo = Repository::open(&path)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    repo.save_alert_routing_policy(policy(&format!(
        "http://{}/provider-path",
        listener.local_addr()?
    )))?;
    let server = thread::spawn(move || -> Result<()> {
        let mut first = accept(&listener)?;
        first.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 61\r\nContent-Length: 15\r\nConnection: close\r\n\r\nprivate-content")?;
        drop(first);
        let mut second = accept(&listener)?;
        second.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")?;
        Ok(())
    });
    repo.record_event(event("a", Level::Critical))?;
    let send = |repo: &Repository, t| -> Result<()> {
        let c = repo.claim_alert(t)?.unwrap();
        let mut retry = None;
        let a = crate::alerts::dispatch_webhook(&c.policy, &c.event, "test", &mut retry);
        repo.finish_alert(&c, a, retry, t)
    };
    send(&repo, 100)?;
    assert_eq!(repo.alert_summary(None)?.next_retry, Some(161));
    let prior = repo.list_alert_deliveries(1)?.remove(0);
    assert_eq!(prior.http_status, Some(429));
    assert!(!prior.message.contains("private-content") && !prior.target.contains("provider-path"));
    let reopened = Repository::open(&path)?;
    reopened.record_event(event("b", Level::Critical))?;
    assert!(reopened.claim_alert(160)?.is_none());
    send(&reopened, 161)?;
    server.join().unwrap()?;
    assert_eq!(
        repo.list_alert_deliveries(1)?[0].status,
        AlertDeliveryStatus::Delivered
    );
    assert_eq!(repo.alert_summary(Some("a"))?.pending, 0);
    assert_eq!(
        repo.claim_alert(162)?.unwrap().event.node_id.as_deref(),
        Some("b")
    );
    let result = crate::web::alert_status::report(&repo, Some("a"))?;
    assert_eq!(result["failed"], 0);
    assert_eq!(result["delivered"], 1);
    Ok(())
}

#[test]
fn watchdog_recovers_a_crash_while_webhook_is_still_waiting() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (state, n) = log_collection_state(dir.path());
    let repo = &state.repository;
    let binary = crate::stub_runtime::crashing_late_runtime_binary();
    let node = repo.rebind_node_runtime(&n.id, binary, vec![])?;
    repo.save_watchdog_policy(RestartPolicy::with_enabled(
        true,
        2,
        Duration::from_secs(1),
        Duration::from_secs(2),
    ))?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let mut p = policy(&format!("http://{}/wait", listener.local_addr()?));
    p.kinds = vec![EventKind::ConsensusWitnessChanged];
    p.timeout_seconds = 30;
    repo.save_alert_routing_policy(p)?;
    repo.record_event(event(&n.id, Level::Critical))?;
    let engine = Engine::start(state.clone())?;
    let mut held = accept(&listener)?;
    launch_node(&state, &node, LaunchAction::Start)?;
    let first = repo.node_by_name_or_id(&node.id)?.pid;
    let start = Instant::now();
    let mut recovered = false;
    while start.elapsed() < Duration::from_secs(18) {
        let events = repo.list_recent_events(20)?;
        if events
            .iter()
            .any(|e| e.kind == EventKind::WatchdogRestarted)
        {
            recovered = repo
                .node_by_name_or_id(&node.id)?
                .pid
                .is_some_and(|pid| Some(pid) != first);
            break;
        }
        thread::sleep(Duration::from_millis(75));
    }
    let in_flight = repo.alert_summary(None)?.in_flight;
    let attempts = repo.list_alert_deliveries(2)?;
    eprintln!(
        "Observed recovery in {:?} with {in_flight} pending HTTP response(s)",
        start.elapsed()
    );
    held.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")?;
    drop(held);
    drop(engine);
    state.shutdown_owned()?;
    assert!(recovered);
    assert_eq!(in_flight, 1);
    assert!(attempts.is_empty());
    assert_eq!(
        repo.list_alert_deliveries(1)?[0].status,
        AlertDeliveryStatus::Delivered
    );
    Ok(())
}

#[test]
fn stale_remote_response_cannot_create_an_alert_after_profile_change() -> Result<()> {
    use crate::federation::{NewRemoteServerProfile, RemoteProbeStatus, RemoteServerProbeReport};
    let dir = tempfile::tempdir()?;
    let (state, _) = log_collection_state(dir.path());
    let repo = &state.repository;
    let profile = repo.create_remote_server(NewRemoteServerProfile {
        name: "original".into(),
        base_url: "http://127.0.0.1:10101".into(),
        ..Default::default()
    })?;
    let r = RemoteServerProbeReport {
        profile_id: profile.id.clone(),
        profile_name: profile.name.clone(),
        base_url: profile.base_url.clone(),
        checked_at_unix: 20,
        status: RemoteProbeStatus::Unreachable,
        total_nodes: None,
        running_nodes: None,
        syncing_nodes: None,
        error_nodes: None,
        total_blocks: None,
        total_peers: None,
        public_node_count: None,
        message: "offline".into(),
    };
    repo.set_remote_server_enabled(&profile.id, false)?;
    repo.finish_remote_probe(&profile, &r)?;
    assert!(repo.latest_remote_server_probe(&profile.id)?.is_none());
    assert!(repo.list_recent_events(10)?.is_empty());
    let profile = repo.set_remote_server_enabled(&profile.id, true)?;
    repo.finish_remote_probe(&profile, &r)?;
    repo.finish_remote_probe(&profile, &r)?;
    let mut delayed = r;
    delayed.checked_at_unix = 10;
    delayed.status = RemoteProbeStatus::Healthy;
    repo.finish_remote_probe(&profile, &delayed)?;
    assert_eq!(repo.list_recent_events(10)?.len(), 1);
    assert_eq!(
        repo.latest_remote_server_probe(&profile.id)?
            .unwrap()
            .status,
        RemoteProbeStatus::Unreachable
    );
    delayed.checked_at_unix = 21;
    repo.finish_remote_probe(&profile, &delayed)?;
    assert_eq!(repo.list_recent_events(10)?.len(), 2);
    Ok(())
}
#[test]
fn upgrading_an_active_v20_route_only_enqueues_future_events() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("db");
    let repo = Repository::open(&path)?;
    let saved = policy("http://127.0.0.1:1/test");
    repo.save_alert_routing_policy(saved.clone())?;
    rusqlite::Connection::open(&path)?.execute_batch(
        "DROP TRIGGER enqueue_runtime_alert;
         DROP VIEW eligible_alert_events;
         DROP TABLE alert_cooldown;
         DROP TABLE alert_outbox;
         PRAGMA user_version=20;",
    )?;
    let old = repo.record_event(event("a", Level::Critical))?;
    let migrated = Repository::open(&path)?;
    assert_eq!(migrated.load_alert_routing_policy()?, saved);
    assert_eq!(migrated.list_recent_events(1)?[0].id, old.id);
    assert!(migrated.claim_alert(100)?.is_none());
    let new = migrated.record_event(event("a", Level::Critical))?;
    assert_eq!(migrated.claim_alert(101)?.unwrap().event.id, new.id);
    Ok(())
}

#[test]
fn workspace_alert_report_does_not_call_a_node_scoped_policy_enabled() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("db"))?;
    let mut p = policy("http://127.0.0.1:1/scoped");
    p.node_ids = vec!["a".into()];
    repo.save_alert_routing_policy(p)?;
    let workspace = crate::web::alert_status::report(&repo, None)?;
    assert_eq!(workspace["enabled"], false, "{workspace}");
    assert_eq!(
        workspace["kind_scope"]["node-health-changed"], false,
        "{workspace}"
    );
    assert!(
        workspace["summary"]
            .as_str()
            .is_some_and(|text| text.contains("仅投递指定节点，工作区级事件不投递")),
        "{workspace}"
    );
    assert!(
        !workspace["summary"]
            .as_str()
            .is_some_and(|text| text.contains("均已纳入")),
        "{workspace}"
    );
    let covered = crate::web::alert_status::report(&repo, Some("a"))?;
    assert_eq!(covered["enabled"], true, "{covered}");
    assert_eq!(
        covered["kind_scope"]["node-health-changed"], true,
        "{covered}"
    );
    assert!(
        covered["summary"]
            .as_str()
            .is_some_and(|text| text.contains("均已纳入")),
        "{covered}"
    );
    let outside = crate::web::alert_status::report(&repo, Some("b"))?;
    assert_eq!(outside["enabled"], false, "{outside}");
    assert!(
        outside["summary"]
            .as_str()
            .is_some_and(|text| text.contains("当前节点不在投递范围内")),
        "{outside}"
    );
    Ok(())
}
