use super::*;
use neo_nexus::observe::{run_pass, NotSampled, Observation, ObservationPolicy, Scheduler};

#[derive(Default)]
struct Replies {
    neox: Value,
    head: Option<Value>,
    version: Option<Value>,
    header: Option<Value>,
    headers: Option<Value>,
    status: u16,
    interrupt: Option<(usize, u16, Value)>,
    interrupt_headers: Vec<(&'static str, &'static str)>,
    calls: Vec<(String, Value)>,
}

/// The same loopback client, parser and scheduler used by the observation loop.
/// The manager never launches a child node in this fixture.
fn local_sampler(server: &Server) -> (neo_nexus::types::NodeConfig, Arc<Mutex<Replies>>) {
    let replies = Arc::new(Mutex::new(Replies::default()));
    let local = replies.clone();
    let rpc = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let local = local.clone();
            async move {
                let mut state = local.lock().unwrap();
                let method = req["method"].as_str().unwrap();
                state.calls.push((method.to_owned(), req["params"].clone()));
                if let Some((_, status, body)) = state
                    .interrupt
                    .as_ref()
                    .filter(|(at, _, _)| *at == state.calls.len())
                {
                    return (
                        axum::http::StatusCode::from_u16(*status).unwrap(),
                        state
                            .interrupt_headers
                            .iter()
                            .copied()
                            .map(|(name, value)| {
                                (
                                    axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                                    axum::http::HeaderValue::from_static(value),
                                )
                            })
                            .collect::<axum::http::HeaderMap>(),
                        Json(body.clone()),
                    );
                }
                let reply = |result: Value| json!({"jsonrpc":"2.0","id":req["id"],"result":result});
                let body = match method {
                    key if state.neox.get(key).is_some() => reply(state.neox[key].clone()),
                    "getblockcount" => state.head.clone().unwrap_or_else(|| reply(json!(1))),
                    "getblockheader" => reply(
                        state
                            .header
                            .clone()
                            .unwrap_or_else(|| json!({"index":0,"time":1_468_595_301_000u64})),
                    ),
                    "eth_blockNumber" => state.head.clone().unwrap_or_else(|| reply(json!("0x0"))),
                    "eth_syncing" => reply(json!(false)),
                    "eth_chainId" => reply(json!("0x7b")),
                    "web3_clientVersion" => state
                        .version
                        .clone()
                        .unwrap_or_else(|| reply(json!("fixture"))),
                    "getversion" => state
                        .version
                        .clone()
                        .unwrap_or_else(|| reply(json!({"protocol":{"network":894710606}}))),
                    "getblockheadercount" => {
                        reply(state.headers.clone().unwrap_or_else(|| json!(1)))
                    }
                    "getconnectioncount" => reply(json!(1)),
                    "getrawmempool" => reply(json!({"verified":[], "unverified":[1,2]})),
                    _ => reply(Value::Null),
                };
                let status = if method == "getblockcount" && state.status != 0 {
                    state.status
                } else {
                    200
                };
                (
                    axum::http::StatusCode::from_u16(status).unwrap(),
                    axum::http::HeaderMap::new(),
                    Json(body),
                )
            }
        }),
    );
    let port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, rpc).await.unwrap() });
        port
    });
    let id = create_node(&server.db_path, "sampler", port);
    let mut node = Repository::open(&server.db_path)
        .unwrap()
        .node_by_name_or_id(&id)
        .unwrap();
    node.status = NodeStatus::Running;
    (node, replies)
}

