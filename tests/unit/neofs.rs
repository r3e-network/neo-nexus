use super::*;
use crate::events::RuntimeEventFilter;

// Gauge names reproduced with github.com/nspcc-dev/neofs-node/pkg/metrics v0.59.0.
const SAMPLE: &str = "neofs_ir_state_epoch 1515
neofs_ir_state_health 4
neofs_node_state_epoch 1516
neofs_node_state_health 2
neofs_node_state_policer_consistency_state 1
neofs_node_state_policer_optimal_placement 1
";

#[test]
fn upstream_metrics_and_invalid_or_incomplete_samples() -> Result<()> {
    let sample = parse(SAMPLE, false)?;
    assert_eq!(sample.health, "ready");
    assert_eq!(sample.consistent, Some(true));
    assert_eq!(sample.epoch, 1516);
    let ir = parse(SAMPLE, true)?;
    assert_eq!(ir.health, "initializing network");
    assert_eq!(ir.epoch, 1515);
    assert_eq!(ir.optimal, None);
    for s in [
        "",
        "neofs_node_state_epoch 20",
        "neofs_node_state_epoch -5\nneofs_node_state_health 2",
        "neofs_node_state_epoch 2.5\nneofs_node_state_health 2",
        "neofs_node_state_epoch NaN\nneofs_node_state_health 2",
        "neofs_node_state_epoch 1\nneofs_node_state_health 4",
    ] {
        assert!(parse(s, false).is_err());
    }
    assert!(parse(&format!("{SAMPLE}neofs_node_state_epoch 1"), false).is_err());
    Ok(())
}

fn metrics_once(
    listener: &std::net::TcpListener,
    status: u16,
    headers: &str,
    body: &str,
) -> JoinHandle<()> {
    use std::io::Write;
    let listener = listener.try_clone().unwrap();
    let response = format!(
        "HTTP/1.1 {status} Fixture\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 1024];
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert!(stream.read(&mut request).unwrap() > 0);
        stream.write_all(response.as_bytes()).unwrap();
    })
}

#[test]
fn metrics_require_an_unranged_non_html_response_even_with_complete_gauges() -> Result<()> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let html = format!("<html><pre>fixture-private\n{SAMPLE}</pre></html>");
    let normal = format!("# HELP other Example <value>\nother_metric 3\n{SAMPLE}");
    let mut unexpected = Vec::new();
    for service in ["storage", "ir"] {
        let ep = Endpoint::new("fixture", service, listener.local_addr()?.port())?;
        let expected = parse(SAMPLE, service == "ir")?;
        for (status, headers, body, valid) in [
            (200, "", SAMPLE, true),
            (200, "Content-Type: text/html\r\n", SAMPLE, false),
            (200, "", html.as_str(), false),
            (201, "", SAMPLE, false),
            (206, "", SAMPLE, false),
            (503, "", SAMPLE, false),
            (200, "Content-Range: items 0-1/2\r\n", SAMPLE, false),
            (200, "Content-Range: bytes 0-3/4\r\n", SAMPLE, false),
            (200, "Content-Range:\r\n", SAMPLE, false),
            (
                200,
                "Content-Type: application/xhtml+xml\r\n",
                SAMPLE,
                false,
            ),
            (
                200,
                "Content-Type: text/plain\r\nContent-Type: text/html\r\n",
                SAMPLE,
                false,
            ),
            (200, "Content-Type: text/plain\r\n", html.as_str(), false),
            (
                200,
                "Content-Type: text/plain; version=0.0.4\r\n",
                normal.as_str(),
                true,
            ),
        ] {
            let server = metrics_once(&listener, status, headers, body);
            let result = ep.sample();
            server.join().unwrap();
            if result.is_ok() != valid || result.is_ok_and(|sample| sample != expected) {
                unexpected.push((service, status, headers));
            }
        }
    }
    assert!(unexpected.is_empty(), "{unexpected:?}");
    Ok(())
}

