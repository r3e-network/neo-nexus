use super::*;
use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
#[path = "read_routes/diagnosis.rs"]
mod diagnosis;
#[path = "read_routes/handoff.rs"]
mod handoff;
#[path = "read_routes/inspection.rs"]
mod inspection;
#[path = "read_routes/replies.rs"]
mod replies;
#[path = "read_routes/sampling.rs"]
mod sampling;
#[path = "read_routes/views.rs"]
mod views;

type LogTxid = fn(&str) -> Option<Value>;

#[derive(Clone, Copy, Default)]
struct Chain {
    tip: u64,
    rpc_reads: usize,
    public_chain: Option<(u64, &'static str)>,
    location_fields: bool,
    nep17_reply: Option<&'static str>,
    n3_object_reply: Option<&'static str>,
    pause_at: usize,
    http_limited: Option<&'static str>,
    confirmations: Option<u64>,
    missing_hash_code: Option<i32>,
    bad_root: Option<u64>,
    no_root: bool,
    throttle_roots: bool,
    other_chain: bool,
    other_genesis: bool,
    alternate_block: Option<u64>,
    absent_block: Option<u64>,
    other_member: bool,
    duplicate_committee: bool,
    designation_fault: bool,
    removed: bool,
    wrong_balance: bool,
    mine_on_read: bool,
    valid_governance: bool,
    failed_validator_read: bool,
    bad_votes: bool,
    wrong_event: bool,
    log_txid: Option<LogTxid>,
    edit_log: Option<fn(&mut Value)>,
    invalid_log: bool,
    failed_execution: bool,
}

const MEMBER: &str = "03b209fd4f53a7170ea4444e0cb0a6bb6a53c2bd016926989cf85f9b0fba17a70c";

fn replica(
    server: &Server,
    repo: &Repository,
    name: &str,
    p2p_port: u16,
) -> (String, Arc<Mutex<Chain>>) {
    typed_replica(server, repo, name, p2p_port, NodeType::NeoGo)
}

struct ReadGate {
    started: std::sync::mpsc::Sender<()>,
    release: tokio::sync::Notify,
}

fn typed_replica(
    server: &Server,
    repo: &Repository,
    name: &str,
    p2p_port: u16,
    node_type: NodeType,
) -> (String, Arc<Mutex<Chain>>) {
    controlled_replica(server, repo, name, p2p_port, node_type, None)
}

fn controlled_replica(
    server: &Server,
    repo: &Repository,
    name: &str,
    p2p_port: u16,
    node_type: NodeType,
    gate: Option<Arc<ReadGate>>,
) -> (String, Arc<Mutex<Chain>>) {
    use axum::response::IntoResponse;
    let data = Arc::new(Mutex::new(Chain {
        tip: 10,
        ..Default::default()
    }));
    let shared = data.clone();
    let app = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let mut state=shared.lock().unwrap();
            state.rpc_reads += 1;
            let chain = *state;
            if chain.mine_on_read && req["method"]=="getnep17balances"{state.tip+=1;}
            if chain.mine_on_read && req["method"]=="invokefunction" && req["params"][1]=="balanceOf"{state.tip+=1;}
            drop(state);
            let gate = gate.clone();
            async move {
                if chain.rpc_reads == chain.pause_at {
                    let gate = gate.unwrap();
                    gate.started.send(()).unwrap();
                    gate.release.notified().await;
                }
                if chain.http_limited.is_some_and(|method| req["method"] == method) {
                    return (axum::http::StatusCode::TOO_MANY_REQUESTS, [("Retry-After", "0")], "{}").into_response();
                }
                let h = req["params"][0].as_u64().unwrap_or(0);
                let root = if chain.bad_root == Some(h) { 12345 } else { h };
                let result = match req["method"].as_str() {
                    Some("getversion") => {
                        let magic=chain.public_chain.map_or(if chain.other_chain {222}else{111}, |(id,_)| id);
                        if chain.location_fields {
                            json!({"protocol":{"network":magic}, "host":"fixture-location-rpc",
                                "origin":"fixture-location-origin", "version":127})
                        } else {
                            json!({"protocol":{"network":magic}})
                        }
                    }
                    Some("getpeers") if chain.location_fields => json!({
                        "connected":[{"address":"fixture-location-first","port":10333},
                            {"address":"fixture-location-second"}],
                        "bad":["fixture-location-third"], "count":2
                    }),
                    Some("getblockcount") => json!(chain.tip + 1),
                    Some("getblock"|"getblockheader"|"getrawtransaction"|"gettransactionheight"|
                         "getapplicationlog"|"invokescript"|"invokefunction") if chain.n3_object_reply.is_some() =>
                        serde_json::from_str(chain.n3_object_reply.unwrap()).unwrap(),
                    Some("getnep17balances") => match chain.nep17_reply {
                        Some(reply) => serde_json::from_str(reply).unwrap(),
                        None => json!({"balance":[{"amount":if chain.wrong_balance{"hidden-reply-777"}else{"12"}}]}),
                    },
                    Some("eth_chainId")=>json!(format!("0x{:x}",chain.public_chain.map_or(0x12345, |(id,_)| id))),
                    Some("eth_blockNumber")=>json!(format!("0x{:x}",chain.tip)),
                    Some("eth_getBlockByNumber")=>{
                        let n=req["params"][0].as_str().unwrap();
                        let n=u64::from_str_radix(n.trim_start_matches("0x"),16).unwrap();
                        let hash=match (n,chain.public_chain) {
                            (0,Some((_,genesis))) => genesis.to_owned(),
                            _=>format!("0x{n:064x}"),
                        };
                        json!({"number":format!("0x{n:x}"),"hash":hash,"stateRoot":format!("0x{n:064x}"),"transactions":[format!("0x{:064x}",111)]})
                    }
                    Some("eth_getBalance") if req["params"][1]=="latest"=>json!("0xde0b6b3a7640001"),
                    Some("eth_getBalance")=>req["params"][1].clone(),
                    Some("eth_getTransactionReceipt"|"getrawtransaction") if req["params"][0]==format!("0x{:064x}",0)=>Value::Null,
                    Some("getrawtransaction") if req["params"][0]==format!("0x{:064x}",113)=>json!({"hash":req["params"][0]}),
                    Some("eth_getTransactionReceipt") if chain.invalid_log=>json!({
                        "blockNumber":"0x3","transactionHash":req["params"][0],"transactionIndex":"0x0",
                        "blockHash":format!("0x{:064x}",3),"status":"0x1","gasUsed":"0x5208",
                        "logs":[{"address":format!("0x{:040x}",4),"topics":[],"data":"0x","transactionIndex":"0x1"}]
                    }),
                    Some("eth_getTransactionReceipt")=>json!({"blockNumber":"0x3","transactionHash":req["params"][0],"transactionIndex":"0x0","blockHash":format!("0x{:064x}",3),"status":if chain.wrong_balance{"0x0"}else{"0x1"},"gasUsed":"0x5208","logs":[]}),
                    Some("gettransactionheight")=>json!(3),
                    Some("getrawtransaction")=>json!({"hash":req["params"][0],"blockhash":format!("0x{:064x}",3),"confirmations":chain.confirmations.unwrap_or_else(|| chain.tip.saturating_sub(2)),"vmstate":if chain.invalid_log || chain.failed_execution{"FAULT"}else{"HALT"}}),
                    Some("getblock")=>json!({"index":h,"hash":format!("0x{h:064x}"),"tx":[{"hash":format!("0x{:064x}",111)}]}),
                    Some("getapplicationlog")=>{
                        let id = &req["params"][0];
                        let mut log = json!({"executions":[{"trigger":"Application","vmstate":if chain.failed_execution{"FAULT"}else{"HALT"},"gasconsumed":"55","stack":[],"notifications":[{"state":if chain.wrong_event{"hidden-event"}else{"hidden-original"}}]}]});
                        if let Some(override_id) = chain.log_txid {
                            log["blockhash"] = json!(format!("0x{:064x}",3));
                            if let Some(value) = id.as_str().and_then(override_id) { log["txid"]=value; }
                        } else {
                            log["txid"] = id.clone();
                        }
                        if let Some(edit) = chain.edit_log { edit(&mut log); }
                        log
                    },
                    Some("invokefunction") if req["params"][1]=="balanceOf"=>{
                        let neo=req["params"][0].as_str().unwrap().starts_with("0xef407");
                        let amount=if neo{"17"}else if chain.wrong_balance{"753100001"}else{"753100000"};
                        json!({"state":"HALT","stack":[{"type":"Integer","value":amount}]})
                    }
                    Some("getnextblockvalidators") if chain.failed_validator_read => {
                        return Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32603,"message":"hidden-origin.internal"}})).into_response();
                    }
                    Some("getnextblockvalidators") if chain.valid_governance=>json!([{"publickey":MEMBER}]),
                    Some("getcandidates") if chain.valid_governance=>json!([{"publickey":MEMBER,"votes":if chain.bad_votes{"30"}else{"29"}}]),
                    Some("getcommittee") if chain.duplicate_committee => json!([MEMBER,MEMBER.to_uppercase()]),
                    Some("getcommittee") if chain.other_member =>json!([format!("02{}", &MEMBER[2..])]),
                    Some("getcommittee") =>json!([MEMBER]),
                    Some("invokefunction") if chain.designation_fault=>json!({"state":"FAULT","stack":[{"type":"Array","value":[]}]}),
                    Some("invokefunction") if chain.removed=>json!({"state":"HALT","stack":[{"type":"Array","value":[]}]}),
                    Some("getnextblockvalidators")=>json!([{"publickey":"bad data"}]),
                    Some("invokefunction") if req["params"][1]=="getDesignatedByRole"=>json!({
                        "state":"HALT","stack":[{"type":"Array","value":[{"type":"ByteString","value":"A7IJ/U9TpxcOpERODLCmu2pTwr0BaSaYnPhfmw+6F6cM"}]}]
                    }),
                    Some("getblockhash") if h==0 && chain.other_genesis => json!(format!("{:064x}",999)),
                    Some("getblockhash") if Some(h)==chain.alternate_block => json!(format!("{:064x}",h+99)),
                    Some("getblockhash") if Some(h)==chain.absent_block => {
                        if let Some(code) = chain.missing_hash_code {
                            return Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":code,"message":"Unknown block"}})).into_response();
                        }
                        Value::Null
                    }
                    Some("getblockhash") => match (h,chain.public_chain) {
                        (0,Some((_,genesis)))=>json!(genesis),
                        _=>json!(format!("{h:064x}")),
                    },
                    Some("getstateroot") if chain.throttle_roots => return Json(json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32001,"message":"Too many requests"}})).into_response(),
                    Some("getstateroot") if !chain.no_root => {
                        json!({"index":h,"roothash":format!("{root:064x}")})
                    }
                    _ => Value::Null,
                };
                Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result})).into_response()
            }
        }),
    );
    let rpc_port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, app).await.unwrap() });
        port
    });
    let node = repo
        .create_node(NewNode {
            name: name.into(),
            node_type,
            network: Network::Private,
            binary_path: std::env::current_exe().unwrap(),
            args: vec![],
            runtime_version: "0.122".into(),
            storage_engine: node_type.default_storage_engine(),
            rpc_port,
            p2p_port,
            ws_port: None,
        })
        .unwrap();
    repo.update_node_status(&node.id, NodeStatus::Running, None)
        .unwrap();
    (node.id, data)
}

