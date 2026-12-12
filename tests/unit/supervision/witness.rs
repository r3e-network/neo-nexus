use super::*;
use crate::{
    events::EventKind,
    types::{Network, NewNode, NodeStatus, NodeType, StorageEngine},
};
use axum::{routing::post, Json, Router};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[test]
fn a_live_rpc_with_an_invalid_witness_raises_one_critical_event() -> anyhow::Result<()> {
    use crate::signing::transaction_hash_display;
    // Linked unsigned headers, correctly indexed, with an empty witness.
    let mut genesis = vec![0u8; 109];
    let mut block = genesis.clone();
    block[4..36].copy_from_slice(&Sha256::digest(&genesis));
    block[84] = 1;
    block[68] = 12;
    let zero = transaction_hash_display(&genesis);
    let pinned = zero.clone();
    let one = transaction_hash_display(&block);
    genesis.extend([1, 0, 0]);
    block.extend([1, 0, 0]);
    let app = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let result = match req["method"].as_str() {
                Some("getversion") => json!({"protocol":{"network":42}}),
                Some("getblockcount") => json!(2),
                Some("getblockhash") if req["params"][0] == 0 => json!(zero),
                Some("getblockhash") => json!(one),
                Some("getblockheader") if req["params"][0] == zero => {
                    json!(STANDARD.encode(&genesis))
                }
                Some("getblockheader") => json!(STANDARD.encode(&block)),
                _ => Value::Null,
            };
            async move { Json(json!({"jsonrpc":"2.0","result":result,"id":req["id"]})) }
        }),
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let port = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        port
    });
    let tmp = tempfile::tempdir()?;
    let (state, _) = crate::supervision::tests::log_collection_state(tmp.path());
    let repo = &state.repository;
    let n = repo.create_node(NewNode {
        name: "mock-validator".into(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: "neo-go".into(),
        runtime_version: "0.122.0".into(),
        storage_engine: StorageEngine::LevelDb,
        args: vec![],
        rpc_port: port,
        p2p_port: 25151,
        ws_port: None,
    })?;
    repo.set_node_role(&n.id, Some(NodeRole::Consensus))?;
    repo.update_node_status(&n.id, NodeStatus::Running, None)?;
    let nodes = repo.list_nodes()?;
    let mut disabled = repo.node_by_name_or_id(&n.id)?;
    disabled.rpc_port = 0;
    let mut skipped = Checks::default();
    skipped.schedule(
        std::slice::from_ref(&disabled),
        &repo.list_node_roles()?,
        &repo.inspection_targets()?,
    );
    assert!(skipped.queue.is_empty());
    assert!(monitor::status(repo, &disabled, 0)?["summary"]
        .as_str()
        .unwrap()
        .contains("跳过签名巡检"));
    for revision in 1..=2 {
        let mut checks = Checks::default();
        checks.schedule(
            &nodes,
            &repo.list_node_roles()?,
            &repo.inspection_targets()?,
        );
        assert_eq!(checks.queue.len(), 1);
        checks.poll(&state, &nodes, &mut Advisor::default());
        assert!(checks.pending.is_some());
        drop(checks);
        let report = repo.consensus_report(&n.id)?.unwrap();
        assert_eq!(report.revision, revision);
        assert_eq!(report.incident()["finding"], "invalid_witness");
        assert_eq!(report.incident()["failed_height"], 1);
        assert_eq!(report.severity(), EventSeverity::Critical);
    }
    let events = repo
        .list_recent_events(50)?
        .into_iter()
        .filter(|e| e.kind == EventKind::ConsensusWitnessChanged)
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].node_id.as_ref(), Some(&n.id));
    assert_eq!(events[0].severity, EventSeverity::Critical);
    assert!(events[0].message.contains("异常高度 1"));
    let subject = repo.create_node(NewNode {
        name: "rpc-off".into(),
        node_type: NodeType::NeoRs,
        network: Network::Private,
        binary_path: "neo-node".into(),
        runtime_version: "0.24.0".into(),
        storage_engine: NodeType::NeoRs.default_storage_engine(),
        args: vec![],
        rpc_port: 0,
        p2p_port: 25152,
        ws_port: None,
    })?;
    repo.set_node_role(&subject.id, Some(NodeRole::Consensus))?;
    repo.update_node_status(&subject.id, NodeStatus::Running, None)?;
    let subject = repo.node_by_name_or_id(&subject.id)?;
    let peer = repo.node_by_name_or_id(&n.id)?;
    repo.change_inspection_source(
        &subject,
        &crate::core::inspection::Change {
            witness: false,
            other: None,
            before: None,
            after: Some((peer, 42, pinned)),
        },
        "test link",
    )?;
    let mut delegated = Checks::default();
    let targets = std::slice::from_ref(&subject);
    delegated.schedule(
        targets,
        &repo.list_node_roles()?,
        &repo.inspection_targets()?,
    );
    assert_eq!(delegated.queue.len(), 1);
    delegated.poll(&state, targets, &mut Advisor::default());
    drop(delegated);
    let report = repo.consensus_report(&subject.id)?.unwrap();
    assert_eq!(report.incident()["finding"], "invalid_witness");
    assert_eq!(report.source.unwrap().id, n.id);
    repo.update_node_status(&n.id, NodeStatus::Stopped, None)?;
    let (report, changed) = monitor::run(repo, &state.signer_registry, &subject)?;
    assert!(!changed);
    assert_eq!(report.incident()["retry_pending"], true);
    assert_eq!(report.severity(), EventSeverity::Critical);
    Ok(())
}