#[test]
fn height_chat_and_sampler_use_the_same_client_quantity_rules() {
    let server = spawn_server();
    let (mut node, replies) = local_sampler(&server);
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let mut failures = Vec::new();
    for client in [NodeType::NeoGo, NodeType::NeoCli, NodeType::NeoXGeth] {
        let neox = client == NodeType::NeoXGeth;
        node.node_type = client;
        db.execute(
            "UPDATE nodes SET status='running',node_type=?1,storage_engine=?2 WHERE id=?3",
            rusqlite::params![
                client.to_string(),
                client.default_storage_engine().to_string(),
                node.id
            ],
        )
        .unwrap();
        let chat = super::super::assistant::Chat::new(&server, &node.id);
        let cases = if neox {
            [(json!("0x+b"), None), (json!("0XA"), Some(10u64))]
        } else {
            [(json!(4294967297u64), None), (json!("11"), Some(10u64))]
        };
        for (value, index) in cases {
            *replies.lock().unwrap() = Replies {
                head: Some(json!({"result":value})),
                ..Default::default()
            };
            let html = chat.ask("height");
            let answer = html
                .rsplit_once(r#"<pre class="assistant-answer">"#)
                .unwrap()
                .1
                .split_once("</pre>")
                .unwrap()
                .0;
            assert_eq!(replies.lock().unwrap().calls.len(), 1);
            let pass = run_pass(
                &mut Scheduler::default(),
                std::slice::from_ref(&node),
                &ObservationPolicy::default(),
                1_770_000_000,
            );
            let sample = pass.get(&node.id).unwrap();
            assert!(sample.head_ok);
            let expected = match index {
                Some(i) => {
                    answer.contains(&format!("最新区块高度 {i}")) && answer.contains("未核验网络")
                }
                None => answer.contains("无法判断当前区块高度"),
            };
            if !expected || sample.block_height.value().copied() != index.map(|i| i + 1) {
                failures.push((
                    client,
                    value,
                    answer.to_owned(),
                    sample.block_height.value().copied(),
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn sampler_binds_header_and_resets_cadence_after_network_and_client_changes() {
    let server = spawn_server();
    let (mut node, replies) = local_sampler(&server);
    let policy = ObservationPolicy::default();
    let mut scheduler = Scheduler::default();
    let now = 1_770_000_000;
    for (network, client) in [
        (Network::Testnet, NodeType::NeoRs),
        (Network::Mainnet, NodeType::NeoRs),
        (Network::Testnet, NodeType::NeoRs),
        (Network::Testnet, NodeType::NeoGo),
    ] {
        node.network = network;
        node.node_type = client;
        let pass = run_pass(&mut scheduler, std::slice::from_ref(&node), &policy, now);
        let sample = pass.get(&node.id).unwrap();
        assert_eq!(sample.block_height.value(), Some(&1));
        assert_eq!(sample.head_block_time_unix.value(), Some(&1_468_595_301));
        let calls = std::mem::take(&mut replies.lock().unwrap().calls);
        assert_eq!(calls.len(), 6);
        assert!(calls.contains(&("getblockheader".to_string(), json!([0, true]))));
        assert!(
            run_pass(&mut scheduler, std::slice::from_ref(&node), &policy, now)
                .samples
                .is_empty()
        );
    }
    for count in [
        json!(0),
        json!("0"),
        json!(4294967297u64),
        json!(u64::MAX),
        json!({"token":"fixture-private"}),
        json!(false),
    ] {
        replies.lock().unwrap().head = Some(json!({"result":count}));
        let pass = run_pass(
            &mut Scheduler::default(),
            std::slice::from_ref(&node),
            &policy,
            now,
        );
        let sample = pass.get(&node.id).unwrap();
        assert!(sample.head_ok, "a malformed count is still a reply");
        assert!(!format!("{:?}", sample.block_height).contains("fixture-private"));
        assert!(sample.block_height.value().is_none());
        assert!(sample.head_block_time_unix.value().is_none());
        let calls = std::mem::take(&mut replies.lock().unwrap().calls);
        assert!(!calls.iter().any(|(m, _)| m == "getblockheader"));
    }
    replies.lock().unwrap().head = Some(json!({"result":"4294967296"}));
    replies.lock().unwrap().header = Some(json!({"index":0,"time":now*1000}));
    let pass = run_pass(
        &mut Scheduler::default(),
        std::slice::from_ref(&node),
        &policy,
        now,
    );
    assert!(pass.samples[0].head_block_time_unix.value().is_none());
    assert!(replies
        .lock()
        .unwrap()
        .calls
        .contains(&("getblockheader".to_string(), json!([u32::MAX, true]))));
}

#[test]
fn status_and_diagnosis_only_require_the_selected_node_and_its_own_health() {
    let server = spawn_server();
    let (node, replies) = local_sampler(&server);
    let repo = Repository::open(&server.db_path).unwrap();
    let other = create_node(&server.db_path, "unrelated-status", 26957);
    repo.update_node_status(&node.id, NodeStatus::Running, None)
        .unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node.id,
    ))
    .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    db.execute("UPDATE nodes SET name=?1 WHERE id=?2", [&node.id, &other])
        .unwrap();
    db.execute("INSERT INTO node_health_state (node_id,state,since_unix,evaluated_at_unix,reason,next_label) VALUES (?1,'fixture-invalid',1,1,'fixture-private','retry')", [&other]).unwrap();
    let http = agent();
    let query = |tool: &str| {
        let body = json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":tool}});
        let (code, raw) = mcp_call(&http, &server.base_url, &node.id, TOKEN, &body.to_string());
        assert_eq!(code, 200);
        assert!(!raw.contains("fixture-private"));
        serde_json::from_str::<Value>(&raw).unwrap()
    };
    assert!(query("get_node_status")["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Block Height: 0"));
    assert_eq!(
        query("diagnose_node")["result"]["structuredContent"]["node_id"],
        node.id
    );
    assert_eq!(replies.lock().unwrap().calls.len(), 2);
    db.execute(
        "UPDATE node_health_state SET node_id=?1 WHERE node_id=?2",
        [&node.id, &other],
    )
    .unwrap();
    assert!(query("get_node_status")["error"].is_object());
    assert!(query("diagnose_node")["error"].is_object());
    repo.update_node_status(&node.id, NodeStatus::Stopped, None)
        .unwrap();
    db.execute_batch("DELETE FROM node_health_state; DROP TABLE runtime_events;")
        .unwrap();
    assert!(query("get_node_status")["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Lifecycle Budget: unknown"));
}

#[test]
fn status_and_history_do_not_repeat_untrusted_rpc_output_or_probe_a_stopped_node() {
    use neo_nexus::rpc_health::{node_rpc_endpoint, RpcHealthReport, RpcHealthStatus};
    let server = spawn_server();
    let (node, replies) = local_sampler(&server);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node.id,
    ))
    .unwrap();
    let http = agent();
    let session = signed_in(&http, &server.base_url);
    let status = || {
        let (code, text) = mcp_call(
            &http,
            &server.base_url,
            &node.id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_node_status"}}"#,
        );
        assert_eq!(code, 200);
        assert!(text.contains("Block Height:"));
        for marker in [
            "fixture-private",
            "127.0.0.1",
            "useragent",
            "private.internal",
        ] {
            assert!(!text.contains(marker), "{marker}");
        }
        text
    };
    assert!(status().contains("not running"));
    assert!(replies.lock().unwrap().calls.is_empty());
    repo.update_node_status(&node.id, NodeStatus::Running, None)
        .unwrap();
    for (version, code) in [
        (json!({"result":{"useragent":"token=fixture-private"}}), 200),
        (json!({"result":{"value":"fixture-private"}}), 200),
        (
            json!({"error":{"code":-1,"message":"fixture-private"}}),
            200,
        ),
        (json!({"result":{"useragent":"token=fixture-private"}}), 503),
    ] {
        *replies.lock().unwrap() = Replies {
            version: Some(version),
            status: code,
            ..Default::default()
        };
        let text = status();
        assert!(text.contains(if code == 200 {
            "Block Height: 0"
        } else {
            "Block Height: unknown"
        }));
        assert_eq!(
            replies.lock().unwrap().calls.len(),
            if code == 200 { 2 } else { 1 }
        );
        if code == 200 {
            assert!(text.contains("network unverified"));
        }
    }
    for bad in [
        json!({"result": 1, "id":123}),
        json!({"result":1,"jsonrpc":"1.0"}),
        json!({"result":"+5"}),
        json!({"result":0}),
        json!({"result":4294967297u64}),
        json!({"result":1,"padding":"x".repeat(2*1024*1024)}),
    ] {
        *replies.lock().unwrap() = Replies {
            head: Some(bad),
            ..Default::default()
        };
        let text = status();
        assert!(text.contains("Block Height: unknown"));
        assert_eq!(replies.lock().unwrap().calls.len(), 1);
    }
    *replies.lock().unwrap() = Replies {
        version: Some(json!({"result":{"protocol":{"network":860833102}}})),
        ..Default::default()
    };
    let mismatch = status();
    assert!(mismatch.contains("network mismatch") && mismatch.contains("Block Height: unknown"));
    *replies.lock().unwrap() = Replies::default();
    let matched = status();
    assert!(matched.contains("network matched") && matched.contains("Block Height: 0"));
    assert_eq!(replies.lock().unwrap().calls.len(), 2);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let endpoint = node_rpc_endpoint(&node);
    for (at, source, count) in [
        (now - 40, &*endpoint, 12002),
        (now - 30, "http://private.internal/", 12003),
        (now - 10, &*endpoint, 1),
    ] {
        repo.record_rpc_health_at(
            &node,
            &RpcHealthReport {
                endpoint: source.into(),
                status: RpcHealthStatus::Healthy,
                version: Some("fixture-private".into()),
                block_count: Some(count),
                methods: vec![],
            },
            at,
        )
        .unwrap();
    }
    let page = get_page(
        &http,
        &session,
        &format!("{}/nodes/{}?tab=tab-monitoring", server.base_url, node.id),
    )
    .into_string()
    .unwrap();
    let panel = page
        .split_once(r#"data-tab-panel="tab-monitoring""#)
        .unwrap()
        .1
        .split_once(r#"data-tab-panel="tab-networking""#)
        .unwrap()
        .0;
    assert!(panel.contains("Block index") && panel.contains(">0</td>"));
    for marker in ["fixture-private", "private.internal", "12002", "12003"] {
        assert!(!panel.contains(marker), "untrusted history {marker}");
    }
}

/// The last two possible neo-rs tips have the same count. The parent of
/// the final tip is a valid header, but not proof of the current head.
#[test]
fn saturated_neo_rs_count_does_not_probe_the_parent_as_the_tip() {
    let server = spawn_server();
    let (mut node, replies) = local_sampler(&server);
    let max = u64::from(u32::MAX);
    let now = 65_893_104_726_u64;
    for network in [Network::Mainnet, Network::Testnet] {
        node.network = network;
        for (client, count, expected) in [
            (NodeType::NeoRs, max - 1, Some(max - 2)),
            (NodeType::NeoRs, max, None),
            (NodeType::NeoRs, max + 1, Some(max)),
            (NodeType::NeoGo, max, Some(max - 1)),
            (NodeType::NeoCli, max, Some(max - 1)),
        ] {
            node.node_type = client;
            let time = if count == max { now - 15 } else { now };
            *replies.lock().unwrap() = Replies {
                head: Some(json!({"result":count})),
                headers: Some(json!(count.to_string())),
                header: Some(json!({"index":count-1,"time":time*1000})),
                ..Default::default()
            };
            let pass = run_pass(
                &mut Scheduler::default(),
                std::slice::from_ref(&node),
                &ObservationPolicy::default(),
                now,
            );
            let sample = pass.get(&node.id).unwrap();
            assert!(sample.head_ok);
            assert_eq!(sample.block_height.value(), Some(&count));
            assert_eq!(sample.header_height.value(), Some(&count));
            assert_eq!(
                sample.head_block_time_unix.value().copied(),
                expected.map(|_| time),
                "{network} {client} count {count}"
            );
            let calls = std::mem::take(&mut replies.lock().unwrap().calls);
            assert_eq!(calls.len(), if expected.is_some() { 6 } else { 5 });
            assert_eq!(
                calls
                    .iter()
                    .find(|(m, _)| m == "getblockheader")
                    .map(|(_, p)| p),
                expected.map(|i| json!([i, true])).as_ref()
            );
        }
    }
}

#[test]
fn saturated_neo_rs_count_readers_report_uncertainty_and_recover() {
    let server = spawn_server();
    let (node, replies) = local_sampler(&server);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.update_node_status(&node.id, NodeStatus::Running, None)
        .unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node.id,
    ))
    .unwrap();
    let http = agent();
    let base = &server.base_url;
    let id = &node.id;
    let cookie = signed_in(&http, base);
    let page = |path: &str| {
        get_page(&http, &cookie, &format!("{base}{path}"))
            .into_string()
            .unwrap()
    };
    let ask = || {
        assert_eq!(
            post_form_as(
                &http,
                &cookie,
                &format!("{base}/assistant"),
                &format!("node={id}&question=height")
            )
            .status(),
            303
        );
        let conversation = page(&format!("/assistant?node={id}"));
        conversation
            .rsplit_once(r#"<pre class="assistant-answer">"#)
            .unwrap()
            .1
            .split_once("</pre>")
            .unwrap()
            .0
            .to_string()
    };
    let status = || {
        let (code, text) = mcp_call(
            &http,
            base,
            id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"get_node_status"}}"#,
        );
        assert_eq!(code, 200);
        text
    };
    for count in [json!(u32::MAX), json!("4294967295")] {
        *replies.lock().unwrap() = Replies {
            head: Some(json!({"result":count})),
            ..Default::default()
        };
        let text = status();
        assert!(
            text.contains("Block Height: unknown") && text.contains("saturated"),
            "{text}"
        );
        let answer = ask();
        assert!(
            answer.contains("饱和") && !answer.contains("4294967294"),
            "{answer}"
        );
        assert!(replies.lock().unwrap().calls.len() <= 3);
    }
    *replies.lock().unwrap() = Replies {
        head: Some(json!({"result":4294967296u64})),
        ..Default::default()
    };
    assert!(status().contains("Block Height: 4294967295"));
    assert!(ask().contains("最新区块高度 4294967295"));
}

#[test]
fn saturated_neo_rs_counts_are_retained_but_never_used_as_exact_measurements() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (node, replies) = local_sampler(&server);
    let id = &node.id;
    repo.update_node_status(id, NodeStatus::Running, None)
        .unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(id))
        .unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let max = u64::from(u32::MAX);
    let record = |ago: u64, count: u64, headers: u64, time: Option<u64>| {
        db.execute("INSERT INTO node_samples (node_id,sampled_at_unix,endpoint,head_ok,block_height,header_height,head_block_time_unix,peers_connected,observed_magic)
            VALUES (?1,?2,?3,1,?4,?5,?6,6,894710606)",
            rusqlite::params![id,now-ago,neo_nexus::rpc_health::node_rpc_endpoint(&node),count,headers,time]).unwrap();
    };
    let view = || {
        neo_nexus::core::node_health::node_chain_view(&repo, std::slice::from_ref(&node), id, now)
            .unwrap()
            .unwrap()
    };
    let http = agent();
    let cookie = signed_in(&http, &server.base_url);
    let page = |path: &str| {
        get_page(&http, &cookie, &format!("{}{path}", server.base_url))
            .into_string()
            .unwrap()
    };
    let detail = || page(&format!("/nodes/{id}?tab=tab-status"));
    let progress = || {
        let (code, text) = mcp_call(
            &http,
            &server.base_url,
            id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"diagnose_node"}}"#,
        );
        assert_eq!(code, 200);
        let report: Value = serde_json::from_str(&text).unwrap();
        let data = &report["result"]["structuredContent"]["progress"];
        assert!(data.is_object());
        data.clone()
    };
    // A header-only saturation does not invalidate a precise block index.
    record(60, 451, max, Some(now - 70));
    let first = view().derived;
    assert_eq!(first.chain_lag_seconds, Some(70));
    assert_eq!(first.header_gap, None);
    let header = detail();
    assert!(header.contains("<dt>Block index</dt><dd>450</dd>"));
    assert!(header.contains("<dt>Header index</dt><dd>unknown</dd>"));
    assert!(!header.contains("Local header gap is"));
    assert_eq!(progress()["height"], 450);

    // A previously persisted parent timestamp at saturation is unusable.
    record(45, max, 460, Some(now - 60));
    let legacy = view();
    assert!(legacy.derived.chain_lag_seconds.is_none());
    assert!(legacy.derived.header_gap.is_none());
    assert!(legacy.derived.height_unchanged_seconds.is_none());
    let reading = detail();
    assert!(reading.contains("<dt>Block index</dt><dd>unknown</dd>"));
    assert!(reading.contains("<dt>Header index</dt><dd>459</dd>"));
    assert!(!reading.contains("4294967294"));
    assert!(page("/nodes").contains("saturated"));
    let metrics = neo_nexus::web::api::chain_metric_rows(&server.state).unwrap();
    assert_eq!(metrics[0].block_height, Some(max));
    assert!(metrics[0].seconds_since_head_block.is_none());
    let ambiguous = progress();
    assert!(ambiguous["height"].is_null() && ambiguous["earlier_height"].is_null());

    // Neither the parent's age nor a regression may reappear across the gap.
    record(25, 470, 471, None);
    let recovering = view().derived;
    assert!(recovering.height_regressed.is_none() && recovering.blocks_per_minute.is_none());
    assert!(recovering.chain_lag_seconds.is_none());
    let recovered = progress();
    assert_eq!(recovered["height"], 469);
    assert!(recovered["earlier_height"].is_null());
    record(5, 471, 473, Some(now - 6));
    let recovered = view().derived;
    assert_eq!(recovered.chain_lag_seconds, Some(6));
    assert_eq!(recovered.header_gap, Some(2));
    assert_eq!(progress()["earlier_height"], 469);
    assert!(replies.lock().unwrap().calls.is_empty());
}

