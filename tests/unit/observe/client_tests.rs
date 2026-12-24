use super::*;

fn read_result(text: &str, method: &'static str, endpoint: &str, now: u64) -> Observation<Value> {
    read_reply(text, method, endpoint, now, 200, "x", &mut false)
}

#[test]
fn latency_includes_a_delayed_body_and_omits_incomplete_replies() {
    use std::{io::Write, net::TcpListener, thread};
    for deliver in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let serving = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 2048];
            let _ = stream.read(&mut request).unwrap();
            let body = r#"{"result":1}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            thread::sleep(Duration::from_millis(120));
            if deliver {
                stream.write_all(body.as_bytes()).unwrap();
            }
        });
        let timeout = if deliver {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(60)
        };
        let timed = call(&agent(timeout), &endpoint, "getblockcount", json!([]), 0);
        serving.join().unwrap();
        assert_eq!(timed.value.is_known(), deliver);
        if deliver {
            assert!(
                timed.latency_ms.is_some_and(|ms| ms >= 100),
                "{:?}",
                timed.latency_ms
            );
        } else {
            assert!(timed.latency_ms.is_none());
        }
    }
}

/// A `-32601` means this client has no such method. It is a capability fact
/// and it must never read as an outage — conflating the two is what made a
/// healthy Neo X node, which has no `getversion`, report as unreachable.
#[test]
fn method_not_found_is_a_capability_fact_not_a_failure() {
    let body = r#"{"jsonrpc":"2.0","id":"x","error":{"code":-32601,"message":"Method not found"}}"#;
    let observed = read_result(body, "getversion", "http://127.0.0.1:8545", 1_770_000_000);
    assert_eq!(
        observed,
        Observation::Unknown(NotSampled::MethodUnsupported {
            method: "getversion"
        })
    );
    assert!(observed
        .render(|v: &serde_json::Value| v.to_string())
        .contains("does not implement"));
}

/// Any other JSON-RPC error is a failure, and carries what the node said.
#[test]
fn other_rpc_errors_are_failures_that_quote_the_node() {
    let body = r#"{"jsonrpc":"2.0","id":"x","error":{"code":-32602,"message":"Invalid params"}}"#;
    let observed = read_result(body, "getblockheader", "http://127.0.0.1:10332", 0);
    let Observation::Unknown(NotSampled::CallFailed { method, detail }) = &observed else {
        unreachable!("expected a call failure, got {observed:?}")
    };
    assert_eq!(*method, "getblockheader");
    assert!(detail.contains("Invalid params"), "{detail}");
    assert!(detail.contains("-32602"), "{detail}");
}

#[test]
fn observation_error_messages_are_bounded_before_identity_fans_out() {
    for (message, keep) in [
        ("a".repeat(1024), true),
        ("界".repeat(342), false),
        ("untrusted\ncontinuation".into(), false),
        ("raw\u{0000}field".into(), false),
        ("x".repeat(2_095_104), false),
    ] {
        let body = json!({"error":{"code":-32602,"message":message}}).to_string();
        let Observation::Unknown(NotSampled::CallFailed { method, detail }) =
            read_result(&body, "getversion", "", 0)
        else {
            panic!("expected a failed version call")
        };
        assert_eq!(method, "getversion");
        assert!(detail.contains("-32602"));
        if keep {
            assert!(detail.contains(&message));
        } else {
            assert!(!detail.contains(&message));
            assert!(detail.contains(&format!("{} bytes", message.len())));
            assert!(detail.len() < 100);
        }
    }
    let body = json!({"error":{"code":-32601,"message":"x".repeat(65_536)}}).to_string();
    assert!(matches!(
        read_result(&body, "getversion", "", 0),
        Observation::Unknown(NotSampled::MethodUnsupported { .. })
    ));
}

