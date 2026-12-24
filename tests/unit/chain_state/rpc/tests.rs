use super::{invocation_stack, parse_result, CHAIN_REQUEST_ID};
use crate::chain_state::ChainQueryError;

#[test]
fn rate_limit_waits_only_on_the_affected_endpoint_and_stops_at_the_deadline() {
    use std::time::Duration;
    let pacing = super::pacing::Pacing::default();
    let budget = Duration::from_secs(2);
    let mut count = 0;
    let error = || ChainQueryError::RateLimited { retry_after: None };
    let result = pacing.run("first", budget, |_| {
        count += 1;
        Err::<(), _>(error())
    });
    assert!(matches!(result, Err(ChainQueryError::RateLimited { .. })));
    assert_eq!(count, 4);
    assert!(pacing
        .run("first", budget, |_| Ok(()))
        .is_err_and(|e| matches!(e, ChainQueryError::RateLimited { .. })));
    assert_eq!(pacing.run("second", budget, |_| Ok(42)), Ok(42));
    let mut retries = 0;
    let result = pacing.run("third", Duration::from_millis(20), |_| {
        retries += 1;
        Err::<(), _>(error())
    });
    assert!(result.is_err());
    assert_eq!(retries, 1);
    let mut attempts = 0;
    let result = pacing.run("ordinary-error", budget, |_| {
        attempts += 1;
        parse_result(
            "getblock",
            r#"{"error":{"code":-32001,"message":"missing block"}}"#,
            CHAIN_REQUEST_ID,
        )
    });
    assert!(matches!(result, Err(ChainQueryError::Unexpected(_))));
    assert_eq!(attempts, 1);
}

#[test]
fn read_only_rpc_retries_throttled_json_with_identical_params_and_honors_http_retry_after() {
    use crate::types::ChainFamily;
    use axum::{http::StatusCode, routing::post, Json, Router};
    use serde_json::{json, Value};
    use std::{
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
        time::Duration,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = requests.clone();
    let endpoint = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/",
            post(move |Json(req): Json<Value>| {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                async move {
                    assert_eq!(req["params"][0], 105);
                    if n < 2 {
                        assert_eq!(req["method"], "getstateroot");
                    }
                    match n {
                        0 => (
                            StatusCode::OK,
                            [("retry-after", "0")],
                            Json(json!({"error":{"code":-32001,"message":"Too many requests"}})),
                        ),
                        1 => (
                            StatusCode::OK,
                            [("retry-after", "0")],
                            Json(json!({"result":105})),
                        ),
                        _ => (
                            StatusCode::TOO_MANY_REQUESTS,
                            [("retry-after", "60")],
                            Json(json!({})),
                        ),
                    }
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    });
    let budget = Duration::from_secs(2);
    let rpc = super::ReadOnlyRpc::new(budget);
    let read = || {
        rpc.read(
            &endpoint,
            ChainFamily::NeoN3,
            "getstateroot",
            json!([105]),
            budget,
        )
    };
    assert_eq!(read().unwrap(), 105);
    assert!(matches!(
        rpc.binary_block(&endpoint, 105, budget),
        Err(ChainQueryError::RateLimited { .. })
    ));
    assert!(matches!(read(), Err(ChainQueryError::RateLimited { .. })));
    assert_eq!(requests.load(Ordering::SeqCst), 3);
}

#[test]
fn telemetry_only_falls_back_to_an_available_method_with_matching_evidence() {
    use crate::{
        chain_state::{mempool_telemetry, peer_telemetry},
        types::ChainFamily::{NeoN3, NeoX},
    };
    use axum::{extract::Path, http::StatusCode, routing::post, Json, Router};
    use serde_json::{json, Value};
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let record = calls.clone();
    let endpoint = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/{case}",post(move |Path(case):Path<String>,Json(req): Json<Value>| {
            record.lock().unwrap().push(req["method"].as_str().unwrap().to_owned());
            async move {
                let method = req["method"].as_str().unwrap();
                let id = &req["id"];
                let alternate = match method {
                    "getconnectioncount" => Some(json!(2)),
                    "getrawmempool" if req["params"] == json!([]) => Some(json!(["a","b"])),
                    "txpool_status" if case == "overflow" => Some(json!({"pending":u64::MAX,"queued":1})),
                    "txpool_status" => Some(json!({"pending":"0x1","queued":"0x1"})),
                    _ => None,
                };
                let mut status = StatusCode::OK;
                let body = if let Some(result) = alternate {
                    let id = if case == "both-wrong" {json!("other")} else {id.clone()};
                    json!({"id":id,"result":result})
                } else {
                    match case.as_str() {
                        "http" => {
                            status = StatusCode::TOO_MANY_REQUESTS;
                            json!({"id":null,"error":{"code":-32001,"message":"Too many requests"}})
                        }
                        "method" => json!({"id":id,"error":{"code":-32001,"message":"Too many requests"}}),
                        "unsupported" => json!({"id":id,"error":{"code":-32601,"message":"Not supported"}}),
                        "missing" => json!({"id":id,"result":null}),
                        _ => json!({"id":"other","result":{"connected":[],"verified":[]}}),
                    }
                };
                (status, Json(body))
            }
        }));
        tokio::spawn(async move {axum::serve(listener, app).await.unwrap()});
        format!("http://{addr}")
    });
    let mut unexpected = Vec::new();
    let timeout = Duration::from_secs(2);
    for case in [
        "http",
        "method",
        "unsupported",
        "missing",
        "wrong",
        "both-wrong",
    ] {
        let url = format!("{endpoint}/{case}");
        for (first, fallback) in [
            ("getpeers", "getconnectioncount"),
            ("getrawmempool", "getrawmempool"),
            ("eth_getBlockTransactionCountByNumber", "txpool_status"),
        ] {
            let answer = match first {
                "getpeers" => peer_telemetry(&url, NeoN3, timeout).map(|r| r.connected_count),
                "getrawmempool" => mempool_telemetry(&url, NeoN3, timeout).map(|r| r.total_count),
                _ => mempool_telemetry(&url, NeoX, timeout).map(|r| r.total_count),
            };
            let asked = std::mem::take(&mut *calls.lock().unwrap());
            let ok = if case == "http" || (case == "method" && first == fallback) {
                matches!(answer, Err(ChainQueryError::RateLimited { .. })) && asked == [first]
            } else {
                let usable = if case == "both-wrong" {
                    answer.is_err()
                } else {
                    answer == Ok(2)
                };
                usable && asked == [first, fallback]
            };
            if !ok {
                unexpected.push((case, first, asked));
            }
        }
    }
    assert!(mempool_telemetry(&format!("{endpoint}/overflow"), NeoX, timeout).is_err());
    assert!(unexpected.is_empty(), "{unexpected:?}");
}

