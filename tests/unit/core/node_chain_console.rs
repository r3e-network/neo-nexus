use super::*;
use crate::types::{Network, NodeStatus, NodeType, StorageEngine};
use std::path::PathBuf;

fn node() -> NodeConfig {
    NodeConfig {
        id: "node-console".to_string(),
        name: "console node".to_string(),
        node_type: NodeType::NeoGo,
        network: Network::Testnet,
        binary_path: PathBuf::from("/opt/neo/neo-go"),
        args: Vec::new(),
        runtime_version: "0.110.0".to_string(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 30332,
        p2p_port: 30333,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    }
}

#[test]
fn streamed_console_replies_match_pretty_json_at_each_surface_limit() {
    use serde_json::json;
    for limit in [MAX_CONSOLE_OUTPUT_BYTES, MAX_TOOL_OUTPUT_BYTES] {
        for value in [
            json!("x".repeat(limit - 3)),
            json!("x".repeat(limit - 2)),
            json!("x".repeat(limit - 1)),
            json!(format!("{}🦀", "x".repeat(limit - 2))),
            json!({"password": "fixture-secret", "quoted": ["a\nb","\"c\"","汉"]}),
            json!({"label  text":"中文\u{0}  原样\n\t内容","nested":["b\r\nc"]}),
            json!(vec!["entry"; 30000]),
            json!("y".repeat(2 * 1024 * 1024 - 32)),
        ] {
            let mut clean = value.clone();
            crate::redaction::redact_rpc_result(&mut clean);
            let rendered = serde_json::to_string_pretty(&clean).unwrap();
            let (reply, expected) = if limit == MAX_TOOL_OUTPUT_BYTES {
                (
                    ConsoleReply::render_tool("getblock", value).unwrap(),
                    bounded_tool_output(&rendered),
                )
            } else {
                (
                    ConsoleReply::render_page("getblock", value).unwrap(),
                    bounded_console_output(&rendered),
                )
            };
            assert_eq!(reply.bytes(), rendered.len());
            assert_eq!(reply.prefix.len(), rendered.len().min(limit));
            assert_eq!(reply.finish(""), expected);
        }
    }
}

#[test]
fn web_rpc_hides_hosts_before_cutting_any_prefix() {
    use serde_json::json;
    for limit in [MAX_CONSOLE_OUTPUT_BYTES, MAX_TOOL_OUTPUT_BYTES, 12000] {
        let payload = json!(format!(
            "{}fixture-host.internal rest",
            "x ".repeat((limit - 8) / 2)
        ));
        let text = match limit {
            MAX_CONSOLE_OUTPUT_BYTES => ConsoleReply::render_page("getversion", payload)
                .unwrap()
                .finish(""),
            MAX_TOOL_OUTPUT_BYTES => ConsoleReply::render_tool("getversion", payload)
                .unwrap()
                .finish(""),
            _ => ConsoleReply::render_chat("getversion", payload, limit).unwrap(),
        };
        assert!(!text.contains("fixture"));
    }
    let long = json!("🦀".repeat(30_000));
    let prefix = ConsoleReply::render_chat("getblock", long, 12000).unwrap();
    assert!(prefix.len() <= 4 * 12001);
    assert!(prefix.chars().count() > 12000 && !prefix.contains('\u{fffd}'));
}

#[test]
fn bounded_console_output_keeps_a_short_answer_whole() {
    let answer = "{\n  \"result\": 42\n}";
    assert_eq!(bounded_console_output(answer), answer);
}

#[test]
fn bounded_console_output_clips_on_a_char_boundary_and_says_what_it_left_out() {
    // The limit falls inside the two-byte character, so a byte-slice cut would
    // panic and a lossy one would emit a replacement character.
    let body = format!(
        "{}{}{}",
        "a".repeat(MAX_CONSOLE_OUTPUT_BYTES - 1),
        "é",
        "b".repeat(64)
    );
    let bounded = bounded_console_output(&body);
    assert!(bounded.starts_with(&"a".repeat(MAX_CONSOLE_OUTPUT_BYTES - 1)));
    assert!(!bounded.contains('é'));
    assert!(bounded.contains(&format!("{} bytes in the rendered answer", body.len())));
    assert!(bounded.contains("--node-rpc-json"));
}

/// A model reads its answer into a context window, so the tool bound is
/// smaller than the page's — and it names a way out an agent can actually
/// take, because it cannot run the CLI the page's sentence points at.
#[test]
fn bounded_tool_output_clips_on_a_char_boundary_and_names_a_way_out() {
    let body = format!(
        "{}{}{}",
        "a".repeat(MAX_TOOL_OUTPUT_BYTES - 1),
        "é",
        "b".repeat(64)
    );
    let bounded = bounded_tool_output(&body);
    assert!(bounded.starts_with(&"a".repeat(MAX_TOOL_OUTPUT_BYTES - 1)));
    assert!(!bounded.contains('é'));
    assert!(bounded.contains(&format!("{} bytes in the rendered answer", body.len())));
    assert!(bounded.contains("node page console"));
    assert!(!bounded.contains("--node-rpc-json"));
    assert_eq!(bounded_tool_output("{\"result\": 42}"), "{\"result\": 42}");
}

#[test]
fn console_event_journals_an_answered_command_with_its_size() {
    let answer = "{\"result\": 7}".to_string();
    let event = console_event(
        &node(),
        "the node page console",
        "getblockcount",
        "[]",
        &Ok(answer.clone()),
    );
    assert_eq!(event.kind, EventKind::RpcConsoleCommand);
    assert_eq!(event.severity, EventSeverity::Info);
    assert_eq!(event.node_id.as_deref(), Some("node-console"));
    assert_eq!(event.node_name.as_deref(), Some("console node"));
    assert!(event.message.contains("getblockcount"));
    assert!(event
        .message
        .contains(&format!("answered ({} bytes rendered)", answer.len())));
}

/// The node page lists this node's console history. An operator reading it
/// has to be able to tell their own query from one an agent ran by itself.
#[test]
fn console_event_names_who_asked() {
    let asked = console_event(
        &node(),
        "the Hermes agent",
        "getblockcount",
        "[]",
        &Ok("{}".to_string()),
    );
    assert!(asked.message.contains("the Hermes agent"));
    let own = console_event(
        &node(),
        "the node page console",
        "getblockcount",
        "[]",
        &Ok("{}".to_string()),
    );
    assert!(own.message.contains("the node page console"));
    assert!(!own.message.contains("the Hermes agent"));
}

/// A refusal is an answer to a question someone chose to ask. Recording it as
/// a warning sent every mistyped method to the alert route.
#[test]
fn console_event_journals_a_refused_command_as_an_informational_entry() {
    let event = console_event(
        &node(),
        "the node page console",
        "sendrawtransaction",
        "[]",
        &Err("not in the read-only allowlist".to_string()),
    );
    assert_eq!(event.kind, EventKind::RpcConsoleCommand);
    assert_eq!(event.severity, EventSeverity::Info);
    assert!(event.message.contains("refused"));
    assert!(event.message.contains("not in the read-only allowlist"));
}

#[test]
fn console_event_bounds_refusal_details_and_masks_secrets() {
    for method in [
        "x".repeat(262144),
        "汉".repeat(262144),
        "host=fixture-node".into(),
    ] {
        let detail = format!(
            "permission denied password=fixture-value {}",
            "汉".repeat(262144)
        );
        let event = console_event(&node(), "the Hermes agent", &method, "[]", &Err(detail));
        assert!(event.message.contains("refused: permission denied"));
        assert!(!event.message.contains("fixture"));
        assert!(
            event.message.chars().count() < 220,
            "{}",
            event.message.len()
        );
        assert!(!event.message.contains('\u{fffd}'));
    }
}

#[test]
fn console_journal_masks_locations_before_clipping_a_refusal() {
    for detail in [
        "getversion: http://127.0.0.1:30332/fixture-path unreachable".into(),
        "getversion: rpc_host=fixture-node endpoint=fixture-node:30332".into(),
        "getversion: peer=[::1]:30332, peer=10.1.2.3, endpoint=fixture.internal".into(),
        r#"getversion returned error: {"code":-1,"message":"{\"token\":\"fixture-secret\"}"}"#
            .into(),
        format!("{}fixture.internal:30332 failed", "a ".repeat(56)),
        format!("{}fixture.internal:30332 failed", "汉 ".repeat(56)),
        format!(
            "permission denied {}fixture.internal",
            "fixture".repeat(50000)
        ),
    ] {
        let event = console_event(&node(), "--node-rpc-json", "getversion", "[]", &Err(detail));
        assert!(event
            .message
            .contains("--node-rpc-json · getversion [] refused:"));
        for secret in ["fixture", "127.0.0.1", "10.1.2.3", "::1", "30332"] {
            assert!(!event.message.contains(secret), "leaked {secret}");
        }
    }
}

#[test]
fn console_journal_never_quotes_string_or_nested_parameters() {
    let answer = Ok("原始".into());
    for params in [
        r#"["x","{\"token\":\"fixture-zz\"}"]"#.into(),
        r#"["http:\/\/fixture.internal",{"host":"fixture-node"}]"#.into(),
        r#"["--password", "fixture-zz"]"#.into(),
        r#"[["fixture-zz"], {"accessToken":"fixture-zz"}]"#.into(),
        r#"["fixture-zz"#.into(),
        format!(r#"["{}","password=fixture-zz"]"#, "a".repeat(93)),
        format!(r#"["{}","password=fixture-zz"]"#, "汉".repeat(96)),
        format!(r#"["fixture-zz{}"]"#, "x".repeat(262144)),
    ] {
        for outcome in [&answer, &Err("RPC refused".into())] {
            let event = console_event(&node(), "--node-rpc-json", "getblock", &params, outcome);
            assert!(!event.message.contains("fixture"));
            assert!(event.message.contains("--node-rpc-json · getblock"));
            assert_eq!(
                event.message.contains("answered (6 bytes rendered)"),
                outcome.is_ok()
            );
        }
    }
    let public = console_event(
        &node(),
        "--node-rpc-json",
        "getblock",
        "[0,true,null]",
        &answer,
    );
    assert!(public
        .message
        .contains("[0,true,null] answered (6 bytes rendered)"));
}

#[test]
fn console_event_bounds_the_params_it_journals() {
    let params = format!("[\"{}\"]", "9".repeat(4096));
    let event = console_event(
        &node(),
        "the node page console",
        "getblock",
        &params,
        &Ok(String::new()),
    );
    assert!(event.message.len() < params.len());
    assert!(event.message.contains("getblock"));
}

/// The console form takes free text, so the method is bounded and redacted
/// exactly like the params: one request must not be able to write megabytes
/// into the event table.
#[test]
fn console_event_bounds_the_method_it_journals() {
    let method = "getblock".to_string() + &"9".repeat(4096);
    let event = console_event(
        &node(),
        "the node page console",
        &method,
        "[]",
        &Ok(String::new()),
    );
    assert!(event.message.len() < method.len());
    assert!(event.message.contains("getblock"));
}
