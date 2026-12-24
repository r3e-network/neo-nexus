use super::*;

#[test]
fn redacts_quoted_values_and_recovery_phrases_even_with_spaces() {
    for line in [
        r#"boot --password "first second third" ready"#,
        "boot password='first second third' ready",
        "boot --mnemonic first second third",
        "boot seed_phrase=first second third",
        "boot authorization=Bearer third",
        "boot private_key = third",
        "boot --pass\u{0000}word third",
    ] {
        let masked = redact_sensitive_text(line);
        assert!(masked.contains(REDACTED_VALUE), "{masked}");
        assert!(!masked.contains("third"), "{masked}");
    }
}

#[test]
fn model_evidence_keeps_diagnostic_numbers_and_hides_location_strings() {
    let locations = [
        "localhost",
        "LoCaLhOsT:9090",
        "127.0.0.1:10332",
        "192.168.1.4",
        "10.1.2.3",
        "172.16.0.1:567",
        "172.31.0.9",
        "[::1]:9191",
        "fd00::ab",
        "fe80::1234%4",
        "[::ffff:127.0.0.1]:123",
        "169.254.0.8",
        "cache.lab.INTERNAL",
        "server.local.",
        "rpc=http://private-name:8080/path?token=sample",
        "wss://rpc.internal/ws",
        "rpc.default.svc:10332",
        "rpc.home.arpa",
        "rpc.intranet:10332",
        "peer:fd00::abcd",
        "peer:::1",
    ];
    for location in locations {
        let text = format!("WARN target={location} height=42\npeers=7\r\nINFO received");
        let masked = hide_model_locations(&text);
        assert_eq!(
            masked,
            format!("WARN {REDACTED_VALUE} height=42\npeers=7\r\nINFO received")
        );
    }
    for field in [
        "endpoint=rpc1:10332",
        "peer=nodeb:32",
        "HOST=server:2800/path",
    ] {
        assert_eq!(hide_model_locations(field), REDACTED_VALUE);
    }
    let measurements = "height:123 code:503 12:30:00 12:30:15Z peers=0";
    assert_eq!(hide_model_locations(measurements), measurements);
    let mut report = serde_json::json!({
        "endpoint":"rpc1:10332","peer":7,
        "status": "RUNNING", "proof":[1,null,{"detail":"peer=10.0.0.2 token=fixture-secret"}],
        "metrics":"2026-01-01T12:00:00Z 0.5ms rpc=503", "height": 1,
        "nested":[{"password":"fixture-secret","accessToken":{"raw":"fixture-secret"},"ready":false}]
    });
    redact_model_evidence(&mut report);
    assert_eq!(report["nested"][0]["ready"], false);
    assert_eq!(report["nested"][0]["accessToken"], REDACTED_VALUE);
    assert_eq!(report["proof"][0], 1);
    assert_eq!(report["endpoint"], REDACTED_VALUE);
    assert_eq!(report["peer"], 7);
    assert!(report["proof"][1].is_null());
    assert!(!report.to_string().contains("fixture-secret"));
    assert!(!report.to_string().contains("10.0.0.2"));
    assert_eq!(report["metrics"], "2026-01-01T12:00:00Z 0.5ms rpc=503");
}

