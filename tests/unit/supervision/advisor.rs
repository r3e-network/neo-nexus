use super::recommendation;
#[test]
fn background_model_can_only_rank_known_checks() {
    let response = recommendation(r#"["third_client","execution"]"#, false).unwrap();
    assert!(response.contains("third independent client"));
    assert!(response.contains("application logs"));
    assert!(recommendation(r#"["witness","third_client"]"#, false)
        .unwrap()
        .contains("签名巡检"));
    assert!(recommendation(r#"["witness"]"#, true).is_none());
    assert!(recommendation(r#"["inspection_source"]"#, false)
        .unwrap()
        .contains("创世块"));
    assert!(recommendation(r#"["inspection_source"]"#, true).is_none());
    for invalid in [
        "[]",
        r#"["rpc","rpc"]"#,
        r#"["stop"]"#,
        r#"["peers","rpc","clock"]"#,
        r#"{"approve":true}"#,
        "restart",
    ] {
        assert!(recommendation(invalid, false).is_none());
        assert!(recommendation(invalid, true).is_none());
    }
}

#[test]
fn neofs_assessment_links_the_original_event_and_discards_removed_targets() {
    use super::{Endpoint, EventKind, Incident, Instant, Target};
    let dir = tempfile::tempdir().unwrap();
    let (engine, _) = crate::supervision::tests::log_collection_state(dir.path());
    let ep = Endpoint::new("storage-a", "storage", 19101).unwrap();
    let repo = &engine.repository;
    repo.set_neofs_monitor(&ep, true).unwrap();
    let record = |raw| {
        Incident {
            target: Target::NeoFs(ep.clone(), 42),
            evidence: serde_json::Value::Null,
            kind: "NeoFS",
            created: Instant::now(),
        }
        .record(&engine, Some(raw))
    };
    let results = || {
        repo.list_events(crate::events::RuntimeEventFilter::of_kind(
            EventKind::AgentAssessment,
            20,
        ))
        .unwrap()
    };
    record(r#"["epoch","replicas"]"#);
    let first = results().pop().unwrap();
    assert!(first.node_id.is_none() && first.message.contains("#42"));
    assert!(first.message.contains("独立节点") && first.message.contains("副本策略"));
    record(r#"["stop","unknown"]"#);
    let second = &results()[0].message;
    assert!(second.contains("未返回有效建议") && !second.contains("unknown"));
    assert!(recommendation(r#"["third_client"]"#, true).is_none());
    assert!(recommendation(r#"["replicas"]"#, false).is_none());
    repo.set_neofs_monitor(&ep, false).unwrap();
    record(r#"["metrics"]"#);
    assert_eq!(results().len(), 2);
}