#[test]
fn a_failed_identity_check_stays_a_barrier_after_a_sqlite_round_trip() {
    use neo_nexus::observe::{derive, reference_heads, NodeSample, ReferenceHead};
    use std::collections::BTreeMap;

    let server = spawn_server();
    let (node, rpc) = local_sampler(&server);
    let repo = Repository::open(&server.db_path).unwrap();
    repo.update_node_status(&node.id, NodeStatus::Running, None)
        .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let sample = |at, version| {
        *rpc.lock().unwrap() = Replies {
            version,
            ..Default::default()
        };
        run_pass(
            &mut Scheduler::default(),
            std::slice::from_ref(&node),
            &ObservationPolicy::default(),
            at,
        )
        .get(&node.id)
        .unwrap()
        .clone()
    };
    let first = sample(now - 15, None);
    let mut peer = node.clone();
    peer.id = "local-reference".into();
    let mut other = first.clone();
    other.node_id = peer.id.clone();
    let assess = |rows: &[NodeSample]| {
        let histories = BTreeMap::from([
            (node.id.clone(), rows.to_vec()),
            (peer.id.clone(), vec![other.clone()]),
        ]);
        let refs = reference_heads(&[node.clone(), peer.clone()], &histories, now, 90);
        (
            derive(rows, &ReferenceHead::SelfOnly, now).observed_magic,
            refs.len(),
        )
    };
    let http = agent();
    let cookie = signed_in(&http, &server.base_url);
    let review = || {
        get_page(
            &http,
            &cookie,
            &format!("{}/nodes/{}?tab=tab-status", server.base_url, node.id),
        )
        .into_string()
        .unwrap()
    };
    let mut rows = vec![];
    for (ago, version, skipped, expected) in [
        (15, None, false, true),
        (13, None, true, true),
        (
            11,
            Some(json!({"error":{"code":-32601,"message":"private-fixture"}})),
            false,
            false,
        ),
        (9, None, true, false),
        (7, None, false, true),
        (
            5,
            Some(json!({"result":{"protocol":{"network":-1}}})),
            false,
            false,
        ),
        (3, Some(json!({"result":null})), false, false),
        (1, None, false, true),
    ] {
        let current = if skipped {
            let mut row = first.clone();
            row.sampled_at_unix = now - ago;
            row.observed_magic = Observation::Unknown(NotSampled::NeverSampled);
            row
        } else {
            sample(now - ago, version)
        };
        assert!(current.head_ok);
        repo.record_node_sample(&current).unwrap();
        rows.insert(0, current);
        let memory = assess(&rows);
        assert_eq!(
            memory,
            if expected {
                (Some(894_710_606), 2)
            } else {
                (None, 0)
            }
        );
        let reopened = Repository::open(&server.db_path).unwrap();
        let loaded = reopened.recent_node_samples(&node.id, 64).unwrap();
        assert_eq!(assess(&loaded), memory, "{ago} seconds ago");
        let metrics = neo_nexus::web::api::chain_metric_rows(&server.state).unwrap();
        assert_eq!(metrics[0].observed_magic, memory.0);
        let panel = review();
        assert_eq!(panel.contains("Last network match"), skipped && expected);
        assert_eq!(panel.contains("Network identity unverified"), !expected);
        assert!(!panel.contains("private-fixture"));
    }
}

