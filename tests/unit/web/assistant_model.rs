use super::*;
use axum::{routing::post, Json, Router};
use std::sync::{Arc, Mutex};

#[test]
fn loopback_model_returns_only_an_intent_and_receives_limited_diagnostics() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let calls = Arc::new(Mutex::new(Vec::new()));
    let messages = calls.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move |Json(request): Json<Value>| {
            let mut calls = messages.lock().unwrap();
            calls.push(request);
            let content = match calls.len() {
                1 => r#"{"action":"restart","value":""}"#,
                2 => r#"{"action":"restart","confirm":true}"#,
                3 => r#"{"action":"shell","value":"unknown action"}"#,
                4 => r#"{"action":"stop","node":"not-selected"}"#,
                _ => "Insufficient samples",
            };
            async move { Json(json!({"choices":[{"message":{"content":content}}]})) }
        }),
    );
    let port = runtime.block_on(async {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = socket.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        port
    });
    let local = Local {
        model: "fixture".into(),
        port,
    };
    assert!(matches!(
        local.interpret("restart")?.action,
        super::super::intent::Action::Restart
    ));
    for _ in 0..3 {
        assert!(local.interpret("unrecognized").is_err());
    }
    let report = json!({"node_id":"private-fixture","health":{"state":"Stalled","reason":"private-fixture"},"progress":{"height":102},"raw_log":"private-fixture","signer":"private-fixture",
        "route_differences":{"unresolved":2,"route":"private-fixture","latest_age_seconds":15,"field":"private-fixture"},
        "audit":{"sampled_pairs":3,"pairs_with_disputes":1,"peer_id":"private-fixture","pairs_with_gaps":"private-fixture"}});
    assert_eq!(local.explain(&report)?, "Insufficient samples");
    let requests = calls.lock().unwrap();
    let last = &requests[4];
    assert_eq!(last["model"], "fixture");
    let evidence = last["messages"][1]["content"].as_str().unwrap();
    assert!(evidence.contains("102") && evidence.contains("Stalled"));
    let evidence_json: Value = serde_json::from_str(evidence)?;
    assert_eq!(evidence_json["audit"]["pairs_with_disputes"], 1);
    assert_eq!(
        evidence_json["route_differences"],
        json!({"unresolved":2,"latest_age_seconds":15})
    );
    assert_eq!(evidence_json["audit"]["sampled_pairs"], 3);
    assert!(evidence_json["audit"]["pairs_with_gaps"].is_null());
    assert!(!evidence.contains("private-fixture"));
    Ok(())
}

#[test]
fn log_redaction_keeps_lines_and_masks_continuations() {
    let text = crate::redaction::redact_multiline(
        "syncing\npassword\nhidden_password\nerror \"password\": \"private words\"\nready",
    );
    assert!(!text.contains("hidden_password") && !text.contains("private words"));
    assert!(text.starts_with("syncing\n") && text.ends_with("\nready"));
}
