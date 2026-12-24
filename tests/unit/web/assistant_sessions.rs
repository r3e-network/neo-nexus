use super::*;

#[test]
fn cancellation_releases_chat_and_logout_does_not_restore_it() -> Result<()> {
    let sessions = Conversations::default();
    let key = crate::snapshots::sha256_bytes(b"test-session");
    sessions.with(&key, |chat| {
        chat.busy = true;
        Ok(())
    })?;
    {
        let _cancelled = Reservation(&sessions, &key);
    }
    sessions.with(&key, |chat| {
        assert!(!chat.busy);
        chat.busy = true;
        Ok(())
    })?;
    {
        let late = Reservation(&sessions, &key);
        sessions.forget("test-session");
        assert!(late
            .finish(|_| -> Result<()> { panic!("saved after logout") })
            .is_err());
        assert!(sessions.0.lock().unwrap().is_empty());
    }
    assert!(sessions.0.lock().unwrap().is_empty());
    Ok(())
}

#[test]
fn an_unpublished_receipt_form_is_bound_only_once() {
    use crate::types::{Network, NodeChoice, NodeStatus, NodeType};
    let node = NodeChoice {
        id: "source".into(),
        name: "fixture".into(),
        network: Network::Testnet,
        node_type: NodeType::NeoRs,
        runtime_version: String::new(),
        rpc_port: 1234,
        status: NodeStatus::Running,
        pid: None,
        last_process_event: Some(4),
        lab_magic: None,
    };
    let mut lookup = ReceiptLookup {
        ticket: "unpublished".into(),
        route: None,
        target: Target {
            id: node.id.clone(),
            network: node.network,
            kind: node.node_type,
            receipt_process: Some((&node).into()),
            receipt_mark: None,
            witness: None,
        },
    };
    let mut nodes = [node];
    lookup.bind_for_display(&nodes, None);
    assert!(!lookup.target.available(&nodes, Some(4)));
    lookup.bind_for_display(&nodes, Some(4));
    assert!(lookup.target.available(&nodes, Some(4)));
    nodes[0].last_process_event = Some(5);
    lookup.bind_for_display(&nodes, Some(5));
    assert_eq!(lookup.target.receipt_mark.map(|mark| mark.event), Some(4));
    assert!(!lookup.target.available(&nodes, Some(5)));
}

#[test]
fn only_a_busy_conversation_is_reported_as_busy() {
    let (status, message) = submit_failure(anyhow::anyhow!("处理中"));
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert!(message.contains("助手忙"), "{message}");
    let (status, message) = submit_failure(anyhow::anyhow!("会话已满，请稍后重试。"));
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert!(message.contains("会话已满"), "{message}");
    let (status, message) = submit_failure(anyhow::anyhow!("助手暂时不可用。"));
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert!(message.contains("暂时不可用"), "{message}");
}
