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

    let redirect_url = serve_once(
        "302 Found",
        "Location: http://169.254.169.254/latest\r\n",
        "",
    );
    let report =
        RemoteFederationClient::probe(&profile(redirect_url), Duration::from_secs(2)).unwrap();
    assert_eq!(report.status, RemoteProbeStatus::Unreachable);

    let valid_zero_url = serve_once(
        "200 OK",
        "Content-Type: application/json\r\n",
        r#"{"totalNodes":0,"runningNodes":0,"errorNodes":0}"#,
    );
    let report =
        RemoteFederationClient::probe(&profile(valid_zero_url), Duration::from_secs(2)).unwrap();
    assert_eq!(report.status, RemoteProbeStatus::Healthy);
    assert_eq!(report.total_nodes, Some(0));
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