#[test]
fn chat_checks_committee_and_designations_without_assuming_a_signer() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, _) = replica(&server, &repo, "roles", 21021);
    let chat = super::assistant::Chat::new(&server, &id);
    let html = chat.ask("链上身份");
    assert!(html.contains("NeoFSAlphabet") && html.contains("StateValidator"));
    assert!(html.contains("includes_bound_key&quot;: null"));
    assert!(html.contains("count&quot;: 1"));
    assert!(html.contains("count&quot;: null"));
    assert!(!html.contains("03b209fd4f53"));
}

#[test]
fn identity_watches_confirm_changes_preserve_evidence_and_deduplicate_alerts() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, chain) = replica(&server, &repo, "watch", 21023);
    let chat = super::assistant::Chat::new(&server, &id);
    let cli = |flag: &str, args: &[&str], exit: i32| {
        let result = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg(flag)
            .arg(repo.db_path())
            .arg("watch")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(exit),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(!text.contains(MEMBER));
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let status = || cli("--identity-watch-json", &[], 0);
    assert_eq!(cli("--node-identity-json", &[], 0)["designation_index"], 11);
    let pending = chat.propose(&format!("关注身份 oracle {MEMBER}"));
    assert_eq!(status()["watch_ids"], json!([]));
    assert!(chat.confirm(&pending).contains("已关注身份"));
    assert!(chat
        .ask(&format!("关注身份 oracle {}", MEMBER.to_uppercase()))
        .contains("已在关注列表"));
    assert!(chat
        .ask(&format!("关注身份 validator {}", "a".repeat(64)))
        .contains("敏感"));
    let id1 = status()["watch_ids"][0].as_str().unwrap().to_string();
    let second = cli("--identity-watch-json", &["add", "committee", MEMBER], 0);
    assert_eq!(second["watch_ids"].as_array().unwrap().len(), 2);
    let run = || chat.confirm(&chat.propose("巡检身份"));
    let first = run();
    assert!(first.contains("oracle（预期） · 在列") && first.contains("committee（预期） · 在列"));
    assert!(!first.contains(MEMBER));
    let check = |exit| cli("--check-identity-json", &[], exit);
    assert_eq!(check(0)["changed"], false);
    chain.lock().unwrap().designation_fault = true;
    chain.lock().unwrap().duplicate_committee = true;
    let unknown = check(1);
    assert_eq!(unknown["report"]["entries"][0]["present"], Value::Null);
    assert_eq!(unknown["report"]["entries"][1]["present"], Value::Null);
    assert_eq!(unknown["report"]["entries"][1]["last_confirmed"], true);
    chain.lock().unwrap().designation_fault = false;
    chain.lock().unwrap().duplicate_committee = false;
    chain.lock().unwrap().removed = true;
    chain.lock().unwrap().tip = 11;
    assert!(run().contains("已失去资格"));
    assert_eq!(check(1)["changed"], false);
    let stored = status()["report"].clone();
    assert_eq!(stored["entries"][1]["lost"], true);
    assert!(chat.ask("诊断").contains("已失去资格"));
    chain.lock().unwrap().other_chain = true;
    assert!(run().contains("链身份变化"));
    let failure = check(1);
    assert_eq!(failure["changed"], false);
    assert_eq!(failure["assessment"]["sample"], "source_mismatch");
    assert!(failure["report"].is_null());
    assert_eq!(stored, status()["report"]);
    chain.lock().unwrap().other_chain = false;
    chain.lock().unwrap().tip = 9;
    assert!(run().contains("链头回退"));
    let pending = status();
    assert_eq!(pending["failure"]["sample"], "source_mismatch");
    assert_eq!(pending["failure"]["last_attempt"], "behind");
    assert_eq!(pending["failure"]["consecutive"], 3);
    assert_eq!(pending["current"], false);
    assert_eq!(stored, status()["report"]);
    chain.lock().unwrap().tip = 12;
    chain.lock().unwrap().removed = false;
    assert_eq!(check(0)["report"]["entries"][1]["lost"], false);
    assert!(status()["failure"].is_null());
    let events = repo.list_recent_events(100).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.message.contains("链身份变化") && e.severity == EventSeverity::Critical)
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e.message.contains("身份采样恢复"))
            .count(),
        1
    );
    assert!(chat.ask("身份监控").contains(&id1));
    chat.confirm(&chat.propose(&format!("取消身份关注 {id1}")));
    assert_eq!(status()["report"]["entries"].as_array().unwrap().len(), 1);
    assert!(repo.load_node_signer_key(&id).unwrap().is_none());
    assert_eq!(
        repo.list_recent_events(100)
            .unwrap()
            .iter()
            .filter(
                |e| e.kind == neo_nexus::events::EventKind::IdentityStatusChanged
                    && e.severity == EventSeverity::Critical
                    && e.message.contains("已失去资格")
            )
            .count(),
        1
    );
    assert!(repo
        .list_recent_events(100)
        .unwrap()
        .iter()
        .all(|e| !e.message.contains(MEMBER)));
}