#[test]
fn inverted_local_headers_do_not_publish_a_saved_healthy_assessment() {
    use neo_nexus::observe::{HealthState, NextStep, NodeHealth};
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (node, rpc) = local_sampler(&server);
    repo.update_node_status(&node.id, NodeStatus::Running, None)
        .unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node.id,
    ))
    .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let http = agent();
    let cookie = signed_in(&http, &server.base_url);
    let page = |path: &str| {
        get_page(&http, &cookie, &format!("{}{path}", server.base_url))
            .into_string()
            .unwrap()
    };
    for (headers, ago) in [(1u64, 7u64), (2, 5), (3, 3)] {
        *rpc.lock().unwrap() = Replies {
            head: Some(json!({"result":2})),
            headers: Some(json!(headers)),
            ..Default::default()
        };
        let pass = run_pass(
            &mut Scheduler::default(),
            std::slice::from_ref(&node),
            &ObservationPolicy::default(),
            now - ago,
        );
        repo.record_node_sample(pass.get(&node.id).unwrap())
            .unwrap();
        repo.save_node_health(&NodeHealth {
            node_id: node.id.clone(),
            state: HealthState::Healthy,
            since_unix: now - ago,
            evaluated_at_unix: now - ago,
            reason: "Legacy positive assessment".into(),
            cause: None,
            scope: None,
            next: NextStep::here("Open", "/nodes"),
        })
        .unwrap();
        let metrics = neo_nexus::web::api::chain_metric_rows(&server.state).unwrap();
        assert_eq!(metrics[0].block_height, Some(2));
        assert_eq!(metrics[0].header_height, Some(headers));
        assert_eq!(
            metrics[0].health_state.as_deref(),
            (headers >= 2).then_some("healthy")
        );
        let detail = page(&format!("/nodes/{}?tab=tab-status", node.id));
        assert_eq!(detail.contains("Repeat both readings"), headers < 2);
        assert_eq!(detail.contains("Local indices agree"), headers == 2);
        assert_eq!(detail.contains("Legacy positive assessment"), headers >= 2);
        let list = page("/nodes");
        assert_eq!(list.contains(r#"data-node-health="healthy""#), headers >= 2);
        let (code, raw) = mcp_call(
            &http,
            &server.base_url,
            &node.id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"diagnose_node","arguments":{}}}"#,
        );
        assert_eq!(code, 200);
        let report = &serde_json::from_str::<Value>(&raw).unwrap()["result"]["structuredContent"];
        assert_eq!(report["progress"]["height"], 1);
        assert_eq!(report["health"]["current"], headers >= 2);
        assert_eq!(
            report["recommended_checks"]
                .to_string()
                .contains("Repeat both readings"),
            headers < 2
        );
        assert_eq!(rpc.lock().unwrap().calls.len(), 6);
    }
}