#[test]
fn read_only_neofs_chat_omits_the_registered_endpoint_and_retains_mcp_fields() -> Result<()> {
    use std::sync::{Arc, Mutex};
    let temp = tempfile::tempdir()?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let ep = Endpoint::new("fixture", "storage", listener.local_addr()?.port())?;
    let state = crate::supervision::EngineState {
        repository: Repository::open(temp.path().join("test.db"))?,
        data_dir: temp.path().to_path_buf(),
        supervisor: Arc::new(Mutex::new(crate::supervisor::ProcessSupervisor::default())),
        signer_registry: crate::signing::SignerRegistry::empty(),
        metrics: Arc::new(crate::metrics::MetricsStore::default()),
    };
    state.repository.set_neofs_monitor(&ep, true)?;
    assert!(ep.label().contains(&ep.port.to_string())); // Explicit configuration review.
    for (status, valid) in [(200, true), (503, false)] {
        let next = || metrics_once(&listener, status, "", SAMPLE);
        let server = next();
        let overview = report(&state)?;
        server.join().unwrap();
        let server = next();
        let diagnosis = diagnose(&state, &ep.name)?;
        server.join().unwrap();
        for answer in [overview, diagnosis] {
            assert!(answer.contains("fixture · storage"));
            assert!(!answer.contains("127.0.0.1") && !answer.contains(&ep.port.to_string()));
            assert_eq!(answer.contains("ready · epoch 1516"), valid);
        }
        let server = next();
        let mcp = status_report(&state)?;
        server.join().unwrap();
        let row = &mcp["endpoints"][0];
        assert_eq!(row["port"], ep.port);
        assert_eq!(row["reachable"], valid);
        assert_eq!(row["epoch"].is_null(), !valid);
    }
    Ok(())
}

#[test]
fn track_neofs_health_transitions_and_epoch_regression_only_once() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let repo = Repository::open(temp.path().join("test.db"))?;
    let ep = Endpoint::new("storage-1", "storage", 9191)?;
    repo.set_neofs_monitor(&ep, true)?;
    assert!(repo.set_neofs_monitor(&ep, true).is_err());
    let mut tracker = Monitor::default();
    let mut sample = parse(SAMPLE, false)?;
    let rows = || {
        repo.list_events(RuntimeEventFilter::of_kind(
            EventKind::NeoFsHealthChanged,
            20,
        ))
    };
    let mut changes = Vec::new();
    for epoch in [1516, 1517, 1518, 1516, 1517, 1519] {
        sample.epoch = epoch;
        if let Some(change) = tracker.record(&repo, ep.clone(), Ok(sample.clone())) {
            changes.push(change);
        }
    }
    let records = rows()?;
    assert_eq!(records.len(), 3);
    assert_eq!(records[1].severity, EventSeverity::Critical);
    assert!(records[1].message.contains("below previous epoch 1518"));
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].event_id, records[1].id);
    assert_eq!(
        changes[0].evidence,
        serde_json::json!({
            "service":"storage","epoch":1516,"previous_high":1518,"regressed":true,
            "health":"ready","consistent":true,"optimal":true
        })
    );
    let unavailable = || Err(anyhow::anyhow!("local-only diagnostic"));
    let change = tracker.record(&repo, ep.clone(), unavailable()).unwrap();
    assert!(change.evidence["epoch"].is_null());
    assert!(!change.evidence.to_string().contains("local-only"));
    assert!(tracker.record(&repo, ep.clone(), unavailable()).is_none());
    assert_eq!(rows()?.len(), 4);
    repo.set_neofs_monitor(&ep, false)?;
    assert!(repo.neofs_monitors()?.is_empty());
    Ok(())
}