#[test]
fn identity_monitor_preserves_alert_state_across_restarts_and_suppresses_repeats() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (id, chain) = replica(&server, &repo, "observed", 21314);
    repo.update_node_status(&id, NodeStatus::Running, Some(std::process::id()))
        .unwrap();
    repo.save_rpc_health_monitor_policy(neo_nexus::rpc_health::RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: 30,
    })
    .unwrap();
    let chat = super::assistant::Chat::new(&server, &id);
    let add = chat.propose(&format!("关注身份 oracle {MEMBER}"));
    assert!(chat.confirm(&add).contains("已关注身份"));
    let db = rusqlite::Connection::open(repo.db_path()).unwrap();
    let inspect = |revision: u64| {
        let engine = neo_nexus::supervision::Engine::start(server.state.engine_state()).unwrap();
        let observed = wait_until(Duration::from_secs(12), || {
            db.query_row(
                "SELECT revision FROM identity_reports WHERE node_id=?1",
                [&id],
                |r| r.get::<_, u64>(0),
            )
            .is_ok_and(|n| n >= revision)
        });
        drop(engine);
        assert!(observed, "round {revision}");
        repo.list_recent_events(100)
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == neo_nexus::events::EventKind::IdentityStatusChanged)
            .collect::<Vec<_>>()
    };
    assert!(inspect(1).is_empty());
    chain.lock().unwrap().designation_fault = true;
    let warning = inspect(2);
    assert_eq!(warning.len(), 1);
    assert_eq!(warning[0].severity, EventSeverity::Warning);
    {
        let mut state = chain.lock().unwrap();
        state.tip += 1;
        state.designation_fault = false;
        state.removed = true;
    }
    let loss = inspect(3);
    assert_eq!(loss.len(), 2);
    assert!(loss[0].message.contains("已失去资格"));
    assert_eq!(loss[0].severity, EventSeverity::Critical);
    assert_eq!(inspect(4).len(), 2);
    chain.lock().unwrap().removed = false;
    let recovery = inspect(5);
    assert_eq!(recovery.len(), 3);
    assert_eq!(recovery[0].severity, EventSeverity::Info);
    assert!(recovery[0].message.contains("在列"));
    repo.update_node_status(&id, NodeStatus::Stopped, None)
        .unwrap();
    repo.delete_node(&id).unwrap();
    for table in ["identity_watches", "identity_reports", "identity_failures"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, usize>(0))
                .unwrap(),
            0
        );
    }
}