#[test]
fn a_result_is_kept_with_the_call_that_produced_it() {
    let body = r#"{"jsonrpc":"2.0","id":"x","result":6245100}"#;
    let observed = read_result(
        body,
        "getblockcount",
        "http://127.0.0.1:10332",
        1_770_000_000,
    );
    let evidence = observed.evidence().expect("a known value carries evidence");
    assert_eq!(evidence.method(), "getblockcount");
    assert_eq!(evidence.value(), "6245100");
    assert_eq!(evidence.endpoint(), "http://127.0.0.1:10332");
    assert_eq!(evidence.sampled_at_unix(), 1_770_000_000);
}

/// A reply that is neither a result nor an error is unusable, and says so —
/// rather than being treated as an empty success.
#[test]
fn a_reply_with_neither_result_nor_error_is_unusable() {
    let observed = read_result(r#"{"jsonrpc":"2.0","id":"x"}"#, "getblockcount", "", 0);
    assert!(matches!(
        observed,
        Observation::Unknown(NotSampled::CallFailed { .. })
    ));
}

#[test]
fn a_reply_that_is_not_json_is_reported_as_such() {
    let observed = read_result("<html>502 Bad Gateway</html>", "getblockcount", "", 0);
    let Observation::Unknown(NotSampled::CallFailed { detail, .. }) = &observed else {
        unreachable!("expected a call failure, got {observed:?}")
    };
    assert!(detail.contains("not JSON"), "{detail}");
}

#[test]
fn pool_evidence_keeps_the_shape_and_wire_size_without_any_list_contents() {
    for (value, shape) in [
        (
            json!({"verified":["fixture-hash-一"], "unverified":["fixture-hash-two"]}),
            "object",
        ),
        (json!({"verified": [], "other": "fixture-value"}), "object"),
        (json!(["fixture-hash"]), "array"),
        (json!("fixture-hash"), "scalar"),
        (Value::Null, "null"),
    ] {
        let body = format!(r#"{{ "jsonrpc":"2.0", "id":"x", "result": {value} }}"#);
        let observed = read_result(&body, "getrawmempool", "fixture", 123);
        assert_eq!(observed.value(), Some(&value));
        let evidence = observed.evidence().unwrap();
        assert_eq!(evidence.method(), "getrawmempool");
        assert_eq!(evidence.field(), "result");
        assert_eq!(evidence.endpoint(), "fixture");
        assert_eq!(evidence.sampled_at_unix(), 123);
        assert_eq!(
            evidence.value(),
            format!("pool {shape} ({} bytes)", body.len())
        );
    }
}

#[test]
fn a_pool_result_never_overrides_an_error_or_mismatched_envelope() {
    let read = |text, status| read_reply(text, "getrawmempool", "", 123, status, "x", &mut false);
    assert!(matches!(
        read(r#"{"result":[],"error":{"code":-32601}}"#, 500),
        Observation::Unknown(NotSampled::MethodUnsupported {
            method: "getrawmempool"
        })
    ));
    assert_eq!(
        read(
            r#"{"result":[],"error":{"message":"invalid","code":-32602}}"#,
            200
        ),
        Observation::Unknown(NotSampled::CallFailed {
            method: "getrawmempool",
            detail: "invalid (code -32602)".into(),
        })
    );
    for (body, status) in [
        (r#"{"result":[],"id":"other"}"#, 200),
        (r#"{"result":[],"jsonrpc":"1.0"}"#, 200),
        (r#"{"result":[]}"#, 503),
        (r#"{"id":"x"}"#, 200),
        ("invalid", 200),
    ] {
        assert!(matches!(
            read(body, status),
            Observation::Unknown(NotSampled::CallFailed { .. })
        ));
    }
}

#[test]
fn pool_counter_accepts_only_a_complete_success_envelope() {
    let valid = r#"{"jsonrpc":"2.0","id":"neonexus-observe","result":{"verified":["a"],"unverified":["b","c"]}}"#;
    assert_eq!(pool::strict_counts(valid, 200), Some((1, 2)));
    let reordered = r#" {"result":{"unverified":[],"height":2,"verified":["v"]},"id":"neonexus-observe","jsonrpc":"2.0"} "#;
    assert_eq!(pool::strict_counts(reordered, 200), Some((1, 0)));
    for status in [199, 201, 206, 299, 300, 429, 503] {
        assert_eq!(pool::strict_counts(valid, status), None);
    }
    for text in [
        valid.replace("neonexus-observe", "unrelated"),
        valid.replace("2.0", "1.0"),
        valid.replace(r#""jsonrpc":"2.0","#, ""),
        valid.replace(r#""id":"neonexus-observe","#, ""),
        valid.replace(r#""result":"#, r#""error":{"code":-32601},"result":"#),
        valid.replace(r#""result":"#, r#""result":null,"result":"#),
        valid.replace(r#""verified":"#, r#""verified":[],"verified":"#),
        valid.replace(r#""verified":"#, r#""height":1e999,"verified":"#),
        valid.replace(r#""verified":"#, r#""height":null,"verified":"#),
        valid.replace(r#""verified":"#, r#""other":true,"verified":"#),
        valid.replace(r#""verified":["a"],"#, ""),
        valid.replace(r#"["a"]"#, r#"[1]"#),
        valid.replace(r#"["a"]"#, r#"["a",{}]"#),
        valid.replace(r#"["a"]"#, r#"["\u0061"]"#),
        valid.replace(r#"["a"]"#, r#"["界"]"#),
        valid.replace(r#"["a"]"#, r#"["a",]"#),
        valid.replace(r#""verified""#, r#""\u0076erified""#),
        format!("{valid} null"),
        r#"["2.0","neonexus-observe",{"verified":[],"unverified":[]}]"#.into(),
        r#"{"jsonrpc":"2.0","id":"neonexus-observe","result":[[],[],1]}"#.into(),
        r#"{"jsonrpc":"2.0","id":"neonexus-observe","result":[1,[],[]]}"#.into(),
    ] {
        assert_eq!(pool::strict_counts(&text, 200), None, "{text}");
    }
}

fn serve_pool(body: String) -> (u16, std::thread::JoinHandle<()>) {
    serve_pool_status(body, 200)
}

fn serve_pool_status(body: String, status: u16) -> (u16, std::thread::JoinHandle<()>) {
    serve_pool_response(body, status, "")
}

fn serve_pool_response(
    body: String,
    status: u16,
    headers: &'static str,
) -> (u16, std::thread::JoinHandle<()>) {
    use std::{io::Write, net::TcpListener};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = [0; 2048];
        let mut used = 0;
        while !request[..used].ends_with(b"}") {
            let count = stream.read(&mut request[used..]).unwrap();
            assert!(count > 0);
            used += count;
        }
        let request = std::str::from_utf8(&request[..used]).unwrap();
        let payload: Value =
            serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(payload["method"], "getrawmempool");
        assert_eq!(payload["params"], json!([true]));
        write!(
            stream,
            "HTTP/1.1 {status} Fixture\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(body.as_bytes()).unwrap();
    });
    (port, serving)
}

#[test]
fn the_pool_shortcut_never_accepts_a_ranged_or_html_reply() {
    let valid =
        r#"{"jsonrpc":"2.0","id":"neonexus-observe","result":{"verified":["a"],"unverified":[]}}"#;
    let agent = agent(Duration::from_secs(2));
    for (status, headers) in [
        (200, "Content-Range: bytes 0-12/13\r\n"),
        (201, ""),
        (206, ""),
        (200, "Content-Type: TEXT/HTML; charset=utf-8\r\n"),
    ] {
        let (port, server) = serve_pool_response(valid.into(), status, headers);
        let reply = call_pool(
            &agent,
            &format!("http://127.0.0.1:{port}"),
            "getrawmempool",
            123,
        );
        server.join().unwrap();
        assert!(matches!(
            reply,
            PoolReply::Full(TimedCall {
                value: Observation::Unknown(NotSampled::CallFailed { .. }),
                ..
            })
        ));
    }
}

#[test]
fn irrelevant_http_bodies_do_not_delay_the_round_or_supply_latency() {
    use std::{io::Write, net::TcpListener, sync::mpsc, thread};

    let client = agent(Duration::from_secs(3));
    let oversized = format!("Content-Length: {}\r\n", ERROR_DRAIN_LIMIT + 1);
    for status in [201, 206, 302, 403, 404, 429, 502, 503] {
        for headers in [oversized.as_str(), "Transfer-Encoding: chunked\r\n", ""] {
            let wire_headers = headers.to_owned();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = format!("http://{}", listener.local_addr().unwrap());
            let (finished, done) = mpsc::channel();
            let server = thread::spawn(move || {
                let headers = wire_headers;
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 2048];
                let mut used = 0;
                while !request[..used].ends_with(b"}") {
                    let read = stream.read(&mut request[used..]).unwrap();
                    assert_ne!(read, 0);
                    used += read;
                }
                write!(
                    stream,
                    "HTTP/1.1 {status} Fixture\r\n{headers}Connection: close\r\n\r\n"
                )
                .unwrap();
                // Never send a body. Only release this socket when the caller
                // confirms it is done, or the read path is waiting on us.
                done.recv_timeout(Duration::from_secs(2)).is_ok()
            });
            let reply = call(&client, &endpoint, "getblockcount", json!([]), 0);
            let _ = finished.send(());
            assert!(
                server.join().unwrap(),
                "{status} {headers:?} waited for the body"
            );
            assert_eq!(reply.stop_round.is_some(), status == 429);
            assert_eq!(reply.latency_ms, None);
            assert_eq!(
                reply.value,
                Observation::Unknown(NotSampled::CallFailed {
                    method: "getblockcount",
                    detail: format!("RPC returned HTTP {status}"),
                })
            );
        }
    }

    for size in [0, ERROR_DRAIN_LIMIT - 1, ERROR_DRAIN_LIMIT] {
        let (port, server) = serve_pool_status("x".repeat(size as usize), 503);
        let reply = call(
            &client,
            &format!("http://127.0.0.1:{port}"),
            "getrawmempool",
            json!([true]),
            123,
        );
        server.join().unwrap();
        assert!(reply.latency_ms.is_some(), "size = {size}");
        assert!(!reply.value.is_known());
    }
}

#[test]
fn ambiguous_encoded_or_truncated_errors_have_no_complete_latency() {
    for headers in [
        "Content-Length: 4\r\nContent-Length: 4",
        "Content-Length: 4\r\nContent-Length: 8",
        "Content-Encoding: gzip\r\nContent-Length: 4",
        "Transfer-Encoding: chunked\r\nContent-Length: 4",
        "Content-Length: 5",
    ] {
        let response: ureq::Response =
            format!("HTTP/1.1 503 Fixture\r\n{headers}\r\nConnection: close\r\n\r\nbody")
                .parse()
                .unwrap();
        assert!(!drain_small_error(response), "{headers:?}");
    }
}

#[test]
fn service_errors_or_incomplete_replies_cannot_supply_rpc_capabilities() {
    let agent = agent(Duration::from_secs(2));
    let body = r#"{"error":{"code":-32601,"message":"fixture-private network mismatch"}}"#;
    for (status, headers) in [
        (401, ""),
        (503, ""),
        (500, "Content-Range: bytes 0-3/5\r\n"),
    ] {
        let (port, server) = serve_pool_response(body.into(), status, headers);
        let reply = call(
            &agent,
            &format!("http://127.0.0.1:{port}"),
            "getrawmempool",
            json!([true]),
            123,
        );
        server.join().unwrap();
        let Observation::Unknown(NotSampled::CallFailed { detail, .. }) = reply.value else {
            panic!("unexpected capability evidence");
        };
        assert!(!detail.contains("fixture-private"));
        assert!(reply.stop_round.is_none());
    }
}

#[test]
fn pool_processing_preserves_independent_count_evidence_and_absence() {
    use crate::{
        observe::{sample::sample_node, SampleClass},
        types::{Network, NodeConfig, NodeStatus, NodeType, StorageEngine},
    };
    for (value, expected) in [
        (
            json!({"verified":[], "unverified":["fixture-1","fixture-2"]}),
            [Some(0), Some(2)],
        ),
        (json!({"verified":["fixture-1"]}), [Some(1), None]),
        (json!({"verified":false, "unverified": []}), [None, Some(0)]),
    ] {
        let (rpc_port, serving) =
            serve_pool(json!({"jsonrpc":"2.0", "id": REQUEST_ID, "result":value}).to_string());
        let node = NodeConfig {
            id: "fixture".into(),
            name: "fixture".into(),
            node_type: NodeType::NeoRs,
            network: Network::Testnet,
            binary_path: "unused".into(),
            args: vec![],
            runtime_version: "fixture".into(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port,
            p2p_port: 0,
            ws_port: None,
            status: NodeStatus::Running,
            pid: None,
        };
        let (sample, _, _) = sample_node(
            &agent(Duration::from_secs(3)),
            &node,
            &[SampleClass::Pool],
            123,
        );
        serving.join().unwrap();
        for ((field, reading), expected) in [
            ("verified", sample.mempool_verified),
            ("unverified", sample.mempool_unverified),
        ]
        .into_iter()
        .zip(expected)
        {
            assert_eq!(reading.value().copied(), expected);
            if let Some(count) = expected {
                let proof = reading.evidence().unwrap();
                assert_eq!(proof.method(), "getrawmempool");
                assert_eq!(proof.field(), field);
                assert_eq!(proof.value(), count.to_string());
                assert_eq!(proof.sampled_at_unix(), 123);
                assert_eq!(proof.endpoint(), sample.endpoint);
            } else {
                assert!(matches!(
                    reading,
                    Observation::Unknown(NotSampled::CallFailed { .. })
                ));
            }
        }
    }
}

#[test]
fn pool_fallback_decodes_the_original_reply_once() {
    let valid =
        r#"{"jsonrpc":"2.0","id":"neonexus-observe","result":{"verified":["a"],"unverified":[]}}"#;
    let agent = agent(Duration::from_secs(3));
    for (status, body) in [
        (200, valid.replace(r#"["a"]"#, "[1,{}]")),
        (200, valid.replace(r#""verified":["a"],"#, "")),
        (200, valid.replace(r#"["a"]"#, r#"["\u0061"]"#)),
        (
            200,
            valid.replace(r#""verified":"#, r#""verified":[],"verified":"#),
        ),
        (200, valid.replace("neonexus-observe", "wrong")),
        (200, valid.replace("2.0", "1.0")),
        (
            200,
            valid.replace(r#""result":"#, r#""error":{"code":-32602},"result":"#),
        ),
        (200, r#"{"result":{"verified":[]}}"#.into()),
        (200, r#"{"result":{"height":1e999}}"#.into()),
        (500, r#"{"error":{"code":-32601}}"#.into()),
        (503, valid.to_owned()),
    ] {
        let (port, serving) = serve_pool_status(body.clone(), status);
        let endpoint = format!("http://127.0.0.1:{port}");
        let expected = read_reply(
            &body,
            "getrawmempool",
            &endpoint,
            123,
            status,
            REQUEST_ID,
            &mut false,
        );
        let reply = call_pool(&agent, &endpoint, "getrawmempool", 123);
        serving.join().unwrap();
        let PoolReply::Full(full) = reply else {
            panic!("nonstandard reply took the count shortcut")
        };
        assert!(full.latency_ms.is_some());
        assert_eq!(full.value, expected);
    }
}

#[test]
fn automatic_pool_counts_a_full_window_and_rejects_one_extra_byte() {
    let hash = format!(r#""0x{:064x}","#, 42);
    let mut body = format!(
        r#"{{"jsonrpc":"2.0","id":"neonexus-observe","result":{{"verified":[{}"last"],"unverified":[]}}}}"#,
        hash.repeat(30_391)
    );
    body.push_str(&" ".repeat(MAX_RESPONSE_BYTES as usize - body.len()));
    let agent = agent(Duration::from_secs(5));
    for excess in [false, true] {
        if excess {
            body.push(' ');
        }
        let (port, serving) = serve_pool(body.clone());
        let reply = call_pool(
            &agent,
            &format!("http://127.0.0.1:{port}"),
            "getrawmempool",
            123,
        );
        serving.join().unwrap();
        if excess {
            let PoolReply::Full(full) = reply else {
                panic!("accepted an oversized body")
            };
            assert!(full.latency_ms.is_none());
            assert!(matches!(
                full.value,
                Observation::Unknown(NotSampled::CallFailed { .. })
            ));
        } else {
            assert!(matches!(reply, PoolReply::Counts(30_392, 0)));
        }
    }
}

#[test]
fn pool_evidence_stays_small_at_the_limit_and_a_larger_body_has_no_latency() {
    let prefix = r#"{"result":{"verified":["fixture-mark"#;
    let suffix = r#""],"unverified":[]}}"#;
    for size in [MAX_RESPONSE_BYTES as usize, MAX_RESPONSE_BYTES as usize + 1] {
        let body = format!(
            "{prefix}{}{suffix}",
            "x".repeat(size - prefix.len() - suffix.len())
        );
        let (port, serving) = serve_pool(body);
        let reply = call(
            &agent(Duration::from_secs(5)),
            &format!("http://127.0.0.1:{port}"),
            "getrawmempool",
            json!([true]),
            1,
        );
        serving.join().unwrap();
        if size as u64 == MAX_RESPONSE_BYTES {
            assert!(reply.latency_ms.is_some());
            let evidence = reply.value.evidence().unwrap().value();
            assert_eq!(evidence, format!("pool object ({size} bytes)"));
        } else {
            assert!(reply.latency_ms.is_none());
            assert!(matches!(
                reply.value,
                Observation::Unknown(NotSampled::CallFailed { .. })
            ));
        }
    }
}

#[test]
fn ordinary_text_keeps_its_unicode_prefix_and_original_byte_count() {
    for n in [199, 200, 201, 10_000] {
        let text = "界".repeat(n);
        let reply = read_result(
            &json!({"result":text}).to_string(),
            "web3_clientVersion",
            "",
            0,
        );
        let expected = if n <= 200 {
            text
        } else {
            format!("{}… ({} bytes)", "界".repeat(200), text.len())
        };
        assert_eq!(reply.evidence().unwrap().value(), expected);
    }
}

/// A list of many hashes must remain absent from pool evidence. Non-pool
/// methods still get the existing bounded preview of the result.
#[test]
fn evidence_of_a_large_answer_is_truncated_and_says_so() {
    let hashes: Vec<String> = (0..500).map(|n| format!("0x{n:064x}")).collect();
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": "x", "result": hashes }).to_string();
    let pool = read_result(&body, "getrawmempool", "", 0);
    assert_eq!(
        pool.evidence().unwrap().value(),
        format!("pool array ({} bytes)", body.len())
    );
    let observed = read_result(&body, "getpeers", "", 0);
    let evidence = observed.evidence().expect("known");
    assert!(
        evidence.value().len() < 400,
        "evidence was kept at full size ({} bytes)",
        evidence.value().len()
    );
    assert!(evidence.value().contains("bytes)"), "{}", evidence.value());
    assert!(evidence.value().starts_with(r#"["0x"#));
}

/// A short answer is kept exactly, because the point of evidence is to show
/// what the node said.
#[test]
fn evidence_of_a_short_answer_is_kept_verbatim() {
    let observed = read_result(r#"{"result":"0x1c2b3d"}"#, "eth_blockNumber", "", 0);
    assert_eq!(observed.evidence().map(Evidence::value), Some("0x1c2b3d"));
}
