use super::*;
use neo_nexus::{
    alerts::{AlertDeliveryReport, AlertDeliveryStatus, AlertRoutingPolicy},
    events::{EventKind, NewRuntimeEvent},
};
use serde_json::{json, Value};

#[test]
fn multi_select_scope_can_be_saved_and_rendered_without_widening_it() -> anyhow::Result<()> {
    let server = spawn_server();
    let chat = Chat::new(&server, "");
    let id = create_node(&server.db_path, "observer", 32000);
    let other = create_node(&server.db_path, "validator", 32002);
    let repo = Repository::open(&server.db_path)?;
    let submit = |body: &str| {
        post_form_as(
            &chat.http,
            &chat.session,
            &format!("{}/alerts/routing", server.base_url),
            body,
        )
    };
    let form=format!("enabled=Enabled&provider=generic&min_severity=warning&webhook_url=http%3A%2F%2F127.0.0.1%3A1%2Fprivate-hook&timeout_seconds=5&node_ids={id}&node_ids={other}&kinds=runtime-upgrade-review&kinds=consensus-witness-changed");
    assert_eq!(submit(&form).status(), 303);
    let policy = repo.load_alert_routing_policy()?;
    assert_eq!(policy.node_ids.len(), 2);
    assert_eq!(
        policy.kinds,
        vec![
            EventKind::ConsensusWitnessChanged,
            EventKind::RuntimeUpgradeReview
        ]
    );
    let html = get_page(
        &chat.http,
        &chat.session,
        &format!("{}/alerts", server.base_url),
    )
    .into_string()?;
    assert!(html.contains("value=\"runtime-upgrade-review\" selected"));
    assert!(html.contains(&format!("value=\"{id}\" selected")));
    assert!(!html.contains("private-hook"));
    submit(&form.replace("consensus-witness-changed", "unrecognized-event"));
    assert_eq!(repo.load_alert_routing_policy()?, policy);
    submit(&form.replace("enabled=Enabled", "enabled=unknown"));
    submit(&form.replace("node_ids=", "node_ids=bad%2C"));
    submit(&form.replace("http%3A", "bad%3A"));
    assert_eq!(repo.load_alert_routing_policy()?, policy);
    let mut saved = policy;
    saved.node_ids = vec!["removed-node".into()];
    saved.kinds = vec![EventKind::AlertRoutingPolicyUpdated];
    repo.save_alert_routing_policy(saved)?;
    let html = get_page(
        &chat.http,
        &chat.session,
        &format!("{}/alerts", server.base_url),
    )
    .into_string()?;
    assert!(html.contains("value=\"removed-node\" selected"));
    assert!(html.contains("value=\"alert-routing-policy-updated\" selected"));
    Ok(())
}