#[test]
fn recover_read_route_checks_historical_state_and_two_live_replicas() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (original, a) = replica(&server, &repo, "first", 20001);
    let (witness, b) = replica(&server, &repo, "second", 20002);
    let (target, c) = replica(&server, &repo, "third", 20003);
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).unwrap();
    let url = format!("{base}/compare");
    let submit = |params: &str, ok: bool| {
        let res = post_form_as(&http, &session, &url, params);
        let redirect = res.header("location").unwrap();
        assert_eq!(res.status(), 303);
        assert_eq!(redirect.contains("flash_kind=danger"), !ok, "{redirect}");
    };
    let page = || get_page(&http, &session, &url).into_string().unwrap();
    submit(&format!("left={witness}&right={original}&name=team"), true);
    let recover =
        format!("action=recover&offline={original}&left={witness}&right={target}&name=team");
    submit(&recover, false);
    assert!(!page().contains("Verify and recover"));
    a.lock().unwrap().tip = 15;
    b.lock().unwrap().tip = 15;
    c.lock().unwrap().tip = 15;
    c.lock().unwrap().bad_root = Some(10);
    submit(&format!("left={original}&right={target}&name=team"), false);
    repo.update_node_status(&original, NodeStatus::Stopped, None)
        .unwrap();
    assert!(repo.delete_node(&original).is_err());
    assert!(page().contains("Verify and recover"));
    submit(&recover, false);
    c.lock().unwrap().bad_root = None;
    b.lock().unwrap().bad_root = Some(10);
    submit(&recover, false);
    b.lock().unwrap().bad_root = None;
    c.lock().unwrap().tip = 14;
    submit(&recover, false);
    c.lock().unwrap().tip = 15;
    c.lock().unwrap().no_root = true;
    submit(&recover, false);
    c.lock().unwrap().no_root = false;
    b.lock().unwrap().other_chain = true;
    c.lock().unwrap().other_chain = true;
    submit(&recover, false);
    b.lock().unwrap().other_chain = false;
    c.lock().unwrap().other_chain = false;
    assert!(page().contains("Block 10"));
    submit(&recover, true);
    assert!(page().contains("Block 15"));
    assert!(!page().contains("Verify and recover"));
    submit(&format!("action=remove&left={original}&name=team"), false);
    submit(&format!("action=remove&left={target}&name=team"), true);
    assert!(!page().contains("Remove route"));
    repo.delete_node(&original).unwrap();
}

