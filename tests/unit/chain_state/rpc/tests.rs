use super::{invocation_stack, parse_result};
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
fn a_result_envelope_is_unwrapped() {
    let value = parse_result(
        "getblockcount",
        r#"{"jsonrpc":"2.0","id":1,"result":8123456}"#,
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
        r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32601,"message":"Method not found"}}"#,
    )
    .expect_err("an error envelope must not parse as success");
    assert!(matches!(error, ChainQueryError::Unexpected(_)));
    assert!(error.message().contains("Method not found"));
}

#[test]
fn a_missing_result_is_reported_rather_than_defaulted() {
    let error = parse_result("getcommittee", r#"{"jsonrpc":"2.0","id":1}"#)
        .expect_err("an envelope with no result is not success");
    assert!(error.message().contains("no result"));
}

#[test]
fn non_json_is_reported_as_unexpected() {
    let error = parse_result("getversion", "<html>502 Bad Gateway</html>")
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