#[test]
fn delivery_evidence_uses_event_id_and_keeps_foreign_nodes_out_of_chat_and_mcp(
) -> anyhow::Result<()> {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path)?;
    let id = create_node(&server.db_path, "observer", 32100);
    let other = create_node(&server.db_path, "validator", 32102);
    let chat = Chat::new(&server, &id);
    for (subject, name, status, message) in [
        (&other, "validator", 403, "observer unrelated error"),
        (&id, "observer", 503, "retry service"),
    ] {
        let e = repo.record_event(NewRuntimeEvent {
            node_id: Some(subject.clone()),
            node_name: Some(name.into()),
            kind: EventKind::ConsensusWitnessChanged,
            severity: EventSeverity::Critical,
            message: "raw diagnostic evidence".into(),
        })?;
        repo.record_alert_delivery(&AlertDeliveryReport {
            event_id: e.id,
            route_label: "generic".into(),
            target: "http://127.0.0.1:1/hidden-target".into(),
            status: AlertDeliveryStatus::Failed,
            http_status: Some(status),
            message: message.into(),
        })?;
    }
    repo.save_alert_routing_policy(AlertRoutingPolicy {
        enabled: true,
        webhook_url: Some("http://127.0.0.1:1/private-hook".into()),
        node_ids: vec![id.clone()],
        kinds: vec![EventKind::ConsensusWitnessChanged],
        ..Default::default()
    })?;
    let html = get_page(
        &chat.http,
        &chat.session,
        &format!("{}/alerts?node={id}", server.base_url),
    )
    .into_string()?;
    assert!(html.contains("retry service") && html.contains("consensus-witness-changed"));
    assert!(!html.contains("observer unrelated error") && !html.contains("hidden-target"));
    let answer = chat.ask("告警投递");
    assert!(
        answer.contains("HTTP 503") && answer.contains("未覆盖") && !answer.contains("HTTP 403")
    );
    assert!(!answer.contains("private-hook") && !answer.contains("raw diagnostic evidence"));
    assert!(chat.ask("诊断").contains("核对重试队列"));
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&id))?;
    let token = repo
        .create_api_token(
            "alert-test",
            vec![TokenPermission::HermesAgent(id.clone())],
            None,
        )?
        .1;
    let body = json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"get_alert_status","arguments":{}}});
    let (status, raw) = mcp_call(&chat.http, &server.base_url, &id, &token, &body.to_string());
    assert_eq!(status, 200);
    let report = &serde_json::from_str::<Value>(&raw)?["result"]["structuredContent"];
    assert_eq!(report["failed"], 1);
    assert_eq!(report["recent"][0]["http"], 503);
    assert!(
        !raw.contains("HTTP 403")
            && !raw.contains("private-hook")
            && !raw.contains("hidden-target")
            && !raw.contains("raw diagnostic evidence")
            && !raw.contains(&other)
    );
    Ok(())
}

#[test]
fn route_controls_require_confirmation_and_recheck_the_hidden_destination() -> anyhow::Result<()> {
    let server = spawn_server();
    let chat = Chat::new(&server, "");
    let id = create_node(&server.db_path, "validator", 32009);
    let repo = Repository::open(&server.db_path)?;
    assert!(chat.ask("恢复告警投递").contains("先在告警页"));
    assert!(!chat
        .ask("设置告警节点 https://example.org/private-hook")
        .contains("private-hook"));
    let mut p = AlertRoutingPolicy {
        webhook_url: Some("http://127.0.0.1:1/private-hook".into()),
        ..Default::default()
    };
    repo.save_alert_routing_policy(p.clone())?;
    let key = chat.propose("恢复告警投递");
    assert!(!repo.load_alert_routing_policy()?.enabled);
    p.webhook_url = Some("http://127.0.0.1:1/private-other".into());
    repo.save_alert_routing_policy(p.clone())?;
    assert!(chat.confirm(&key).contains("已变化"));
    assert_eq!(repo.load_alert_routing_policy()?, p);
    for cmd in [
        "恢复告警投递",
        "设置告警类型 共识 升级 节点健康",
        "设置告警节点 validator",
        "设置告警级别 严重",
    ] {
        let nonce = chat.propose(cmd);
        let page = chat.confirm(&nonce);
        assert!(page.contains("已更新工作区告警投递"));
        assert!(!page.contains("private-other"));
    }
    let active = repo.load_alert_routing_policy()?;
    assert!(active.enabled);
    assert_eq!(active.node_ids, [id]);
    assert_eq!(active.min_severity.label(), "critical");
    assert!(active.kinds.contains(&EventKind::ConsensusWitnessChanged));
    for invalid in [
        "设置告警节点 不存在",
        "设置告警类型 全部 共识",
        "设置告警类型",
        "设置告警级别 xxx",
    ] {
        assert!(!chat.ask(invalid).contains("name=\"confirm\""));
    }
    assert_eq!(repo.load_alert_routing_policy()?, active);
    chat.confirm(&chat.propose("设置告警类型 全部"));
    chat.confirm(&chat.propose("暂停告警投递"));
    let paused = repo.load_alert_routing_policy()?;
    assert!(paused.kinds.is_empty());
    assert!(!paused.enabled);
    assert_eq!(paused.webhook_url, p.webhook_url);
    Ok(())
}