#[test]
fn guarded_reads_check_witness_and_supervision_recovers_once_after_crash() {
    let server = spawn_supervised_server();
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_rpc_health_monitor_policy(neo_nexus::rpc_health::RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: 10,
    })
    .unwrap();
    let (original, a) = replica(&server, &repo, "primary", 26001);
    let (witness, b) = replica(&server, &repo, "witness", 26002);
    let (standby, c) = replica(&server, &repo, "standby", 26003);
    let run = |flag: &str, args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg(flag)
            .arg(repo.db_path())
            .args(args)
            .output()
            .unwrap()
    };
    let routes =
        || serde_json::from_slice::<Value>(&run("--read-routes-json", &[]).stdout).unwrap();
    let read = || {
        run("--routed-rpc-json", &["team", "getblockcount"])
            .status
            .success()
    };
    let source_chat = super::assistant::Chat::new(&server, &witness);
    let change = source_chat.propose("切换路由 team primary");
    source_chat.confirm(&change);
    assert_eq!(routes()[0]["node_id"], original);
    let chat = super::assistant::Chat::new(&server, &original);
    let confirm = chat.propose("启用路由保护 team witness standby");
    assert!(routes()[0]["guard"].is_null());
    let reply = chat.confirm(&confirm);
    assert!(reply.contains("已应用经用户确认的变更"));
    assert_eq!(routes()[0]["guard"]["standby_id"], standby);
    assert!(run("--run-audit-json", &[&witness, &standby])
        .status
        .success());
    a.lock().unwrap().tip = 12;
    assert!(!read(), "witness behind the target");
    b.lock().unwrap().tip = 12;
    b.lock().unwrap().bad_root = Some(12);
    assert!(!read(), "witness disagrees at the new height");
    assert_eq!(routes()[0]["height"], 10);
    b.lock().unwrap().bad_root = None;
    b.lock().unwrap().bad_root = Some(11);
    assert!(
        !read(),
        "transient mismatch between two matching checkpoints"
    );
    assert_eq!(routes()[0]["height"], 10);
    b.lock().unwrap().bad_root = None;
    assert!(read());
    assert_eq!(routes()[0]["height"], 12);
    b.lock().unwrap().tip = 78;
    c.lock().unwrap().tip = 78;
    repo.update_node_status(&original, NodeStatus::Error, None)
        .unwrap();
    assert!(wait_until(Duration::from_secs(45), || routes()[0]
        ["node_id"]
        == standby));
    let events = repo.list_recent_events(80).unwrap();
    assert!(events.iter().any(|e| e.severity == EventSeverity::Info
        && e.message.contains("team verified through block 76")));
    assert!(
        !events.iter().any(|e| e
            .message
            .contains("Automatic recovery refused for read route team")),
        "{:?}",
        events
            .iter()
            .filter(|e| e.message.contains("route team"))
            .map(|e| &e.message)
            .collect::<Vec<_>>()
    );
    let after = routes();
    assert!(after[0]["guard"]["standby_id"].is_null());
    assert_eq!(after[0]["guard"]["witness_id"], witness);
    assert!(read());
    b.lock().unwrap().no_root = true;
    assert!(!read());
    let chat = super::assistant::Chat::new(&server, &standby);
    let confirm = chat.propose("关闭路由保护 team");
    chat.confirm(&confirm);
    assert!(routes()[0]["guard"].is_null());
    assert!(read());
}

