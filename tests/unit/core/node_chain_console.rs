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
