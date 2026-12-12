use super::*;
use crate::{
    events::{EventKind, EventSeverity},
    repository::Repository,
    signing::SignerRegistry,
    types::{Network, NewNode, NodeStatus, NodeType},
};
use axum::{routing::post, Json, Router};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

#[test]
fn public_observer_checks_and_recovers_without_a_signer() -> Result<()> {
    let good = block(MAIN_ONE);
    let h = XHeader::parse(&good, 1)?;
    let mut bytes = h.extra().to_vec();
    bytes.copy_within(141..206, 206);
    let mut bad = good.clone();
    bad["extraData"] = json!(format!("0x{}", hex_encode(&bytes)));
    bad["hash"] = json!(format!(
        "0x{}",
        hex_encode(&Keccak256::digest(h.rlp(&bytes)))
    ));
    let mode = Arc::new(AtomicUsize::new(0));
    let server_mode = mode.clone();
    let app = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let m = server_mode.load(Ordering::SeqCst);
            let result = match req["method"].as_str() {
                Some("eth_chainId") => json!("0xba93"),
                Some("eth_blockNumber") => {
                    if m == 0 {
                        json!("0x0")
                    } else {
                        json!("0x1")
                    }
                }
                Some("eth_getBlockByNumber") => match req["params"][0].as_str() {
                    Some("0x0") => block(MAIN_GENESIS),
                    Some("0x1") if m == 1 => good.clone(),
                    Some("0x1") if m == 2 => bad.clone(),
                    _ => Value::Null,
                },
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
    let repo = Repository::open(tmp.path().join("observer.db"))?;
    let kind = NodeType::NeoXGeth;
    let n = repo.create_node(NewNode {
        name: "observer".into(),
        node_type: kind,
        network: Network::Mainnet,
        binary_path: "fixture".into(),
        args: vec![],
        runtime_version: "1".into(),
        storage_engine: kind.default_storage_engine(),
        rpc_port: port,
        p2p_port: 30571,
        ws_port: None,
    })?;
    repo.update_node_status(&n.id, NodeStatus::Running, None)?;
    repo.save_rpc_health_monitor_policy(crate::rpc_health::RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: 10,
    })?;
    let n = repo.node_by_name_or_id(&n.id)?;
    assert!(monitor::eligible(&n, None));
    let check = |m| -> Result<Value> {
        mode.store(m, Ordering::SeqCst);
        monitor::run(&repo, &SignerRegistry::empty(), &n)?;
        monitor::status(
            &repo,
            &n,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs(),
        )
    };
    let events = || {
        repo.list_recent_events(50)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == EventKind::ConsensusWitnessChanged)
            .collect::<Vec<_>>()
    };
    let waiting = check(0)?;
    assert_eq!(waiting["evidence"]["finding"], "waiting_for_block");
    assert_eq!(waiting["verified_current"], false);
    let verified = check(1)?;
    assert_eq!(verified["evidence"]["finding"], "seals_verified");
    assert_eq!(verified["evidence"]["last_verified"]["seals"]["ecdsa"], 1);
    assert_eq!(verified["verified_current"], true);
    assert!(verified["evidence"]["last_verified"]
        .get("eligible")
        .is_none());
    assert!(events().is_empty());
    for m in [2, 2, 3] {
        let alert = check(m)?;
        assert_eq!(alert["evidence"]["finding"], "invalid_witness");
        assert_eq!(alert["evidence"]["issue"], "ecdsa");
        assert_eq!(alert["evidence"]["failed_height"], 1);
        assert_eq!(alert["evidence"]["retry_pending"], m == 3);
        assert_eq!(alert["verified_current"], false);
    }
    assert_eq!(events().len(), 1);
    assert_eq!(events()[0].severity, EventSeverity::Critical);
    assert_eq!(check(1)?["verified_current"], true);
    assert_eq!(events().len(), 2);
    assert_eq!(events()[0].severity, EventSeverity::Info);
    assert_eq!(check(0)?["evidence"]["finding"], "history_conflict");
    assert_eq!(check(1)?["evidence"]["finding"], "seals_verified");
    let old = repo.consensus_report(&n.id)?.unwrap();
    let later = Participation {
        source: None,
        network_id: 47763,
        genesis: block(MAIN_GENESIS)["hash"].as_str().unwrap().to_string(),
        from: 20,
        through: 27,
        sampled_tip: 27,
        blocks: vec![],
        validators: vec![],
        neox_validators: Some(7),
        selected_key: None,
        scope: "",
    };
    old.recheck(&later, &|method, params| {
        assert_eq!(method, "eth_getBlockByNumber");
        assert_eq!(params, json!(["0x1", false]));
        Ok(block(MAIN_ONE))
    })?;
    assert_eq!(check(2)?["evidence"]["finding"], "invalid_witness");
    let alert = repo.consensus_report(&n.id)?.unwrap();
    let mut changed = block(MAIN_ONE);
    changed["extraData"] = json!(format!("0x{}", hex_encode(&bytes)));
    changed["hash"] = json!(format!(
        "0x{}",
        hex_encode(&Keccak256::digest(h.rlp(&bytes)))
    ));
    let err = alert
        .recheck(&later, &|_, params| {
            Ok(if params[0] == "0x0" {
                block(MAIN_GENESIS)
            } else {
                changed.clone()
            })
        })
        .unwrap_err();
    assert!(err.to_string().contains("history changed at block 1"));
    let err = alert
        .recheck(&later, &|_, params| {
            if params[0] == "0x0" {
                anyhow::bail!("parent unavailable")
            }
            Ok(block(MAIN_ONE))
        })
        .unwrap_err();
    assert!(err.to_string().contains("parent unavailable"));
    Ok(())
}