#[test]
fn historical_range_agrees_across_chat_cli_and_comparison_page() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, _) = replica(&server, &repo, "first", 27001);
    let (b, b_data) = replica(&server, &repo, "second", 27002);
    let (c, _) = replica(&server, &repo, "third", 27003);
    b_data.lock().unwrap().bad_root = Some(7);
    let chat = super::assistant::Chat::new(&server, &a);
    let answer = chat.ask("核验区间 5 10 second");
    assert!(
        answer.contains("状态根分歧 [7]") && answer.contains("与左侧一致") && answer.contains(&c)
    );
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).unwrap();
    let page = get_page(
        &http,
        &session,
        &format!("{base}/compare?left={a}&right={b}&from_height=5&height=10"),
    )
    .into_string()
    .unwrap();
    assert!(
        page.contains("5 of 6")
            && page.contains("Execution state mismatch at block 7")
            && page.contains("Additional checks at block 7")
    );
    assert!(!page.contains("Use second node for reads"));
    let cli = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--audit-blocks-json")
            .arg(repo.db_path())
            .args([&a, &b, "5", "10"])
            .output()
            .unwrap()
    };
    let bad = cli();
    assert_eq!(bad.status.code(), Some(1));
    let report = serde_json::from_slice::<Value>(&bad.stdout).unwrap();
    assert_eq!(report["verified"], false);
    assert_eq!(report["state_mismatches"], json!([7]));
    assert_eq!(report["witnesses"][0]["node_id"], c);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&a))
        .unwrap();
    let token = repo
        .create_api_token("test-admin", vec![TokenPermission::AdminAll], None)
        .unwrap()
        .1;
    let (status, reply) = mcp_call(
        &http,
        base,
        &a,
        &token,
        &json!({
            "jsonrpc":"2.0","id":34,"method":"tools/call","params":{"name":"compare_chain_state",
            "arguments":{"peer_id":b,"height":10,"from_height":5}}
        })
        .to_string(),
    );
    assert_eq!(status, 200);
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(
        reply["result"]["structuredContent"]["state_mismatches"],
        json!([7]),
        "{reply}"
    );
    b_data.lock().unwrap().bad_root = None;
    assert!(cli().status.success());
    b_data.lock().unwrap().throttle_roots = true;
    let limited = cli();
    assert_eq!(limited.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&limited.stdout).unwrap();
    assert_eq!(report["rate_limited_nodes"], json!([b]));
    assert_eq!(report["verified"], false);
    assert_eq!(report["state_mismatches"], json!([]));
    assert!(chat.ask("核验区间 5 10 second").contains("RPC 限流节点"));
    b_data.lock().unwrap().throttle_roots = false;
    b_data.lock().unwrap().wrong_event = true;
    for (query, message) in [
        ("from_height=5&trace=true", "requires a single height"),
        ("tx_offset=10000", "below 10000"),
        ("tx_offset=no", "Cannot check this interval"),
    ] {
        let invalid = get_page(
            &http,
            &session,
            &format!("{base}/compare?left={a}&right={b}&height=10&{query}"),
        )
        .into_string()
        .unwrap();
        assert!(
            invalid.contains(message)
                && invalid.contains(r#"name="height" placeholder="Latest common" value="10""#)
        );
    }
    let answer = chat.ask("定位执行分歧 10 0 second");
    assert!(answer.contains("notifications[0].state") && answer.contains("交易输出与左侧一致"));
    assert!(!answer.contains("hidden-original") && !answer.contains("hidden-event"));
    let page = get_page(
        &http,
        &session,
        &format!("{base}/compare?left={a}&right={b}&height=10&trace=true"),
    )
    .into_string()
    .unwrap();
    assert!(page.contains("notifications[0].state") && page.contains("Matches both"));
    assert!(!page.contains("Use second node for reads"));
    let trace = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
        .arg("--trace-execution-json")
        .arg(repo.db_path())
        .args([&a, &b, "10"])
        .output()
        .unwrap();
    assert_eq!(trace.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&trace.stdout).unwrap();
    assert_eq!(report["focus"]["verdict"], "verified");
    assert_eq!(report["verified"], false);
    assert_eq!(report["execution"]["outcome"], "output_mismatch");
    assert_eq!(report["witnesses"][0]["transaction_result"], "matches_left");
    let (status,reply)=mcp_call(&http,base,&a,&token,&json!({"jsonrpc":"2.0","id":35,"method":"tools/call","params":{"name":"compare_chain_state","arguments":{"peer_id":b,"height":10,"trace":true}}}).to_string());
    assert_eq!(status, 200);
    assert!(!reply.contains("hidden-"));
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["structuredContent"], report);
}