#[test]
fn neox_direct_heights_do_not_infer_a_tip_from_a_saturated_count() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (mut node, replies) = local_sampler(&server);
    node.node_type = NodeType::NeoXGeth;
    rusqlite::Connection::open(&server.db_path)
        .unwrap()
        .execute(
            "UPDATE nodes SET status='running',node_type=?1 WHERE id=?2",
            rusqlite::params![node.node_type.to_string(), node.id],
        )
        .unwrap();
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(
        &node.id,
    ))
    .unwrap();
    let chat = super::super::assistant::Chat::new(&server, &node.id);
    let http = agent();
    for tip in [u64::MAX - 1, u64::MAX] {
        *replies.lock().unwrap() = Replies {
            head: Some(json!({"result":format!("0x{tip:x}")})),
            ..Default::default()
        };
        let (code, text) = mcp_call(
            &http,
            &server.base_url,
            &node.id,
            TOKEN,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"get_node_status"}}"#,
        );
        assert_eq!(code, 200);
        assert!(text.contains("Block Height: unknown") && text.contains("saturated"));
        assert_eq!(replies.lock().unwrap().calls.len(), 2);

        // The direct question still sees the original unambiguous quantity.
        assert!(chat.ask("height").contains(&format!("最新区块高度 {tip}")));
        let mut rpc = replies.lock().unwrap();
        assert_eq!(rpc.calls.len(), 3);
        rpc.calls.clear();
        rpc.interrupt = Some((2, 429, json!({"error":{"code":-32001}})));
        drop(rpc);
        let pass = run_pass(
            &mut Scheduler::default(),
            std::slice::from_ref(&node),
            &ObservationPolicy::default(),
            1_770_000_000,
        );
        let sample = pass.get(&node.id).unwrap();
        assert_eq!(replies.lock().unwrap().calls.len(), 2);
        assert!(sample.head_ok && !sample.block_height.is_known());
        repo.record_node_sample(sample).unwrap();
    }
}

