use super::*;

#[test]
fn remote_federation_urls_normalize_and_reject_unsafe_shapes() {
    assert_eq!(
        normalize_remote_base_url("nexus.example.com/ops/").unwrap(),
        "https://nexus.example.com/ops"
    );
    assert_eq!(
        normalize_remote_base_url("http://localhost:9090/").unwrap(),
        "http://localhost:9090"
    );
    assert!(normalize_remote_base_url("ftp://nexus.example.com").is_err());
    assert!(normalize_remote_base_url("https://user:pass@nexus.example.com").is_err());
    assert!(normalize_remote_base_url("https://nexus.example.com?token=secret").is_err());
    assert!(normalize_remote_base_url("https://nexus.example.com/#status").is_err());
    assert!(normalize_remote_base_url("http://nexus.example.com:9090").is_err());
    assert!(normalize_remote_base_url("http://169.254.169.254/latest").is_err());
    assert!(normalize_remote_base_url("https://169.254.169.254/latest").is_err());
    assert!(normalize_remote_base_url("https://0.0.0.0:9090").is_err());
    assert!(normalize_remote_base_url("https://[fe80::1]:9090").is_err());
    assert_eq!(
        normalize_remote_base_url("http://127.0.0.1:9090/").unwrap(),
        "http://127.0.0.1:9090"
    );
}

#[test]
fn remote_probe_returns_unreachable_for_redirects_malformed_json_and_zero_node_is_healthy() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    use neo_nexus::federation::{RemoteFederationClient, RemoteProbeStatus, RemoteServerProfile};

    fn serve_once(status_line: &str, headers: &str, body: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let response = format!(
            "HTTP/1.1 {status_line}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    let profile = |base_url: String| RemoteServerProfile {
        id: "remote-test".to_string(),
        name: "Test Remote".to_string(),
        base_url,
        description: String::new(),
        enabled: true,
        created_at_unix: 1,
        updated_at_unix: 1,
    };

    let empty_json_url = serve_once("200 OK", "Content-Type: application/json\r\n", "{}");
    let report =
        RemoteFederationClient::probe(&profile(empty_json_url), Duration::from_secs(2)).unwrap();
    assert_eq!(report.status, RemoteProbeStatus::Unreachable);

    // A healthy, one-shot loopback target must remain unused until the
    // direct probe below. Even a redirect regression cannot leave this host.
    let valid = r#"{"totalNodes":0,"runningNodes":0,"errorNodes":0}"#;
    let valid_zero_url = serve_once("200 OK", "Content-Type: application/json\r\n", valid);
    let redirect_url = serve_once(
        "302 Found",
        &format!("Location: {valid_zero_url}/status\r\n"),
        "",
    );
    let report =
        RemoteFederationClient::probe(&profile(redirect_url), Duration::from_secs(2)).unwrap();
    assert_eq!(report.status, RemoteProbeStatus::Unreachable);

    let report =
        RemoteFederationClient::probe(&profile(valid_zero_url), Duration::from_secs(2)).unwrap();
    assert_eq!(report.status, RemoteProbeStatus::Healthy);
    assert_eq!(report.total_nodes, Some(0));

    for (status, headers, body) in [
        ("200 OK", "", "<html>fixture-private</html>"),
        (
            "503 Service Unavailable",
            "",
            r#"{"error":"fixture-private network mismatch"}"#,
        ),
        ("200 OK", "Content-Range: bytes 0-1/2\r\n", valid),
        ("201 Created", "", valid),
        ("206 Partial Content", "", valid),
        ("200 OK", "Content-Type: text/html\r\n", valid),
    ] {
        let url = serve_once(status, headers, body);
        let report = RemoteFederationClient::probe(&profile(url), Duration::from_secs(2)).unwrap();
        assert_eq!(report.status, RemoteProbeStatus::Unreachable);
        assert!(report.total_nodes.is_none() && !report.message.contains("fixture-private"));
    }
}

#[test]
fn remote_public_status_parser_accepts_nested_and_string_counts() {
    let parsed = parse_public_status(&serde_json::json!({
        "status": {
            "totalNodes": "7",
            "runningNodes": 5,
            "syncingNodes": 1,
            "errorNodes": 1,
            "totalBlocks": "123456",
            "totalPeers": 32
        }
    }));

    assert_eq!(parsed.total_nodes, Some(7));
    assert_eq!(parsed.running_nodes, Some(5));
    assert_eq!(parsed.syncing_nodes, Some(1));
    assert_eq!(parsed.error_nodes, Some(1));
    assert_eq!(parsed.total_blocks, Some(123456));
    assert_eq!(parsed.total_peers, Some(32));
}

/// A peer is healthy only when every node it has is running, none is catching
/// up and none is in error. The rule this replaces asked whether *one* node
/// was running, so a peer with 1 of 20 nodes up was badged healthy and
/// journalled at Info while its own history page showed the other nineteen.
#[test]
fn a_peer_with_one_node_up_of_twenty_is_not_healthy() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    use neo_nexus::federation::{RemoteFederationClient, RemoteProbeStatus, RemoteServerProfile};

    fn serve_once(body: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    let profile = |base_url: String| RemoteServerProfile {
        id: "remote-test".to_string(),
        name: "Test Remote".to_string(),
        base_url,
        description: String::new(),
        enabled: true,
        created_at_unix: 1,
        updated_at_unix: 1,
    };

    let one_of_twenty =
        serve_once(r#"{"totalNodes":20,"runningNodes":1,"syncingNodes":0,"errorNodes":0}"#);
    let report =
        RemoteFederationClient::probe(&profile(one_of_twenty), Duration::from_secs(2)).unwrap();
    assert_eq!(report.status, RemoteProbeStatus::Degraded);

    // Every node is up, but two are still catching up: that is not a pass.
    let all_up_two_syncing =
        serve_once(r#"{"totalNodes":4,"runningNodes":4,"syncingNodes":2,"errorNodes":0}"#);
    let report =
        RemoteFederationClient::probe(&profile(all_up_two_syncing), Duration::from_secs(2))
            .unwrap();
    assert_eq!(report.status, RemoteProbeStatus::Degraded);
    assert!(
        report.message.contains("2 syncing"),
        "the message must say what is catching up: {}",
        report.message
    );

    let all_up = serve_once(r#"{"totalNodes":4,"runningNodes":4,"syncingNodes":0,"errorNodes":0}"#);
    let report = RemoteFederationClient::probe(&profile(all_up), Duration::from_secs(2)).unwrap();
    assert_eq!(report.status, RemoteProbeStatus::Healthy);

    // Counts that were never published say nothing about the fleet.
    let no_counts = serve_once(r#"{"totalNodes":4}"#);
    let report =
        RemoteFederationClient::probe(&profile(no_counts), Duration::from_secs(2)).unwrap();
    assert_eq!(report.status, RemoteProbeStatus::Degraded);
}