#[test]
fn background_disagreement_survives_restart_and_blocks_a_fresh_route() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, left) = replica(&server, &repo, "primary", 27111);
    let (b, right) = replica(&server, &repo, "second", 27112);
    // Both RPC fixtures are hosted by this test process. Startup reconciliation
    // correctly settles a Running row without a live process to Stopped.
    for id in [&a, &b] {
        repo.update_node_status(id, NodeStatus::Running, Some(std::process::id()))
            .unwrap();
    }
    right.lock().unwrap().bad_root = Some(6);
    let start = || neo_nexus::supervision::Engine::start(server.state.engine_state()).unwrap();
    let alarm = |needle: &str| {
        repo.list_recent_events(80).unwrap().iter().any(|event| {
            event.kind == neo_nexus::events::EventKind::ChainComparisonChanged
                && event.severity == EventSeverity::Critical
                && event.message.contains(needle)
        })
    };
    let engine = start();
    assert!(
        repo.list_nodes()
            .unwrap()
            .iter()
            .all(|n| n.status.is_running()),
        "startup events {:?}",
        repo.list_recent_events(20).unwrap()
    );
    assert!(
        wait_until(Duration::from_secs(12), || alarm("状态根分歧 [6]")),
        "monitor events {:?}",
        repo.list_recent_events(20).unwrap()
    );
    drop(engine);
    let chat = super::assistant::Chat::new(&server, &a);
    assert!(chat.ask("分歧记录").contains("高度 6 · 选择"));
    let http = agent();
    let base = &server.base_url;
    let login = post_form(&http, &format!("{base}/login"), &format!("token={TOKEN}"));
    let session = cookie_value(&login).unwrap();
    let page = || {
        get_page(&http, &session, &format!("{base}/compare"))
            .into_string()
            .unwrap()
    };
    let pending = page();
    assert!(
        pending.contains("Unresolved disagreements")
            && pending.contains("from_height=6&amp;height=6")
    );
    let disputes = || {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--chain-disputes-json")
            .arg(repo.db_path())
            .arg(&b)
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let stored = disputes();
    assert_eq!(stored[0]["first_evidence"]["height"], 6);
    assert_eq!(stored[0]["through"], 6);
    repo.save_hermes_agent(&neo_nexus::agents::HermesAgentAssociation::enrolled(&a))
        .unwrap();
    let token = repo
        .create_api_token("reviewer", vec![TokenPermission::AdminAll], None)
        .unwrap()
        .1;
    let (status, reply) = mcp_call(
        &http,
        base,
        &a,
        &token,
        r#"{"jsonrpc":"2.0","id":35,"method":"tools/call","params":{"name":"list_chain_disputes"}}"#,
    );
    assert_eq!(status, 200);
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["disputes"], stored);
    let switch = || {
        std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--switch-read-route-json")
            .arg(repo.db_path())
            .args(["checked", &b, &a])
            .output()
            .unwrap()
            .status
            .success()
    };
    assert!(!switch());
    left.lock().unwrap().tip = 100;
    right.lock().unwrap().tip = 100;
    let engine = start();
    assert!(wait_until(Duration::from_secs(12), || alarm(
        "历史分歧仍未确认恢复"
    )));
    drop(engine);
    assert!(!switch());
    let summary = chat.ask("核验进度");
    assert!(
        summary.contains("待补验 26")
            && summary.contains("核验区间 11 36")
            && summary.contains("共同高度 100")
    );
    assert!(page().contains("Inspect 11–36"));
    let progress = || {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--audit-progress-json")
            .arg(repo.db_path())
            .arg(&b)
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let saved = progress();
    assert_eq!(saved[0]["remaining"], 26);
    let (status, reply) = mcp_call(
        &http,
        base,
        &a,
        &token,
        r#"{"jsonrpc":"2.0","id":36,"method":"tools/call","params":{"name":"get_audit_progress"}}"#,
    );
    assert_eq!(status, 200);
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["structuredContent"]["pairs"], saved);
    assert!(chat.ask("核验区间 11 36 second").contains("一致 26"));
    assert_eq!(progress(), saved, "manual checks must not clear the queue");
    right.lock().unwrap().bad_root = Some(24);
    let engine = start();
    assert!(wait_until(Duration::from_secs(12), || alarm(
        "状态根分歧 [24]"
    )));
    drop(engine);
    assert_eq!(progress()[0]["remaining"], 0);
    assert_eq!(progress()[0]["last_retried"], 26);
    assert_eq!(disputes()[0]["height"], 24);
    assert_eq!(disputes()[0]["first_evidence"]["height"], 24);
    assert!(!switch());
    right.lock().unwrap().bad_root = None;
    let _engine = start();
    assert!(wait_until(Duration::from_secs(12), || chat
        .ask("分歧记录")
        .contains("没有待复核")));
    assert_eq!(disputes(), json!([]));
    assert!(!page().contains("Unresolved disagreements"));
    assert!(switch());
}