#[test]
fn ordinary_and_binary_reads_only_accept_their_own_success_response() {
    use crate::types::ChainFamily;
    use axum::{http::StatusCode, response::IntoResponse, routing::post, Json, Router};
    use serde_json::{json, Value};
    use std::time::Duration;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let endpoint = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/",
            post(|Json(req): Json<Value>| async move {
                let binary = req["method"] == "getblock";
                let (own, other) = if binary {
                    ("n3-cache", "neonexus-chain-state")
                } else {
                    ("neonexus-chain-state", "n3-cache")
                };
                assert_eq!(req["id"], own);
                assert_eq!(req["jsonrpc"], "2.0");
                let n = req["params"][0].as_u64().unwrap();
                let mut body = json!({"jsonrpc":"2.0","id":own,"result":"fixture"});
                let mut status = StatusCode::OK;
                match n {
                    0 => {}
                    1 => body = json!({"result":"fixture"}),
                    2 => body = json!({"id":own,"result":"fixture"}),
                    3 => body = json!({"jsonrpc":"2.0","result":"fixture"}),
                    4 => body["id"] = json!(other),
                    5 => body["id"] = json!(null),
                    6 => body["id"] = json!(1),
                    7 => body["id"] = json!("unrelated"),
                    8 => body["jsonrpc"] = json!("1.0"),
                    9 => body["jsonrpc"] = json!(null),
                    10 => body["jsonrpc"] = json!(2),
                    11 => status = StatusCode::FOUND,
                    12 => status = StatusCode::SERVICE_UNAVAILABLE,
                    13 => body["error"] = json!({"code":-32601, "message":"unsupported"}),
                    14 => {
                        body["id"] = json!(other);
                        body["error"] = json!({"code":-32001, "message":"Too many requests"});
                    }
                    15 => status = StatusCode::PARTIAL_CONTENT,
                    16..=20 => {}
                    21 => {
                        return axum::response::Html("<html>fixture-private</html>").into_response()
                    }
                    22 => status = StatusCode::CREATED,
                    23 => status = StatusCode::ACCEPTED,
                    24..=27 => {}
                    _ => unreachable!(),
                }
                let mut reply = (status, Json(body)).into_response();
                let headers = reply.headers_mut();
                match n {
                    16 => headers.insert("content-range", "bytes 0-7/8".parse().unwrap()),
                    17 => headers.insert("content-range", "".parse().unwrap()),
                    18 => {
                        headers.insert("content-type", "Text/HTML; charset=utf-8".parse().unwrap())
                    }
                    19 => headers.insert("content-type", "application/json-rpc".parse().unwrap()),
                    20 => headers.insert("content-type", "text/plain".parse().unwrap()),
                    24 => {
                        headers.append("content-type", "text/html".parse().unwrap());
                        None
                    }
                    25 => headers.insert("content-range", "items 0-2/3".parse().unwrap()),
                    26 => headers.insert("content-type", "application/xhtml+xml".parse().unwrap()),
                    27 => headers.insert(
                        "content-type",
                        "application/json, TEXT/HTML".parse().unwrap(),
                    ),
                    _ => None,
                };
                reply
            }),
        );
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    });
    let budget = Duration::from_secs(2);
    let mut unexpected = Vec::new();
    for n in 0..=27 {
        let rpc = super::ReadOnlyRpc::new(budget);
        let normal = rpc.read(
            &endpoint,
            ChainFamily::NeoN3,
            "getstateroot",
            json!([n]),
            budget,
        );
        let binary = rpc.binary_block(&endpoint, n, budget).map(Value::String);
        for (path, reply) in [("normal", normal), ("binary", binary)] {
            if n <= 3 || matches!(n, 19 | 20) {
                assert_eq!(reply.unwrap(), json!("fixture"));
            } else if reply.is_ok() || matches!(reply, Err(ChainQueryError::RateLimited { .. })) {
                unexpected.push((path, n));
            }
        }
    }
    assert!(unexpected.is_empty(), "{unexpected:?}");
}