#[test]
fn explicit_location_fields_hide_hosts_but_keep_other_measurements() {
    for field in [
        "host=fixture-node",
        "rpc_host:fixture-node",
        "endpoint: fixture-node:10332",
        "HOST = fixture-node:2081",
        "peer: fixture-node:10333",
        "rpc_endpoint=fixture-node/peer",
        "p2p_endpoint='fixture-node'",
        r#"{"endpoint": "fixture-node:10332","height":42}"#,
        "count=7,peer=fixture-node,peers=8",
        "host=fixture-node，height=42",
        "peer: fixture-node。",
        "(rpc_host=fixture-node:20332)",
        "（host=fixture-node）",
    ] {
        let source = format!("WARN {field} delay=15s\npeers=9");
        let safe = hide_model_locations(&source);
        assert!(!safe.contains("fixture-node"), "{field}");
        assert!(safe.ends_with(" delay=15s\npeers=9"));
        if field.contains("height=42") {
            assert!(safe.contains("height=42"));
        } else if field.contains("height") {
            assert!(safe.contains(r#""height":42"#));
        }
        if field.starts_with("count=") {
            assert!(safe.contains("count=7") && safe.contains("peers=8"));
        }
    }
    for ordinary in [
        "peer=2 peers=3 peer: 0 12:30:00 UTC height=42",
        "host + peer = 3, host == peer, somehost=keep",
        "host: null peer=false peer: 12:30:15Z",
        "endpoint= peers=2\nhost:\nready",
        "my peer is fixture-node; this is ordinary prose",
    ] {
        assert_eq!(hide_model_locations(ordinary), ordinary);
    }
}

#[test]
fn structured_location_fields_also_hide_single_label_hosts() {
    for key in [
        "host",
        "RPC_HOST",
        "endpoint",
        "rpc_endpoint",
        "p2p_endpoint",
        "peer",
    ] {
        let mut value = serde_json::json!({key:"fixture-node", "count":9, "peers": ["ok"], "other": "fixture-node"});
        redact_model_evidence(&mut value);
        assert_eq!(value[key], REDACTED_VALUE, "{key}");
        assert_eq!(value["other"], "fixture-node");
        assert_eq!(value["count"], 9);
        assert_eq!(value["peers"][0], "ok");
    }
    let mut plain = serde_json::json!({"peer":2,"host":null,"endpoint":"","rpc_host":"12:30:00","rpc_endpoint":false});
    let before = plain.clone();
    redact_model_evidence(&mut plain);
    assert_eq!(plain, before);
}

#[test]
fn sensitive_keys_preserve_case_separator_and_punctuation_rules() {
    for raw in ["--BEARER", "['Basic']:", "{TOKEN},", "token"] {
        assert!(patterns::sensitive_value_extends_to_next(raw), "{raw}");
    }
    for raw in [
        "--PRIVATE_KEY",
        r#""wAllEt_Key":"#,
        "access-token",
        "--auth",
        "中文--JWT",
    ] {
        assert!(patterns::is_sensitive_arg(raw), "{raw}");
    }
    for raw in ["", "中文", "主机名", "request_id", "tokenizer", "ßtatus"] {
        assert!(!patterns::is_sensitive_arg(raw), "{raw}");
        assert!(!patterns::sensitive_value_extends_to_next(raw), "{raw}");
    }
    assert_eq!(
        patterns::redact_embedded_sensitive_values("peer?count=7&height=5#api"),
        None
    );
    let masked =
        patterns::redact_embedded_sensitive_values("peer?count=7&API_KEY=x;token=y#keep").unwrap();
    assert_eq!(
        masked,
        format!("peer?count=7&API_KEY={REDACTED_VALUE};token={REDACTED_VALUE}#keep")
    );
}

#[test]
fn sensitive_fragments_match_ascii_case_and_ignore_empty_separators_only_between_parts() {
    for key in [
        "--HEADER_ApI_-_KeY",
        "service---aCcEsS_KEy",
        r#""chat_-ID","#,
        "节点--WALLET_--key",
        "RoUtInG___KeY",
        "node-PRIVATE_key",
        "客户端-cLiEnTsEcReT",
    ] {
        assert!(patterns::is_sensitive_arg(key), "{key}");
        let log = format!("before\n{{\"{key}\":\"fixture-hidden\nsecond-line\"}}\nafter");
        if !key.contains('"') {
            let masked = redact_multiline(&log);
            assert!(
                !masked.contains("fixture-hidden") && !masked.contains("second-line"),
                "{key}"
            );
            assert_eq!(masked.lines().count(), 4);
        }
    }
    for key in [
        "api.KEy",
        "private-x-key",
        "JWT名",
        "ſecret",
        "access—key",
        "api_钥_key",
        "chat_IDs",
    ] {
        assert!(!patterns::is_sensitive_arg(key), "{key}");
    }
    for key in ["_token", "token_", "x--Bearer", "'--TOKEN'", "--Bearer-"] {
        assert!(patterns::is_sensitive_arg(key), "{key}");
        assert!(!patterns::sensitive_value_extends_to_next(key), "{key}");
    }
    // Basic is a continuation marker, not an independent sensitive fragment.
    for key in ["'--basic'", "--BasiC-"] {
        assert!(!patterns::is_sensitive_arg(key), "{key}");
        assert!(!patterns::sensitive_value_extends_to_next(key), "{key}");
    }
    assert!(patterns::sensitive_value_extends_to_next("--['BeArEr']"));
    assert_eq!(
        patterns::redact_json_like_sensitive_values(r#"{"ID":3,"中文":"INFO"}"#),
        None
    );
}

#[test]
fn log_values_cover_rpc_aliases_and_url_userinfo() {
    for key in ["accessToken", "refreshToken", "walletKey", "clientSecret"] {
        let log = format!("before\n{{\"{key}\":\"fixture-hidden\nnext-secret-line\"}}\nafter");
        let safe = redact_multiline(&log);
        assert!(
            !safe.contains("fixture-hidden") && !safe.contains("next-secret-line"),
            "{key}"
        );
        assert_eq!(safe.lines().count(), 4);
        assert_eq!(safe.lines().last(), Some("after"));
    }
    for url in [
        "https://fixture-hidden:dummy@example.invalid/rpc",
        "rpc=http://fixture-hidden@example.invalid",
        r#"{"origin":"wss://user:fixture-hidden@example.invalid/"}"#,
    ] {
        let masked = redact_sensitive_text(url);
        assert!(!masked.contains("fixture-hidden"));
        assert!(masked.contains(REDACTED_VALUE));
    }
}

#[test]
fn rpc_redaction_preserves_arrays_hashes_and_whitespace() {
    let mut data = serde_json::json!({"height":101,"hash":"0x123abc","name":"two  spaces","nested":[{"accessToken":"value1","private_key":"value2","query":"?api_key=value3"}]});
    redact_rpc_result(&mut data);
    assert_eq!(data["height"], 101);
    assert_eq!(data["name"], "two  spaces");
    assert_eq!(data["hash"], "0x123abc");
    assert!(!data.to_string().contains("value"));
}

#[test]
fn redacts_sensitive_argv_shapes() {
    let redacted = redact_sensitive_args(&[
        "--api-key:abc123".to_string(),
        "--mnemonic".to_string(),
        "twelve secret words".to_string(),
        "--authorization".to_string(),
        "Bearer".to_string(),
        "node-access-token".to_string(),
        "--public-rpc".to_string(),
        "http://127.0.0.1:10332".to_string(),
        "--seed=raw-seed".to_string(),
        "--wallet_key".to_string(),
        "wallet-private".to_string(),
    ]);

    assert_eq!(
        redacted,
        [
            "--api-key:<redacted>",
            "--mnemonic",
            REDACTED_VALUE,
            "--authorization",
            REDACTED_VALUE,
            REDACTED_VALUE,
            "--public-rpc",
            "http://127.0.0.1:10332",
            "--seed=<redacted>",
            "--wallet_key",
            REDACTED_VALUE,
        ]
    );
}

#[test]
fn redacts_sensitive_text_shapes() {
    let redacted = redact_sensitive_text(
        "Authorization: Bearer node-access-token api_key:abc123 seed=raw-seed webhook=https://hooks.example/token",
    );

    assert!(redacted.contains("Authorization:<redacted>"));
    assert!(redacted.contains("api_key:<redacted>"));
    assert!(redacted.contains("seed=<redacted>"));
    assert!(redacted.contains("webhook=<redacted>"));
    assert!(!redacted.contains("node-access-token"));
    assert!(!redacted.contains("abc123"));
    assert!(!redacted.contains("raw-seed"));
    assert!(!redacted.contains("hooks.example"));
}

#[test]
fn redacts_sensitive_query_values_after_public_parameters() {
    let redacted = redact_sensitive_text(
        "callback=https://node.example/cb?network=testnet&access_token=abc123&height=42 jwt=header.payload.signature",
    );

    assert!(redacted.contains("network=testnet"));
    assert!(redacted.contains("access_token=<redacted>"));
    assert!(redacted.contains("height=42"));
    assert!(redacted.contains("jwt=<redacted>"));
    assert!(!redacted.contains("abc123"));
    assert!(!redacted.contains("header.payload.signature"));
}

#[test]
fn redacts_sensitive_query_values_in_args() {
    let redacted = redact_sensitive_args(&[
        "--rpc-url".to_string(),
        "https://node.example/rpc?network=mainnet&token=abc123&height=99".to_string(),
        "--cookie".to_string(),
        "session-cookie".to_string(),
    ]);

    assert_eq!(
        redacted,
        [
            "--rpc-url",
            "https://node.example/rpc?network=mainnet&token=<redacted>&height=99",
            "--cookie",
            REDACTED_VALUE,
        ]
    );
}

#[test]
fn redacts_alert_provider_secret_keys() {
    let redacted = redact_sensitive_text(
        r#"{"routing_key":"pager-key","chat_id":"-100123"} https://events.pagerduty.com/v2/enqueue?routing_key=pager-key&dedup_key=node-1"#,
    );

    assert!(redacted.contains("routing_key"));
    assert!(redacted.contains("chat_id"));
    assert!(redacted.contains(REDACTED_VALUE));
    assert!(redacted.contains("dedup_key=node-1"));
    assert!(!redacted.contains("pager-key"));
    assert!(!redacted.contains("-100123"));
}

#[test]
fn redacts_secret_nested_in_single_line_json_object() {
    let redacted = redact_sensitive_text(r#"loaded {"database":{"password":"pg-secret"}} done"#);

    assert!(
        !redacted.contains("pg-secret"),
        "nested secret leaked: {redacted}"
    );
    assert!(redacted.contains("password"));
    assert!(redacted.contains(REDACTED_VALUE));
    assert!(
        redacted.contains("done"),
        "trailing non-secret token was dropped: {redacted}"
    );
}

#[test]
fn redacts_every_element_of_an_array_valued_secret() {
    let redacted = redact_sensitive_text(r#"{"token":["abc","def"]}"#);

    assert!(!redacted.contains("abc"), "array secret leaked: {redacted}");
    assert!(!redacted.contains("def"), "array secret leaked: {redacted}");
    assert!(redacted.contains(REDACTED_VALUE));
}

#[test]
fn redacts_secret_in_array_of_objects() {
    let redacted = redact_sensitive_text(r#"{"items":[{"token":"t1"},{"token":"t2"}]}"#);

    assert!(!redacted.contains("t1"), "first secret leaked: {redacted}");
    assert!(!redacted.contains("t2"), "second secret leaked: {redacted}");
}

#[test]
fn keeps_words_that_merely_contain_a_sensitive_fragment() {
    for phrase in [
        "author wrote the report",
        "oauth flow completed",
        "secretary filed notes",
        "cookies were baked",
        "tokenizer initialized",
        "credentials directory missing",
    ] {
        assert_eq!(
            redact_sensitive_text(phrase),
            phrase,
            "ordinary diagnostic text was over-redacted"
        );
    }
}