#[test]
fn operator_pass_checks_pair_once_while_monitoring_is_disabled() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    repo.save_rpc_health_monitor_policy(neo_nexus::rpc_health::RpcHealthMonitorPolicy {
        enabled: false,
        interval_seconds: 30,
    })
    .unwrap();
    let (a, left) = replica(&server, &repo, "primary", 27211);
    let (b, right) = replica(&server, &repo, "second", 27212);
    let chat = super::assistant::Chat::new(&server, &a);
    let command = |flag: &str| {
        let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"));
        cmd.arg(flag).arg(repo.db_path()).arg(&b);
        if flag == "--run-audit-json" {
            cmd.arg(&a);
        }
        let result = cmd.output().unwrap();
        (
            result.status.code(),
            serde_json::from_slice::<Value>(&result.stdout).unwrap(),
        )
    };
    let progress = || command("--audit-progress-json").1;
    let plan = chat.propose("立即补验 second");
    assert_eq!(progress(), json!([]));
    assert!(chat.confirm(&plan).contains("本轮覆盖的区块一致"));
    assert_eq!(progress()[0]["last_height"], 10);
    assert!(chat.confirm(&plan).contains("操作已失效"));
    let events = || {
        repo.list_recent_events(30)
            .unwrap()
            .into_iter()
            .filter(|e| {
                e.kind == neo_nexus::events::EventKind::ChainComparisonChanged
                    && e.message.starts_with("Operator audit")
            })
            .count()
    };
    assert_eq!(events(), 2, "only one journal entry per endpoint");
    left.lock().unwrap().tip = 90;
    right.lock().unwrap().tip = 90;
    right.lock().unwrap().bad_root = Some(19);
    right.lock().unwrap().wrong_event = true;
    let (status, report) = command("--run-audit-json");
    assert_eq!(status, Some(1));
    assert_eq!(report["verified"], false);
    assert_eq!(report["skipped"], 16);
    let attempt = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
        .arg("--switch-read-route-json")
        .arg(repo.db_path())
        .args(["primary", &a, &b])
        .output()
        .unwrap();
    assert!(!attempt.status.success());
    assert!(String::from_utf8_lossy(&attempt.stderr).contains("Historical evidence is incomplete"));
    let text = chat.ask("audit progress");
    assert!(text.contains("RPC 监控已关闭") && text.contains("待补验 16"));
    let plan = chat.propose("run audit second");
    repo.update_node_status(&b, NodeStatus::Stopped, None)
        .unwrap();
    assert!(chat.confirm(&plan).contains("独立运行且已启用 RPC"));
    assert_eq!(events(), 4);
    assert_eq!(progress()[0]["remaining"], 16);
    repo.update_node_status(&b, NodeStatus::Running, None)
        .unwrap();
    let result = chat.confirm(&chat.propose("立即补验 second"));
    assert!(result.contains("状态根分歧 [19]") && result.contains("本轮未通过"));
    assert_eq!(progress()[0]["disputed"]["from"], 19);
    assert_eq!(progress()[0]["remaining"], 0);
    let diagnosis = chat.ask("诊断");
    assert!(diagnosis.contains("1 组有分歧") && diagnosis.contains("优先检查"));
    assert!(
        diagnosis.contains("定位执行分歧 19 0") && diagnosis.contains("notifications[0].state")
    );
    assert!(!diagnosis.contains("hidden-"));
    assert_eq!(progress()[0]["execution_review"]["difference_at"], 0);
    right.lock().unwrap().bad_root = None;
    assert_eq!(command("--run-audit-json").0, Some(1));
    assert!(chat.ask("分歧记录").contains("notifications[0].state"));
    assert!(repo
        .list_recent_events(40)
        .unwrap()
        .iter()
        .all(|e| !e.message.contains("hidden-")));
    right.lock().unwrap().wrong_event = false;
    assert_eq!(command("--run-audit-json").0, Some(0));
    assert!(progress()[0]["execution_review"].is_null());
    assert!(progress()[0]["disputed"].is_null());
    assert!(!repo.load_rpc_health_monitor_policy().unwrap().enabled);
}

#[test]
fn long_range_routing_never_serves_or_switches_across_an_unchecked_gap() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let (a, data_a) = replica(&server, &repo, "node-a", 27011);
    let (b, data_b) = replica(&server, &repo, "node-b", 27012);
    let run = |flag: &str, args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg(flag)
            .arg(repo.db_path())
            .args(args)
            .output()
            .unwrap()
    };
    let routes =
        || serde_json::from_slice::<Value>(&run("--read-routes-json", &[]).stdout).unwrap();
    assert!(run("--switch-read-route-json", &["r", &a, &b])
        .status
        .success());
    data_a.lock().unwrap().tip = 80;
    data_b.lock().unwrap().tip = 80;
    let advance = || run("--switch-read-route-json", &["r", &b, &a]);
    assert!(!advance().status.success());
    assert_eq!(routes()[0]["height"], 74);
    assert_eq!(routes()[0]["node_id"], b);
    data_a.lock().unwrap().bad_root = Some(76);
    assert!(!advance().status.success());
    assert_eq!(routes()[0]["height"], 74);
    assert_eq!(routes()[0]["node_id"], b);
    data_a.lock().unwrap().bad_root = None;
    assert!(advance().status.success());
    assert_eq!(routes()[0]["node_id"], a);
    assert_eq!(routes()[0]["height"], 80);
}
