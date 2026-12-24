use super::*;
use crate::types::ChainFamily;

#[test]
fn mempool_congestion_labels() {
    assert_eq!(MempoolCongestion::Normal.label(), "normal");
    assert_eq!(MempoolCongestion::Elevated.label(), "elevated");
    assert_eq!(MempoolCongestion::Congested.label(), "congested");
}

#[test]
fn classify_congestion_thresholds() {
    assert_eq!(classify_congestion(0), MempoolCongestion::Normal);
    assert_eq!(classify_congestion(499), MempoolCongestion::Normal);
    assert_eq!(classify_congestion(500), MempoolCongestion::Elevated);
    assert_eq!(classify_congestion(2000), MempoolCongestion::Elevated);
    assert_eq!(classify_congestion(2001), MempoolCongestion::Congested);
    assert_eq!(classify_congestion(10000), MempoolCongestion::Congested);
}

#[test]
fn mempool_telemetry_cli_text_formatting() {
    let telemetry = MempoolTelemetry {
        endpoint: "http://127.0.0.1:10332".to_string(),
        family: ChainFamily::NeoN3,
        total_count: 120,
        verified_count: Some(100),
        unverified_count: Some(20),
        congestion: MempoolCongestion::Normal,
    };

    let text = telemetry.to_cli_text();
    assert!(text.contains("mempool-telemetry: normal"));
    assert!(text.contains("endpoint: http://127.0.0.1:10332"));
    assert!(text.contains("total-transactions: 120"));
    assert!(text.contains("verified-transactions: 100"));
    assert!(text.contains("unverified-transactions: 20"));
}

#[test]
fn congested_mempool_telemetry_cli_text() {
    let telemetry = MempoolTelemetry {
        endpoint: "http://127.0.0.1:8545".to_string(),
        family: ChainFamily::NeoX,
        total_count: 3500,
        verified_count: None,
        unverified_count: None,
        congestion: MempoolCongestion::Congested,
    };

    let text = telemetry.to_cli_text();
    assert!(text.contains("mempool-telemetry: congested"));
    assert!(text.contains("total-transactions: 3500"));
}

/// A stub RPC endpoint that answers the listed methods in order and records
/// what it was asked. None for an answer means the result is JSON null.
fn rpc_stub(
    answers: Vec<(&'static str, Option<&'static str>)>,
) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind stub");
    let address = listener.local_addr().expect("stub address");
    let handle = std::thread::spawn(move || {
        let mut asked = Vec::new();
        for (method, result) in answers {
            let (mut stream, _) = listener.accept().expect("accept stub request");
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .expect("stub timeout");
            let mut raw = Vec::new();
            let mut buffer = [0_u8; 512];
            let header_end = loop {
                let read = stream.read(&mut buffer).expect("read stub request");
                assert!(read > 0, "stub request ended before its headers");
                raw.extend_from_slice(&buffer[..read]);
                if let Some(index) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                    break index + 4;
                }
            };
            let head = String::from_utf8_lossy(&raw[..header_end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:"))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            while raw.len() < header_end + length {
                let read = stream.read(&mut buffer).expect("read stub body");
                assert!(read > 0, "stub request ended before its body");
                raw.extend_from_slice(&buffer[..read]);
            }
            let body = String::from_utf8_lossy(&raw[header_end..header_end + length]).into_owned();
            let request: serde_json::Value = serde_json::from_str(&body).expect("JSON request");
            assert_eq!(request["method"], method, "{body}");
            asked.push(request["method"].as_str().unwrap_or("").to_string());
            let result = result.unwrap_or("null");
            let reply = format!(
                r#"{{"jsonrpc":"2.0","id":{},"result":{result}}}"#,
                request["id"]
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                reply.len(),
                reply
            )
            .expect("write stub reply");
        }
        asked
    });
    (format!("http://{address}"), handle)
}

/// A Neo X node that answers the pending count with null still has a readable
/// pool through txpool_status; the probe used to fail instead of asking.
#[test]
fn a_neo_x_pending_reply_without_a_count_falls_back_to_txpool_status() {
    let (endpoint, stub) = rpc_stub(vec![
        ("eth_getBlockTransactionCountByNumber", None),
        (
            "txpool_status",
            Some(r#"{"pending":"0x1f4","queued":"0xc8"}"#),
        ),
    ]);
    let telemetry = mempool_telemetry(
        &endpoint,
        ChainFamily::NeoX,
        std::time::Duration::from_secs(5),
    )
    .expect("the fallback answers");
    assert_eq!(telemetry.total_count, 700);
    assert_eq!(telemetry.congestion, MempoolCongestion::Elevated);
    assert_eq!(
        stub.join().expect("stub thread"),
        vec!["eth_getBlockTransactionCountByNumber", "txpool_status"]
    );
}

/// A reply that carries neither list states nothing about the pool, and an
/// empty list is a real zero.
#[test]
fn a_reply_that_states_no_pool_size_is_not_an_empty_pool() {
    assert!(detailed_pool(&serde_json::json!({"height": 5})).is_none());
    assert!(detailed_pool(&serde_json::json!([])).is_none());
    assert!(listed_pool(&serde_json::json!({"verified": []})).is_none());
    assert_eq!(listed_pool(&serde_json::json!(["a", "b"])), Some(2));
    assert_eq!(listed_pool(&serde_json::json!([])), Some(0));
    assert_eq!(
        detailed_pool(&serde_json::json!({"verified": ["a"], "unverified": ["b", "c"]})),
        Some((3, Some(1), Some(2)))
    );
    assert_eq!(
        detailed_pool(&serde_json::json!({"verified": []})),
        Some((0, Some(0), None))
    );
}