#[test]
fn large_rpc_errors_omit_data_without_hiding_a_trusted_limit() {
    use serde_json::json;
    let mut body = json!({"jsonrpc":"2.0","id":CHAIN_REQUEST_ID,
        "error":{"code":-32601,"message":"Method not found","data":"fixture-private".repeat(18000)}});
    let failure = |reply: &serde_json::Value| {
        parse_result("getstateroot", &reply.to_string(), CHAIN_REQUEST_ID).unwrap_err()
    };
    let mut small = json!({"error":{"code":-32601,"message":"small method error","data":""}});
    let padding = super::MAX_ERROR_REPLY_BYTES - small.to_string().len();
    for (len, visible) in [(padding - 1, true), (padding, true), (padding + 1, false)] {
        small["error"]["data"] = json!("a".repeat(len));
        assert_eq!(
            failure(&small).message().contains("small method error"),
            visible
        );
    }
    let large = failure(&body);
    assert!(matches!(large, ChainQueryError::Unexpected(_)));
    assert!(large.message().len() < 160);
    assert!(large.message().contains("-32601"));
    assert!(large
        .message()
        .contains(&body.to_string().len().to_string()));
    body["error"]["code"] = json!("sensitive-code");
    assert!(!failure(&body).message().contains("sensitive"));
    body["error"]["code"] = json!(-32001);
    body["error"]["message"] = json!("Too many requests");
    assert!(matches!(
        failure(&body),
        ChainQueryError::RateLimited { .. }
    ));
    body["id"] = json!("other");
    assert!(matches!(failure(&body), ChainQueryError::Unexpected(_)));
}

#[test]
fn a_result_envelope_is_unwrapped() {
    let value = parse_result(
        "getblockcount",
        r#"{"jsonrpc":"2.0","id":"neonexus-chain-state","result":8123456}"#,
        CHAIN_REQUEST_ID,
    )
    .expect("a result should parse");
    assert_eq!(value.as_u64(), Some(8_123_456));
}

/// A node that answers with a JSON-RPC error is reachable — the request was
/// wrong or unsupported, which is a different problem from a dead endpoint.
#[test]
fn a_json_rpc_error_is_unexpected_not_unreachable() {
    let error = parse_result(
        "invokefunction",
        r#"{"jsonrpc":"2.0","id":"neonexus-chain-state","error":{"code":-32601,"message":"Method not found"}}"#, CHAIN_REQUEST_ID,
    )
    .expect_err("an error envelope must not parse as success");
    assert!(matches!(error, ChainQueryError::Unexpected(_)));
    assert!(error.message().contains("Method not found"));
}

#[test]
fn a_missing_result_is_reported_rather_than_defaulted() {
    let error = parse_result(
        "getcommittee",
        r#"{"jsonrpc":"2.0","id":"neonexus-chain-state"}"#,
        CHAIN_REQUEST_ID,
    )
    .expect_err("an envelope with no result is not success");
    assert!(error.message().contains("no result"));
}

#[test]
fn non_json_is_reported_as_unexpected() {
    let error = parse_result(
        "getversion",
        "<html>502 Bad Gateway</html>",
        CHAIN_REQUEST_ID,
    )
    .expect_err("HTML is not a JSON-RPC response");
    assert!(matches!(error, ChainQueryError::Unexpected(_)));
}