/// The whole round hangs off one read of the registered services. When that
/// read fails nothing is sampled, and it used to say nothing, so the panel
/// kept showing the last readings as if they were current.
#[test]
fn an_unreadable_service_list_stops_the_round_and_says_so_once() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("test.db");
    let repo = Repository::open(&path)?;
    // A row this build cannot turn into an endpoint: the write lands, the read
    // fails, and every other writer in the workspace keeps working.
    let unreadable = "INSERT INTO neofs_monitors(name,service,port)
                      VALUES ('not a valid name','storage',9191)";
    let readable = "DELETE FROM neofs_monitors WHERE name = 'not a valid name'";
    // `Repository::connection` is private to the repository module, so the row
    // is written through the workspace file itself.
    let db = rusqlite::Connection::open(&path)?;
    db.execute(unreadable, [])?;

    let journalled = || -> Result<Vec<_>> {
        repo.list_events(
            RuntimeEventFilter::of_kind(EventKind::NeoFsMonitorsUnreadable, 20)
                .at_severity(EventSeverity::Warning),
        )
    };
    let recovered = || -> Result<Vec<_>> {
        repo.list_events(
            RuntimeEventFilter::of_kind(EventKind::NeoFsMonitorsUnreadable, 20)
                .at_severity(EventSeverity::Info),
        )
    };

    let mut monitor = Monitor::default();
    assert!(monitor.tick(&repo, true).is_empty());
    assert!(monitor.tick(&repo, true).is_empty());
    let events = journalled()?;
    assert_eq!(
        events.len(),
        1,
        "a round that keeps failing must say so once, not once an interval: {events:?}"
    );
    assert_eq!(events[0].severity, EventSeverity::Warning);
    assert!(
        events[0].message.contains("sampled none"),
        "the entry must say what did not run: {}",
        events[0].message
    );

    // The read recovers, and the journal says the outage ended: without
    // that entry the failure above reads as one that is still running.
    db.execute(readable, [])?;
    monitor.tick(&repo, true);
    assert_eq!(
        journalled()?.len(),
        1,
        "a recovered read is not a new failure"
    );
    let recoveries = recovered()?;
    assert_eq!(
        recoveries.len(),
        1,
        "a recovered read must be journalled once: {recoveries:?}"
    );
    assert!(
        recoveries[0].message.contains("monitoring resumes"),
        "the entry must say what resumes: {}",
        recoveries[0].message
    );
    db.execute(unreadable, [])?;
    monitor.tick(&repo, true);
    assert_eq!(
        journalled()?.len(),
        2,
        "a failure after a recovery is a new failure"
    );
    Ok(())
}

/// A stat failure that is not NotFound — a path the OS refuses to inspect —
/// says so instead of calling the file missing or not regular.
#[test]
fn an_uninspectable_neofs_path_is_not_called_missing_or_irregular() -> Result<()> {
    use crate::metrics::MetricsStore;
    use crate::signing::SignerRegistry;
    use crate::supervision::EngineState;
    use crate::supervisor::ProcessSupervisor;
    use std::fs;
    use std::sync::{Arc, Mutex};

    let temp = tempfile::tempdir()?;
    let repository = Repository::open(temp.path().join("test.db"))?;
    let data_dir = temp.path().to_path_buf();
    let service_dir = data_dir.join("neofs").join("storage-1");
    fs::create_dir_all(&service_dir)?;
    let state = EngineState {
        repository,
        data_dir,
        supervisor: Arc::new(Mutex::new(ProcessSupervisor::default())),
        signer_registry: SignerRegistry::empty(),
        metrics: Arc::new(MetricsStore::default()),
    };
    let ep = Endpoint::new("storage-1", "storage", 9191)?;
    let manifest = |binary: &str| {
        format!(
            r#"service = "storage"
binary = "{binary}"
sha256 = "00"
auto_restart = false
"#
        )
    };
    let load_error = |ep: &Endpoint| {
        super::profile::Deployment::load(&state, ep)
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
    };
    let slash_dir = std::env::temp_dir()
        .display()
        .to_string()
        .replace('\\', "/");

    // `\u{0000}` in TOML decodes to a NUL, which no WinAPI path call accepts:
    // the stat fails with InvalidInput rather than NotFound.
    let uninspectable = format!("{slash_dir}/neofs-\u{0}-node");
    let toml_text = manifest(&uninspectable.replace('\u{0}', "\\u0000"));
    fs::write(service_dir.join("service.toml"), toml_text)?;
    let error = load_error(&ep);
    assert!(error.contains("无法检查"), "{error}");
    assert!(!error.contains("缺失"), "{error}");
    assert!(!error.contains("不是常规文件"), "{error}");

    let missing = format!("{slash_dir}/neofs-missing-node");
    fs::write(service_dir.join("service.toml"), manifest(&missing))?;
    let error = load_error(&ep);
    assert!(error.contains("缺失"), "{error}");
    assert!(!error.contains("无法检查"), "{error}");

    fs::write(service_dir.join("service.toml"), manifest(&slash_dir))?;
    let error = load_error(&ep);
    assert!(error.contains("不是常规文件"), "{error}");
    assert!(!error.contains("无法检查"), "{error}");
    Ok(())
}