#[test]
fn oversized_neox_fields_are_isolated_and_recover_after_storage() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (mut node, replies) = local_sampler(&server);
    let mut now = 1_770_000_000;
    let mut failures = Vec::new();
    // One bit per independently stored quantity. Counts add one to their
    // hexadecimal index. Other fields are stored directly.
    let max = i64::MAX as u64;
    for client in [NodeType::NeoXGeth, NodeType::NeoXReth] {
        node.node_type = client;
        for mask in [0, 1, 2, 4, 8, 16, 32, 63, 0] {
            let quantity =
                |bit, value| format!("0x{:x}", if mask & bit == 0 { value } else { value + 1 });
            *replies.lock().unwrap() = Replies {
                neox: json!({
                    "eth_blockNumber": quantity(1, max-1),
                    "eth_syncing": {"highestBlock":quantity(2, max-1)},
                    "eth_getBlockByNumber":{"timestamp":quantity(4, max)},
                    "net_peerCount":"0x6",
                    "eth_chainId":quantity(8, max),
                    "txpool_status":{"pending":quantity(16, max),"queued":quantity(32, max)}
                }),
                ..Default::default()
            };
            now += 1;
            let pass = run_pass(
                &mut Scheduler::default(),
                std::slice::from_ref(&node),
                &ObservationPolicy::default(),
                now,
            );
            let sample = pass.get(&node.id).unwrap();
            assert_eq!(replies.lock().unwrap().calls.len(), 7);
            assert!(sample.head_ok);
            if repo.record_node_sample(sample).is_err() {
                failures.push((client, mask));
                continue;
            }
            let latest = repo.latest_node_sample(&node.id).unwrap().unwrap();
            assert_eq!(latest.sampled_at_unix, now);
            for row in [sample, &latest] {
                assert_eq!(row.peers_connected.value(), Some(&6));
                assert_eq!(row.syncing.value(), Some(&true));
                for (i, field) in [
                    &row.block_height,
                    &row.header_height,
                    &row.head_block_time_unix,
                    &row.observed_magic,
                    &row.mempool_verified,
                    &row.mempool_unverified,
                ]
                .into_iter()
                .enumerate()
                {
                    let valid = mask & (1 << i) == 0;
                    assert_eq!(
                        field.value().copied(),
                        valid.then_some(max),
                        "{client:?} {mask} {i}"
                    );
                    if !valid && i >= 2 {
                        assert!(!matches!(
                            field,
                            Observation::Unknown(
                                NotSampled::NotRecorded | NotSampled::NeverSampled
                            )
                        ));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn client_version_limits_keep_identity_and_cadence_in_both_families() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (mut node, rpc) = local_sampler(&server);
    let now = 1_770_000_000;
    for (client, magic, calls) in [
        (NodeType::NeoRs, 894710606, 6),
        (NodeType::NeoXGeth, 123, 7),
    ] {
        node.node_type = client;
        for (text, keep) in [
            ("client 1.2".into(), true),
            ("界".repeat(341) + "x", true),
            ("界".repeat(341) + "xx", false),
            (" \u{2003} ".into(), false),
            ("client\u{85}1".into(), false),
            ("client\n2".into(), false),
            ("x".repeat(2_095_104), false),
        ] {
            let version = if client == NodeType::NeoRs {
                json!({"result":{"protocol":{"network":magic,"msperblock":15000},"useragent":text}})
            } else {
                json!({"result":text})
            };
            *rpc.lock().unwrap() = Replies {
                version: Some(version),
                ..Default::default()
            };
            let mut scheduler = Scheduler::default();
            let policy = ObservationPolicy::default();
            let pass = run_pass(&mut scheduler, std::slice::from_ref(&node), &policy, now);
            let sample = pass.get(&node.id).unwrap();
            assert!(sample.head_ok);
            assert_eq!(sample.observed_magic.value(), Some(&magic));
            assert_eq!(
                sample.client_version.is_known(),
                keep,
                "{client:?} {} bytes",
                text.len()
            );
            assert_eq!(sample.client_version.evidence().is_some(), keep);
            repo.record_node_sample(sample).unwrap();
            let saved = repo.latest_node_sample(&node.id).unwrap().unwrap();
            assert_eq!(saved.client_version.value(), keep.then_some(&text));
            assert_eq!(saved.observed_magic.value(), Some(&magic));
            let next = run_pass(&mut scheduler, std::slice::from_ref(&node), &policy, now);
            assert!(next.samples.is_empty());
            assert_eq!(rpc.lock().unwrap().calls.len(), calls);
        }
    }
}

#[test]
fn oversized_identity_fields_do_not_discard_the_round_or_restore_old_values() {
    use neo_nexus::observe::{derive, ReferenceHead};
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (mut node, rpc) = local_sampler(&server);
    let max_ms = u64::from(u32::MAX);
    let max_pool = i32::MAX as u64;
    let mut now = 1_770_000_000;
    for (client, ms, capacity, got_ms, got_capacity) in [
        (NodeType::NeoRs, 15000, 50000, Some(15000), Some(50000)),
        (NodeType::NeoRs, 1 << 63, 50000, None, Some(50000)),
        (NodeType::NeoRs, 15000, u64::MAX, Some(15000), None),
        (NodeType::NeoRs, 0, 0, None, Some(0)),
        (NodeType::NeoRs, 1, 1, Some(1), Some(1)),
        (
            NodeType::NeoRs,
            max_ms,
            max_pool,
            Some(max_ms),
            Some(max_pool),
        ),
        (NodeType::NeoRs, max_ms + 1, max_pool + 1, None, None),
        (NodeType::NeoRs, u64::MAX, 1 << 63, None, None),
        (NodeType::NeoGo, 0, 1 << 63, None, None),
        (NodeType::NeoCli, 15000, 50000, Some(15000), Some(50000)),
    ] {
        now += 1;
        node.node_type = client;
        *rpc.lock().unwrap() = Replies {
            version: Some(
                json!({"result":{"protocol":{"network":894710606,"msperblock":ms,"memorypoolmaxtransactions":capacity,"validatorscount":7},"useragent":"fixture"}}),
            ),
            ..Default::default()
        };
        let pass = run_pass(
            &mut Scheduler::default(),
            std::slice::from_ref(&node),
            &ObservationPolicy::default(),
            now,
        );
        let sample = pass.get(&node.id).unwrap();
        repo.record_node_sample(sample).unwrap();
        let rows = repo.recent_node_samples(&node.id, 16).unwrap();
        let current = &rows[0];
        assert_eq!(current.sampled_at_unix, now);
        assert_eq!(current.observed_magic.value(), Some(&894710606));
        assert_eq!(
            current.client_version.value().map(String::as_str),
            Some("fixture")
        );
        assert_eq!(current.validators_count.value(), Some(&7));
        assert_eq!(current.ms_per_block.value().copied(), got_ms);
        assert_eq!(current.mempool_capacity.value().copied(), got_capacity);
        let derived = derive(&rows, &ReferenceHead::SelfOnly, now);
        assert_eq!(
            derived.block_interval_seconds,
            got_ms.map(|v| (v / 1000).max(1))
        );
        assert_eq!(
            derived.mempool_utilisation,
            got_capacity.filter(|v| *v > 0).map(|v| 2.0 / v as f64)
        );
        assert_eq!(rpc.lock().unwrap().calls.len(), 6);
    }
}

#[test]
fn fleet_inventory_keeps_a_historical_probe_label_only_for_its_own_source() {
    use neo_nexus::rpc_health::{RpcHealthReport, RpcHealthStatus};
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (node, rpc) = local_sampler(&server);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let http = agent();
    let cookie = signed_in(&http, &server.base_url);
    let get = |query: &str| {
        let raw = get_page(
            &http,
            &cookie,
            &format!("{}/api/fleet{query}", server.base_url),
        )
        .into_string()
        .unwrap();
        serde_json::from_str::<Value>(&raw).unwrap()["nodes"][0].clone()
    };
    let endpoint = neo_nexus::rpc_health::node_rpc_endpoint(&node);
    for status in NodeStatus::ALL {
        repo.update_node_status(&node.id, status, None).unwrap();
        assert_eq!(get("")["status"], status.label());
        assert_eq!(
            get("?view=process"),
            json!({"id":node.id,"status":status.label()})
        );
    }
    let mut report = RpcHealthReport {
        endpoint: endpoint.clone(),
        status: RpcHealthStatus::Healthy,
        version: None,
        block_count: Some(121),
        methods: vec![],
    };
    repo.record_rpc_health_at(&node, &report, now - 600)
        .unwrap();
    assert_eq!(get("")["rpc_health"], "healthy · block 121");
    report.endpoint = "http://fixture.invalid".into();
    repo.record_rpc_health_at(&node, &report, now - 10).unwrap();
    assert_eq!(get("")["rpc_health"], "no probe yet");
    report.endpoint = endpoint;
    for (ago, status, expected) in [
        (9, RpcHealthStatus::Healthy, "healthy"),
        (7, RpcHealthStatus::Degraded, "degraded"),
        (5, RpcHealthStatus::Unreachable, "unreachable"),
    ] {
        report.status = status;
        report.block_count = None;
        repo.record_rpc_health_at(&node, &report, now - ago)
            .unwrap();
        assert_eq!(get("")["rpc_health"], expected);
    }
    repo.record_rpc_health_at(&node, &report, now + 300)
        .unwrap();
    assert_eq!(get("")["rpc_health"], "no probe yet");
    assert!(rpc.lock().unwrap().calls.is_empty());
}

#[test]
fn filtered_inventory_keeps_hidden_reference_nodes_and_skips_missing_samples() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let db = rusqlite::Connection::open(&server.db_path).unwrap();
    let head = create_node(&server.db_path, "hidden-leader", 28780);
    let empty = create_node(&server.db_path, "match-a", 28782);
    let lagging = create_node(&server.db_path, "match-b", 28784);
    let first = create_node(&server.db_path, "first-match", 28786);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    for (id, count) in [(&head, 201), (&first, 191), (&lagging, 151)] {
        repo.update_node_status(id, NodeStatus::Running, None)
            .unwrap();
        let node = repo.node_by_name_or_id(id).unwrap();
        db.execute("INSERT INTO node_samples (node_id,sampled_at_unix,endpoint,head_ok,block_height,header_height,peers_connected,observed_magic)
            VALUES (?1,?2,?3,1,?4,?4,6,894710606)",
            rusqlite::params![id,now,neo_nexus::rpc_health::node_rpc_endpoint(&node),count]).unwrap();
    }
    let http = patient_agent();
    let cookie = signed_in(&http, &server.base_url);
    for density in ["comfortable", "compact"] {
        server.state.commands.save_app_ui_density(density).unwrap();
        let page = get_page(
            &http,
            &cookie,
            &format!("{}/nodes?q=MaTcH&network=testnet", server.base_url),
        )
        .into_string()
        .unwrap();
        assert!(!page.contains(&format!("data-node-id=\"{head}\"")));
        let mut rest = page.as_str();
        for (id, expected) in [
            (&first, Some("10 behind ")),
            (&empty, None),
            (&lagging, Some("50 behind ")),
        ] {
            let (_, cells) = rest.split_once(&format!("data-node-id=\"{id}\"")).unwrap();
            let row;
            (row, rest) = cells.split_once("</tr>").unwrap();
            if density == "comfortable" {
                if let Some(lag) = expected {
                    assert!(row.contains(lag), "{id}: {row}");
                } else {
                    assert!(!row.contains(" behind "));
                }
            }
        }
    }
}

#[test]
fn retry_after_delays_only_automatic_reads_from_the_refusing_source() {
    use std::time::{Duration, Instant};
    let server = spawn_server();
    let (mut node, replies) = local_sampler(&server);
    let policy = ObservationPolicy::default();
    for (client, total) in [(NodeType::NeoRs, 6), (NodeType::NeoXGeth, 7)] {
        node.node_type = client;
        let mut other = node.clone();
        other.id.push_str("-other");
        for status in [429, 503] {
            for at in 1..=total {
                let mut scheduler = Scheduler::default();
                let mut headers = vec![("Retry-After", "120")];
                if at % 2 == 0 || at == total {
                    headers.push(("Content-Range", "bytes 0-2/5"));
                }
                *replies.lock().unwrap() = Replies {
                    interrupt: Some((at, status, json!({"result":1}))),
                    interrupt_headers: headers,
                    ..Default::default()
                };
                let before = Instant::now();
                let nodes = std::slice::from_ref(&node);
                let pass = run_pass(&mut scheduler, nodes, &policy, 1_770_000_000);
                let after = Instant::now();
                assert_eq!(pass.get(&node.id).unwrap().head_ok, at > 1);
                assert_eq!(replies.lock().unwrap().calls.len(), at);
                let early = scheduler.due(
                    &[node.clone(), other.clone()],
                    before + Duration::from_secs(119),
                    &policy,
                );
                assert_eq!(early.len(), 1, "{client} HTTP {status} at {at}");
                assert_eq!(early[0].node_id, other.id);
                assert_eq!(
                    scheduler
                        .due(nodes, after + Duration::from_secs(120), &policy)
                        .len(),
                    1
                );
            }
        }
    }
}

#[test]
fn retry_after_stops_only_the_current_pass_even_when_the_body_is_rejected() {
    use neo_nexus::observe::SampleClass;
    use std::time::{Duration, Instant};

    let server = spawn_server();
    let (mut node, replies) = local_sampler(&server);
    let policy = ObservationPolicy::default();
    for (kind, total) in [(NodeType::NeoRs, 6), (NodeType::NeoXGeth, 7)] {
        node.node_type = kind;
        for at in [2, 5] {
            for (headers, paused) in [
                (vec![("Retry-After", "5")], true),
                (
                    vec![("Retry-After", "5"), ("Content-Type", "text/html")],
                    true,
                ),
                (
                    vec![("Retry-After", "5"), ("Content-Range", "bytes 0-4/9")],
                    true,
                ),
                (vec![("Retry-After", "0")], false),
                (vec![("Retry-After", "+5")], false),
                (vec![("Retry-After", "later")], false),
                (vec![], false),
            ] {
                let mut scheduler = Scheduler::default();
                *replies.lock().unwrap() = Replies {
                    interrupt: Some((at, 503, json!({"result":1}))),
                    interrupt_headers: headers,
                    ..Default::default()
                };
                let nodes = std::slice::from_ref(&node);
                let first = run_pass(&mut scheduler, nodes, &policy, 1_770_000_000);
                let sample = first.get(&node.id).unwrap();
                assert!(sample.head_ok && sample.block_height.is_known());
                assert_eq!(
                    replies.lock().unwrap().calls.len(),
                    if paused { at } else { total }
                );
                if !paused {
                    continue;
                }
                assert!(run_pass(&mut scheduler, nodes, &policy, 1_770_000_001)
                    .samples
                    .is_empty());
                scheduler.record(
                    &node.id,
                    &[SampleClass::Head, SampleClass::Peers],
                    Instant::now() - Duration::from_secs(16),
                    true,
                );
                *replies.lock().unwrap() = Replies::default();
                let second = run_pass(&mut scheduler, nodes, &policy, 1_770_000_016);
                assert!(second.get(&node.id).unwrap().observed_magic.is_known());
            }
        }
    }
}

#[test]
fn an_http_gate_stops_only_the_current_node_and_retries_missing_classes_with_the_head() {
    use neo_nexus::observe::SampleClass;
    use std::time::{Duration, Instant};

    let server = spawn_server();
    let (mut node, replies) = local_sampler(&server);
    let policy = ObservationPolicy::default();
    let now = 1_770_000_000;
    node.node_type = NodeType::NeoRs;
    for (status, code) in [(429, -32001), (401, -600)] {
        for at in 1..=6 {
            let mut scheduler = Scheduler::default();
            *replies.lock().unwrap() = Replies {
                interrupt: Some((
                    at,
                    status,
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":code}}),
                )),
                ..Default::default()
            };
            let nodes = std::slice::from_ref(&node);
            let pass = run_pass(&mut scheduler, nodes, &policy, now);
            let sample = pass.get(&node.id).unwrap();
            assert_eq!(sample.head_ok, at > 1);
            assert_eq!(scheduler.consecutive_failures(&node.id), u32::from(at == 1));
            assert!(run_pass(&mut scheduler, nodes, &policy, now + 1)
                .samples
                .is_empty());
            assert_eq!(replies.lock().unwrap().calls.len(), at, "refused call {at}");
            for (i, known) in [
                sample.block_height.is_known(),
                sample.header_height.is_known(),
                sample.head_block_time_unix.is_known(),
                sample.peers_connected.is_known(),
                sample.observed_magic.is_known(),
                sample.mempool_verified.is_known(),
            ]
            .into_iter()
            .enumerate()
            {
                assert_eq!(known, i + 1 < at);
            }
            if at < 5 {
                assert!(matches!(
                    sample.observed_magic,
                    Observation::Unknown(NotSampled::NeverSampled)
                ));
            }
            if at == 1 {
                continue;
            } // An unavailable head keeps its existing backoff.
            let due = scheduler.due(nodes, Instant::now() + Duration::from_secs(16), &policy);
            let classes = &due[0].classes;
            assert!(classes.contains(&SampleClass::Head));
            assert!(classes.contains(&SampleClass::Peers));
            assert_eq!(classes.contains(&SampleClass::HeadTime), at <= 3);
            assert_eq!(classes.contains(&SampleClass::Identity), at <= 5);
            assert!(classes.contains(&SampleClass::Pool));

            // Advance the due classes without sleeping or changing production cadence.
            scheduler.record(
                &node.id,
                &[SampleClass::Head, SampleClass::Peers],
                Instant::now() - Duration::from_secs(16),
                true,
            );
            *replies.lock().unwrap() = Replies::default();
            let recovered = run_pass(&mut scheduler, nodes, &policy, now + 16);
            let fresh = recovered.get(&node.id).unwrap();
            assert!(fresh.head_ok);
            assert_eq!(fresh.observed_magic.is_known(), at <= 5);
            assert_eq!(fresh.mempool_unverified.value(), Some(&2));
            assert_eq!(replies.lock().unwrap().calls.len(), classes.len() + 1);
        }
    }
}

#[test]
fn a_refused_neo_x_call_does_not_cancel_a_concurrent_n3_sample() {
    use neo_nexus::observe::SampleClass;
    use std::time::{Duration, Instant};

    let first = spawn_server();
    let second = spawn_server();
    let (mut x, gate) = local_sampler(&first);
    let (n3, other) = local_sampler(&second);
    x.node_type = NodeType::NeoXGeth;
    let nodes = [x, n3];
    let policy = ObservationPolicy::default();
    for at in 2..=7 {
        let mut scheduler = Scheduler::default();
        *gate.lock().unwrap() = Replies {
            interrupt: Some((at, 429, json!({"result":1}))),
            ..Default::default()
        };
        *other.lock().unwrap() = Replies::default();
        let pass = run_pass(&mut scheduler, &nodes, &policy, 1_770_000_000);
        assert_eq!(gate.lock().unwrap().calls.len(), at);
        assert_eq!(other.lock().unwrap().calls.len(), 6);
        let limited = pass.get(&nodes[0].id).unwrap();
        let unaffected = pass.get(&nodes[1].id).unwrap();
        assert!(limited.head_ok);
        assert_eq!(limited.observed_magic.is_known(), at > 5);
        assert_eq!(limited.client_version.is_known(), at > 6);
        assert_eq!(unaffected.mempool_unverified.value(), Some(&2));
        let due = scheduler.due(&nodes, Instant::now() + Duration::from_secs(16), &policy);
        let next = |id: &str| &due.iter().find(|job| job.node_id == id).unwrap().classes;
        assert_eq!(next(&nodes[0].id).contains(&SampleClass::Identity), at <= 6);
        assert!(next(&nodes[0].id).contains(&SampleClass::Pool));
        assert_eq!(next(&nodes[1].id), &[SampleClass::Head, SampleClass::Peers]);
    }
}

#[test]
fn a_rate_limit_survives_an_oversized_error_body() {
    let server = spawn_server();
    let (node, rpc) = local_sampler(&server);
    rpc.lock().unwrap().interrupt = Some((2, 429, json!("x".repeat(2 * 1024 * 1024))));
    let pass = run_pass(
        &mut Scheduler::default(),
        std::slice::from_ref(&node),
        &ObservationPolicy::default(),
        1_770_000_000,
    );
    assert!(pass.get(&node.id).unwrap().head_ok);
    assert_eq!(rpc.lock().unwrap().calls.len(), 2);
}

#[test]
fn ordinary_rpc_method_errors_still_allow_unrelated_classes() {
    let server = spawn_server();
    let (node, replies) = local_sampler(&server);
    for (status, body) in [
        (500, json!({"jsonrpc":"2.0","error":{"code":-32601}})),
        (200, json!({"jsonrpc":"2.0","error":{"code":-32001}})),
        (
            200,
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-600}}),
        ),
        (
            401,
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-32600}}),
        ),
        (
            401,
            json!({"jsonrpc":"2.0","id":"neonexus-observe","error":{"code":-600}}),
        ),
        (401, json!({"jsonrpc":"2.0","error":{"code":-600}})),
        (
            401,
            json!({"jsonrpc":"1.0","id":null,"error":{"code":-600}}),
        ),
        (
            401,
            json!({"jsonrpc":"2.0","id":null,"result":1,"error":{"code":-600}}),
        ),
    ] {
        *replies.lock().unwrap() = Replies {
            interrupt: Some((2, status, body)),
            ..Default::default()
        };
        let pass = run_pass(
            &mut Scheduler::default(),
            std::slice::from_ref(&node),
            &ObservationPolicy::default(),
            1_770_000_000,
        );
        let sample = pass.get(&node.id).unwrap();
        assert!(sample.head_ok);
        assert!(!sample.header_height.is_known());
        assert!(sample.observed_magic.is_known());
        assert_eq!(sample.mempool_unverified.value(), Some(&2));
        assert_eq!(replies.lock().unwrap().calls.len(), 6);
    }
}

#[test]
fn failed_head_responses_stop_the_pass_before_followup_requests() {
    let server = spawn_server();
    let (node, replies) = local_sampler(&server);
    for (status, body) in [
        (429, json!({"result":1})),
        (503, json!({"result":1})),
        (201, json!({"result":1})),
        (206, json!({"result":1})),
        (200, json!({"id":"unrelated","result":1})),
        (200, json!({"jsonrpc":"1.0","result":1})),
        (200, json!({"error":{"code":-32601}})),
        (500, json!({"error":{"code":-32601}})),
    ] {
        *replies.lock().unwrap() = Replies {
            status,
            head: Some(body.clone()),
            ..Default::default()
        };
        let pass = run_pass(
            &mut Scheduler::default(),
            std::slice::from_ref(&node),
            &ObservationPolicy::default(),
            1_770_000_000,
        );
        let sample = pass.get(&node.id).unwrap();
        assert!(!sample.head_ok, "{status} {body}");
        if body.get("error").is_some() {
            assert!(matches!(
                sample.block_height,
                Observation::Unknown(NotSampled::MethodUnsupported { .. })
            ));
        }
        assert_eq!(replies.lock().unwrap().calls.len(), 1, "{status} {body}");
    }
}