/// A FAULTed contract call returns HTTP 200 with a well-formed envelope. Taking
/// its stack at face value would read a failed invocation as an empty answer —
/// reporting "nobody holds this role" when the truth is "the call did not run".
#[test]
fn a_faulted_invocation_is_not_mistaken_for_an_empty_answer() {
    let result = serde_json::json!({
        "state": "FAULT",
        "exception": "Specified argument was out of the range of valid values.",
        "stack": []
    });
    let error = invocation_stack("getDesignatedByRole", &result)
        .expect_err("a FAULT must not be read as a result");
    assert!(error.message().contains("FAULT"));
    assert!(error.message().contains("out of the range"));
}

#[test]
fn a_halted_invocation_yields_its_first_stack_item() {
    let result = serde_json::json!({
        "state": "HALT",
        "stack": [{ "type": "Array", "value": [] }]
    });
    let item = invocation_stack("getDesignatedByRole", &result).expect("HALT yields a stack");
    assert_eq!(item["type"], "Array");
}

#[test]
fn read_bounded_response_rejects_oversized_payloads() {
    use super::{read_bounded_response, MAX_RPC_RESPONSE_BYTES};

    let within_limit = [b'a'; 128];
    let ok = read_bounded_response("getversion", &within_limit[..]);
    assert!(matches!(ok, Ok(s) if s.len() == 128));

    let over_limit = vec![b'a'; MAX_RPC_RESPONSE_BYTES + 1];
    let err = read_bounded_response("getversion", &over_limit[..]);
    assert!(matches!(err, Err(ChainQueryError::Unexpected(msg)) if msg.contains("exceeded")));
}

#[test]
fn read_only_rpc_allowlist_blocks_mutating_and_non_array_requests() {
    use super::{call_read_only_rpc, NEOX_READ_ONLY_RPC_METHODS, NEO_N3_READ_ONLY_RPC_METHODS};
    use crate::types::ChainFamily;

    assert!(NEO_N3_READ_ONLY_RPC_METHODS.contains(&"getversion"));
    assert!(NEO_N3_READ_ONLY_RPC_METHODS.contains(&"getcommittee"));
    assert!(NEOX_READ_ONLY_RPC_METHODS.contains(&"eth_blockNumber"));

    let blocked = call_read_only_rpc(
        "http://127.0.0.1:10332",
        ChainFamily::NeoN3,
        "sendrawtransaction",
        serde_json::json!([]),
        std::time::Duration::from_millis(50),
    )
    .expect_err("broadcast RPC must be blocked");
    assert!(matches!(blocked, ChainQueryError::Unexpected(msg) if msg.contains("read-only")));

    let evm_blocked = call_read_only_rpc(
        "http://127.0.0.1:8545",
        ChainFamily::NeoX,
        "eth_sendRawTransaction",
        serde_json::json!([]),
        std::time::Duration::from_millis(50),
    )
    .expect_err("EVM tx broadcast RPC must be blocked");
    assert!(matches!(evm_blocked, ChainQueryError::Unexpected(msg) if msg.contains("read-only")));

    let bad_params = call_read_only_rpc(
        "http://127.0.0.1:10332",
        ChainFamily::NeoN3,
        "getversion",
        serde_json::json!({"not": "an array"}),
        std::time::Duration::from_millis(50),
    )
    .expect_err("non-array JSON params must be rejected");
    assert!(matches!(bad_params, ChainQueryError::Unexpected(msg) if msg.contains("array")));
}

#[test]
fn read_only_sequence_reuses_a_connection_and_never_accepts_writes() {
    use crate::types::ChainFamily;
    use axum::{extract::ConnectInfo, routing::post, Json, Router};
    use std::{net::SocketAddr, time::Duration};
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let endpoint=runtime.block_on(async{
        let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr=listener.local_addr().unwrap();
        let app=Router::new().route("/",post(|ConnectInfo(peer):ConnectInfo<SocketAddr>,Json(req):Json<serde_json::Value>|async move{
            Json(serde_json::json!({"result":peer.port(),"jsonrpc":"2.0","id":req["id"]}))
        }));
        tokio::spawn(async move{axum::serve(listener,app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap()});
        format!("http://{addr}")
    });
    let timeout = Duration::from_secs(3);
    let pool = super::ReadOnlyRpc::new(timeout);
    let read = |method| {
        pool.read(
            &endpoint,
            ChainFamily::NeoX,
            method,
            serde_json::json!([]),
            timeout,
        )
    };
    let first = read("eth_chainId").unwrap();
    assert!(read("eth_sendRawTransaction").is_err());
    assert_eq!(read("eth_blockNumber").unwrap(), first);
    assert_eq!(read("eth_gasPrice").unwrap(), first);
}
