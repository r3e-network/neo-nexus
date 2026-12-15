use super::*;

fn profile(id: &str, enabled: bool, base_url: &str) -> RemoteServerProfile {
    RemoteServerProfile {
        id: id.to_string(),
        name: format!("peer {id}"),
        base_url: base_url.to_string(),
        description: String::new(),
        enabled,
        created_at_unix: 1,
        updated_at_unix: 1,
    }
}

fn record(
    base_url: &str,
    checked_at_unix: u64,
    status: RemoteProbeStatus,
) -> crate::federation::RemoteServerProbeRecord {
    crate::federation::RemoteServerProbeRecord {
        id: 1,
        remote_server_id: "peer".to_string(),
        remote_server_name: "peer".to_string(),
        base_url: base_url.to_string(),
        checked_at_unix,
        status,
        total_nodes: Some(4),
        running_nodes: Some(4),
        syncing_nodes: Some(0),
        error_nodes: Some(0),
        total_blocks: Some(10),
        total_peers: Some(2),
        public_node_count: Some(4),
        message: "peer federation probe healthy: 4/4 running, 0 errors, 10 blocks".to_string(),
    }
}

fn policy(enabled: bool) -> crate::federation::RemoteFederationMonitorPolicy {
    crate::federation::RemoteFederationMonitorPolicy {
        enabled,
        interval_seconds: 120,
    }
}

/// The stored record is history. It stops describing the peer the moment the
/// peer is switched off, the monitor stops, its base URL changes, or it ages
/// out — and the tiles used to count every one of those as the state of a
/// host nobody is polling.
#[test]
fn a_record_that_no_longer_describes_the_peer_is_not_counted_as_its_state() {
    let now = 10_000;
    let on = policy(true);

    let fresh = read_probe(
        &profile("a", true, "https://a.example.com"),
        Some(record(
            "https://a.example.com",
            now - 60,
            RemoteProbeStatus::Healthy,
        )),
        on,
        now,
    );
    assert_eq!(
        fresh.not_current, None,
        "a probe from a minute ago is current"
    );
    assert!(fresh.is_current());

    let disabled = read_probe(
        &profile("b", false, "https://b.example.com"),
        Some(record(
            "https://b.example.com",
            now - 60,
            RemoteProbeStatus::Healthy,
        )),
        on,
        now,
    );
    assert_eq!(disabled.not_current, Some("Disabled"));
    assert!(!disabled.is_current());

    // Three intervals: one missed probe is jitter, three is nobody polling.
    let at_the_edge = read_probe(
        &profile("c", true, "https://c.example.com"),
        Some(record(
            "https://c.example.com",
            now - 360,
            RemoteProbeStatus::Healthy,
        )),
        on,
        now,
    );
    assert_eq!(at_the_edge.not_current, None);
    let stale = read_probe(
        &profile("c", true, "https://c.example.com"),
        Some(record(
            "https://c.example.com",
            now - 361,
            RemoteProbeStatus::Healthy,
        )),
        on,
        now,
    );
    assert_eq!(stale.not_current, Some("Stale"));

    let old_url = read_probe(
        &profile("d", true, "https://new.example.com"),
        Some(record(
            "https://old.example.com",
            now - 60,
            RemoteProbeStatus::Healthy,
        )),
        on,
        now,
    );
    assert_eq!(old_url.not_current, Some("Old URL"));

    let monitor_off = read_probe(
        &profile("e", true, "https://e.example.com"),
        Some(record(
            "https://e.example.com",
            now - 60,
            RemoteProbeStatus::Healthy,
        )),
        policy(false),
        now,
    );
    assert_eq!(monitor_off.not_current, Some("Monitor off"));

    let readings = std::collections::HashMap::from([
        ("a".to_string(), fresh),
        ("b".to_string(), disabled),
        ("c".to_string(), stale),
        ("d".to_string(), old_url),
        ("e".to_string(), monitor_off),
    ]);
    assert_eq!(
        count_current(&readings, RemoteProbeStatus::Healthy),
        "1",
        "only the peer that was polled recently and is still configured counts"
    );
    assert_eq!(
        count_current(&readings, RemoteProbeStatus::Unreachable),
        "0"
    );
}

/// A peer that was never polled is unknown rather than out of date: there is
/// no record for the row to be stale about.
#[test]
fn a_peer_that_was_never_polled_is_unknown() {
    let peer = profile("a", true, "https://a.example.com");
    let reading = read_probe(&peer, None, policy(true), 10_000);
    assert!(reading.record.is_none());
    assert_eq!(reading.not_current, None);
    assert!(!reading.is_current());

    let readings = std::collections::HashMap::from([("a".to_string(), reading)]);
    let table = profile_table(
        std::slice::from_ref(&peer),
        std::slice::from_ref(&peer),
        &readings,
    );
    assert!(
        table.contains("Unknown"),
        "the row must not claim a status: {table}"
    );
    assert!(
        !table.contains("Not current"),
        "there is no record to be out of date: {table}"
    );
}

/// The row keeps what was recorded and names why it cannot be read as the
/// peer's state now, instead of showing a healthy badge for a host nobody is
/// polling.
#[test]
fn the_row_keeps_the_recorded_status_and_names_why_it_is_not_current() {
    let peer = profile("a", false, "https://a.example.com");
    let reading = read_probe(
        &peer,
        Some(record(
            "https://a.example.com",
            9_940,
            RemoteProbeStatus::Healthy,
        )),
        policy(true),
        10_000,
    );
    let readings = std::collections::HashMap::from([("a".to_string(), reading)]);

    let table = profile_table(
        std::slice::from_ref(&peer),
        std::slice::from_ref(&peer),
        &readings,
    );

    assert!(
        table.contains("healthy"),
        "the recorded status stays visible: {table}"
    );
    assert!(table.contains("Disabled"), "the reason is named: {table}");
    assert!(
        table.contains("Not current (Disabled). Last recorded message:"),
        "the message must not read as a statement about the peer now: {table}"
    );
}
/// A filter that matches nothing is not a workspace with no peers configured.
#[test]
fn an_empty_filtered_table_does_not_claim_no_servers_are_configured() {
    let peer = profile("a", true, "https://a.example.com");
    let readings = std::collections::HashMap::default();
    let filtered = profile_table(std::slice::from_ref(&peer), &[], &readings);
    assert!(
        filtered.contains("No federation server matches these filters"),
        "{filtered}"
    );
    assert!(!filtered.contains("No federation servers"), "{filtered}");
    let empty = profile_table(&[], &[], &readings);
    assert!(empty.contains("No federation servers"), "{empty}");
}

/// The removal review must not promise polling when the shared monitor is off.
#[test]
fn polling_description_names_a_stopped_monitor() {
    assert_eq!(
        polling_description(true, true),
        "Polled for its public status on the federation interval"
    );
    assert_eq!(
        polling_description(false, true),
        "Not polled — recorded, but disabled"
    );
    assert_eq!(
        polling_description(true, false),
        "Not polled — the federation monitor is off"
    );
}
