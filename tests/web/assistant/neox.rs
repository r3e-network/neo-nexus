use super::*;
use axum::routing::get;
use k256::ecdsa::SigningKey;
use neo_nexus::signing::{
    ConfiguredSignerBackend, ServiceSignerBackend, SignerBackendKind, SignerBackendProfile,
    SignerRegistry,
};
use sha3::{Digest, Keccak256};

const KEY: &str = "key-8f14e45fceea167a5a36dedd4bea2543";
const UNSIGNED: &str = "02e283ba93040101028252089422222222222222222222222222222222222222223c80c0";
const FEE: &str = "0.000000000000042";
const SIGNER: &str = "test-only-signing-caller-12345678901234567890";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
fn key() -> SigningKey {
    SigningKey::from_slice(&[7u8; 32]).unwrap()
}
fn address() -> String {
    let point = key().verifying_key().to_sec1_point(false);
    format!(
        "0x{}",
        hex(&Keccak256::digest(&point.as_bytes()[1..])[12..])
    )
}
fn digest(bytes: &[u8]) -> String {
    format!("0x{}", hex(&Keccak256::digest(bytes)))
}

#[derive(Default)]
struct Observations {
    signatures: AtomicU64,
    sends: AtomicU64,
    nonce_delta: AtomicU64,
    peer_delta: AtomicU64,
    advanced: AtomicU64,
    malformed: AtomicU64,
    reorg: AtomicU64,
    low_balance: AtomicU64,
    syncing: AtomicU64,
}

fn sign_fixture(mode: u64) -> Value {
    let mut raw = unhex(UNSIGNED);
    if mode == 1 {
        raw[31] ^= 1;
    }
    let signer = if mode == 2 {
        SigningKey::from_slice(&[8u8; 32]).unwrap()
    } else {
        key()
    };
    let (signature, recovery) = signer.sign_prehash_recoverable(&Keccak256::digest(&raw));
    let list = rlp::Rlp::new(&raw[1..]);
    let mut signed = rlp::RlpStream::new_list(12);
    for i in 0..9 {
        signed.append_raw(list.at(i).unwrap().as_raw(), 1);
    }
    signed.append(&recovery.to_byte());
    for field in signature.to_bytes().chunks(32) {
        signed.append(&&field[field.iter().position(|b| *b != 0).unwrap()..]);
    }
    let mut raw = vec![2];
    raw.extend_from_slice(&signed.out());
    let hash = if mode == 3 { digest(&[]) } else { digest(&raw) };
    let transaction = format!("0x{}", hex(&raw));
    json!({"allowed":true,"key_id":KEY,"address":address(),"script_hash":"","chain_family":"neox",
        "digest":hash,"signed_transaction":transaction,"signature_hex":transaction})
}

fn serve_app(runtime: &tokio::runtime::Runtime, app: Router) -> u16 {
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, app).await.unwrap() });
        port
    })
}

fn custody(runtime: &tokio::runtime::Runtime, state: Arc<Observations>) -> Custody {
    let app=Router::new().route(&format!("/keys/{KEY}"),get(|headers:axum::http::HeaderMap|async move{
        assert_eq!(headers["authorization"],format!("Bearer {SIGNER}"));
        Json(json!({"allowed":true,"key_id":KEY,"label":"fixture","network":"testnet","chain_family":"neox",
            "chain_id":12227332,"public_key":hex(key().verifying_key().to_sec1_point(true).as_bytes()),
            "script_hash":"","address":address(),"verification_script":"","signing_enabled":true}))
    })).route("/sign/transaction",post(move|headers:axum::http::HeaderMap,Json(req):Json<Value>|{
        let state=state.clone();
        async move{
            assert_eq!(headers["authorization"],format!("Bearer {SIGNER}"));
            assert_eq!(req["chain_family"],"neox");
            assert_eq!(req["chain_id"],12227332);
            assert_eq!(req["key_id"],KEY);
            assert_eq!(req["unsigned_hex"],UNSIGNED);
            assert_eq!(req["request_id"].as_str().unwrap().len(),64);
            state.signatures.fetch_add(1,Ordering::SeqCst);
            Json(sign_fixture(state.malformed.load(Ordering::SeqCst)))
        }
    }));
    let port = serve_app(runtime, Router::new().nest("/signer/api/v1", app));
    let client = |token: &str| {
        SignerClient::new(
            SignerConfig::new_insecure_loopback_for_test(
                &format!("http://127.0.0.1:{port}"),
                Some(token.to_string()),
                Duration::from_secs(5),
            )
            .unwrap(),
        )
    };
    let backend = ConfiguredSignerBackend::NeoOsService {
        profile: SignerBackendProfile::new(
            "test-service",
            "Fixture",
            SignerBackendKind::NeoOsService,
        )
        .unwrap(),
        service: ServiceSignerBackend::new(
            client("test-only-admin-123456789012345678901234567890"),
            Some(client(SIGNER)),
        ),
        node_signer: None,
    };
    Custody::from_registry(
        SignerRegistry::new([backend], Some("test-service".into()), None).unwrap(),
    )
}

fn rpc(state: Arc<Observations>, peer: bool) -> Router {
    Router::new().route("/",post(move|Json(req):Json<Value>|{
        let state=state.clone();
        async move{
            let seq=Ordering::SeqCst;
            let params=&req["params"];
            let result=match req["method"].as_str().unwrap(){
                "eth_chainId"=>json!("0xba9304"),
                "eth_syncing"=>json!(state.syncing.load(seq)!=0),
                "eth_blockNumber"=>json!(format!("0x{:x}",5+state.advanced.load(seq))),
                "eth_getBlockByNumber"=>{
                    let h=if params[0]=="0x0" {1}else{2+state.reorg.load(seq)};
                    let root=3+if peer{state.peer_delta.load(seq)+u64::from(params[0]=="0x6")}else{0};
                    json!({"number":params[0],"hash":if h==1 {neo_nexus::config::neox_genesis_hash(Network::Testnet).unwrap().to_owned()}else{format!("0x{h:064x}")},"stateRoot":format!("0x{root:064x}"),
                        "baseFeePerGas":"0x1","gasLimit":"0xf4240"})
                }
                "eth_getBalance"=>if state.low_balance.load(seq)>0 {json!("0x1")}else{json!("0xde0b6b3a7640000")},
                "eth_getTransactionCount"=>{assert_eq!(params[1],"pending");json!(format!("0x{:x}",1+state.nonce_delta.load(seq)))}
                "eth_maxPriorityFeePerGas"=>json!("0x1"),
                "eth_gasPrice"=>json!("0x2"),
                "eth_getCode"=>json!("0x"),
                "eth_estimateGas"|"eth_call"=>{
                    assert_eq!(params[0]["value"],"0x3c");
                    assert_eq!(params[1],format!("0x{:x}",5+state.advanced.load(seq)));
                    if req["method"]=="eth_call" {json!("0x")}else{json!("0x5208")}
                }
                "eth_sendRawTransaction"=>{
                    assert!(!peer);
                    let raw=unhex(&params[0].as_str().unwrap()[2..]);
                    if state.sends.fetch_add(1,seq)==0 {json!(digest(&raw))}else{json!(digest(&[]))}
                }
                _=>Value::Null,
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
        }
    }))
}

#[test]
fn reviewed_neox_transfer_checks_signature_fee_nonce_and_proof_before_submission() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let state = Arc::new(Observations::default());
    let server = spawn_server_custody(custody(&runtime, state.clone()));
    let repo = Repository::open(&server.db_path).unwrap();
    let create = |peer: bool| {
        let kind = if peer {
            NodeType::NeoXReth
        } else {
            NodeType::NeoXGeth
        };
        repo.create_node(NewNode {
            name: kind.to_string(),
            node_type: kind,
            network: Network::Testnet,
            binary_path: "fixture".into(),
            args: vec![],
            runtime_version: "1".into(),
            storage_engine: kind.default_storage_engine(),
            rpc_port: serve_app(&runtime, rpc(state.clone(), peer)),
            p2p_port: 30301 + u16::from(peer),
            ws_port: None,
        })
        .unwrap()
        .id
    };
    let id = create(false);
    let witness = create(true);
    let chat = Chat::new(&server, &id);
    let binding = chat.propose(&format!("绑定签名器 test-service {KEY}"));
    chat.confirm(&binding);
    assert_eq!(repo.load_node_signer_key(&id).unwrap().unwrap().key_id, KEY);
    for node in [&id, &witness] {
        repo.update_node_status(node, NodeStatus::Running, None)
            .unwrap();
    }
    let preview = |delivery: &str| {
        let page = chat.ask("转账");
        assert!(page.contains("Neo X 原生 GAS") && !page.contains("<option>NEO</option>"));
        let body=format!("node={id}&nonce={}&recipient=0x{}&asset=GAS&amount=0.000000000000000060&delivery={delivery}&witness={witness}",
            hidden(&page,"nonce"),"22".repeat(20));
        assert_eq!(
            post_form_as(
                &chat.http,
                &chat.session,
                &format!("{}/preview", chat.url),
                &body
            )
            .status(),
            303
        );
        chat.page()
    };
    let sign =
        |page: &str, fee: &str, confirm: &str| {
            post_form_as(
                &chat.http,
                &chat.session,
                &format!("{}/sign", chat.url),
                &format!(
            "node={id}&nonce={}&approval={}&fee={fee}&token={TOKEN}&broadcast_txid={confirm}",
            hidden(page,"nonce"),hidden(page,"approval")),
            )
        };
    let seq = Ordering::SeqCst;
    let digest = digest(&unhex(UNSIGNED));
    let review = preview("submit");
    assert!(
        review.contains(&format!("签名摘要 {digest}"))
            && review.contains("状态根")
            && review.contains(FEE),
        "{}",
        review
            .split("assistant-answer\">")
            .last()
            .unwrap()
            .split("</pre>")
            .next()
            .unwrap()
    );
    let wrong = sign(&review, FEE, "wrong");
    assert_eq!(wrong.status(), 409);
    let refusal = wrong.into_string().unwrap_or_default();
    assert!(
        refusal.contains("签名未完成") && refusal.contains("签名摘要不匹配"),
        "{refusal}"
    );
    assert!(
        refusal.contains("本次确认仍然有效") && !refusal.contains("本次确认已失效"),
        "a mistyped signing digest must not spend the confirmation: {refusal}"
    );
    let kept = chat.page();
    assert_eq!(hidden(&kept, "nonce"), hidden(&review, "nonce"));
    assert_eq!(hidden(&kept, "approval"), hidden(&review, "approval"));
    assert_eq!(sign(&preview("download"), "0.1", "").status(), 409);
    for change in [&state.peer_delta, &state.reorg, &state.nonce_delta] {
        let page = preview("submit");
        change.store(1, seq);
        assert_eq!(sign(&page, FEE, &digest).status(), 409);
        change.store(0, seq);
    }
    // Both historical and current endpoints agree. The intervening block
    // differs and must prevent even a call to the signing service.
    let page = preview("submit");
    state.advanced.store(2, seq);
    assert_eq!(sign(&page, FEE, &digest).status(), 409);
    assert!(repo
        .list_recent_events(40)
        .unwrap()
        .iter()
        .any(|event| event.message.contains("intermediate block 6")));
    state.advanced.store(0, seq);
    state.syncing.store(1, seq);
    assert!(preview("download").contains("节点尚未完成同步"));
    state.syncing.store(0, seq);
    state.low_balance.store(1, seq);
    assert!(preview("download").contains("可用余额不足"));
    state.low_balance.store(0, seq);
    assert_eq!(state.signatures.load(seq), 0);
    for mode in 1..=3 {
        state.malformed.store(mode, seq);
        assert_eq!(sign(&preview("submit"), FEE, &digest).status(), 409);
    }
    assert_eq!(state.signatures.load(seq), 3);
    state.malformed.store(0, seq);
    let page = preview("download");
    let response = sign(&page, FEE, "");
    assert_eq!(response.status(), 200);
    assert!(response
        .header("content-disposition")
        .unwrap()
        .contains("neo-x-signed.json"));
    let report = json_body(response);
    assert_eq!(report["amount_wei"], "60");
    assert_eq!(report["maximum_fee_wei"], "42000");
    assert_eq!(
        report["signed_transaction"],
        sign_fixture(0)["signed_transaction"]
    );
    assert_eq!(report["broadcast"], false);
    assert_eq!(state.sends.load(seq), 0);
    let raw = report["signed_transaction"].as_str().unwrap();
    for outcome in ["节点已返回匹配的交易哈希", "提交结果未知"] {
        let page = preview("submit");
        assert_eq!(sign(&page, FEE, &digest).status(), 303);
        assert_eq!(sign(&page, FEE, &digest).status(), 409);
        let page = chat.page();
        assert!(page.contains(outcome) && page.contains(report["txid"].as_str().unwrap()));
        assert!(!page.contains(raw) && !page.contains(SIGNER));
    }
    assert_eq!(state.sends.load(seq), 2);
    assert!(repo
        .list_recent_events(40)
        .unwrap()
        .iter()
        .all(|e| !e.message.contains(raw)));
}

#[path = "../../unit/core/neox_headers.rs"]
mod headers;

#[test]
fn chat_and_cli_verify_public_neox_blocks_without_custody() {
    use headers::*;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let app = Router::new().route(
        "/",
        post(|Json(req): Json<Value>| async move {
            let result = match req["method"].as_str() {
                Some("eth_chainId") => json!("0xba93"),
                Some("eth_blockNumber") => json!("0x6d0a25"),
                Some("eth_getBlockByNumber") => match req["params"][0].as_str() {
                    Some("0x0") => block(MAIN_GENESIS),
                    Some("0x1") => block(MAIN_ONE),
                    Some("0x6d0a24") => block(MAIN_PARENT),
                    Some("0x6d0a25") => block(MAIN_CHILD),
                    _ => Value::Null,
                },
                _ => Value::Null,
            };
            Json(json!({"jsonrpc":"2.0","result":result,"id":req["id"]}))
        }),
    );
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let kind = NodeType::NeoXReth;
    let node = repo
        .create_node(NewNode {
            name: "observer".into(),
            node_type: kind,
            network: Network::Mainnet,
            binary_path: "fixture".into(),
            args: vec![],
            runtime_version: "1".into(),
            storage_engine: kind.default_storage_engine(),
            rpc_port: serve_app(&runtime, app),
            p2p_port: 30585,
            ws_port: None,
        })
        .unwrap();
    repo.update_node_status(&node.id, NodeStatus::Running, None)
        .unwrap();
    let chat = Chat::new(&server, &node.id);
    let first = chat.ask("共识签名 1 1");
    assert!(first.contains("Neo X dBFT") && first.contains("ECDSA 收录 5/7"));
    let latest = chat.ask("dbft seals 1");
    assert!(latest.contains("BLS 门限签名通过") && latest.contains("间隔 5000 ms"));
    let result = std::process::Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
        .arg("--consensus-witnesses-json")
        .arg(repo.db_path())
        .arg(&node.id)
        .arg("1")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["network_id"], 47763);
    assert_eq!(report["blocks"][0]["hash"], block(MAIN_CHILD)["hash"]);
    assert_eq!(report["blocks"][0]["seal"]["scheme"], "bls_threshold");
    assert_eq!(report["blocks"][0]["included"], json!([]));
}

#[test]
#[ignore = "requires NEONEXUS_TEST_NEOX_RS, starts three isolated neox-rs nodes"]
fn live_neox_dual_network_chat() {
    #[cfg(windows)]
    neo_nexus::supervisor::configure_console_shutdown(PathBuf::from(env!(
        "CARGO_BIN_EXE_neo-nexus"
    )));
    use neo_nexus::runtime::{RuntimeInstallation, RuntimePlatform};
    let binary_path = PathBuf::from(std::env::var_os("NEONEXUS_TEST_NEOX_RS").unwrap())
        .canonicalize()
        .unwrap();
    let (sha256, bytes) = neo_nexus::snapshots::sha256_file(&binary_path).unwrap();
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    repo.upsert_runtime_installation(&RuntimeInstallation {
        package_id: "test-reth".into(),
        label: "neox-rs".into(),
        node_type: NodeType::NeoXReth,
        version: "2.8.1-dev".into(),
        platform: RuntimePlatform::current(),
        binary_path,
        bytes,
        sha256,
        signature_verified: false,
        signer_public_key: None,
        installed_at_unix: 1,
    })
    .unwrap();
    let mut chat = Chat::new(&server, "");
    chat.http = AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(90))
        .build();
    let last = |page: String| {
        page.split("assistant-answer\">")
            .last()
            .unwrap()
            .split("</pre>")
            .next()
            .unwrap()
            .chars()
            .take(1300)
            .collect::<String>()
    };
    let mut ids = Vec::new();
    for (name, network) in [
        ("x-mainnet", "mainnet"),
        ("x-testnet", "testnet"),
        ("x-replica", "testnet"),
    ] {
        let create = chat.propose(&format!("创建节点 {name} neox-rs {network} test-reth"));
        eprintln!("{}", last(chat.confirm(&create)));
        let node = repo.node_by_name_or_id(name).unwrap();
        let args = vec![
            "--disable-discovery",
            "--trusted-only",
            "--addr",
            "127.0.0.1",
            "--log.file.directory",
            "logs",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        repo.update_node(
            &node.id,
            NewNode {
                name: node.name,
                node_type: node.node_type,
                network: node.network,
                binary_path: node.binary_path,
                args,
                runtime_version: node.runtime_version,
                storage_engine: node.storage_engine,
                rpc_port: node.rpc_port,
                p2p_port: node.p2p_port,
                ws_port: node.ws_port,
            },
        )
        .unwrap();
        ids.push(node.id);
    }
    let mut valid = true;
    repo.save_rpc_health_monitor_policy(neo_nexus::rpc_health::RpcHealthMonitorPolicy {
        enabled: true,
        interval_seconds: 10,
    })
    .unwrap();
    let _engine = neo_nexus::supervision::Engine::start(server.state.engine_state()).unwrap();
    for id in &ids {
        chat.id = id.clone();
        let start = chat.propose("启动");
        eprintln!("{}", last(chat.confirm(&start)));
    }
    for (id, chain) in ids.iter().zip(["47763", "12227332", "12227332"]) {
        chat.id = id.clone();
        let ready = repo.node_by_name_or_id(id).unwrap().status.is_running()
            && wait_until(Duration::from_secs(18), || {
                last(chat.ask("区块高度")).contains("最新区块高度")
            });
        let seals = last(chat.ask("共识签名 8"));
        eprintln!("{seals}");
        valid &= seals.contains("只有创世块") && !seals.contains("无法完成请求");
        let balance = last(chat.ask("余额 0x2222222222222222222222222222222222222222"));
        eprintln!("{balance}");
        if !ready || !balance.contains(&format!("网络 ID {chain}")) || !balance.contains(" wei") {
            valid = false;
            eprintln!("{}", last(chat.ask("日志 15")));
        }
    }
    if valid {
        chat.id = ids[1].clone();
        valid &= wait_until(Duration::from_secs(48), || {
            last(chat.ask("签名巡检")).contains("只有创世块")
        });
        let diagnostic = last(chat.ask("共识状态"));
        eprintln!("{diagnostic}");
        valid &= diagnostic.contains("Neo X 签名巡检");
        let refused = last(chat.ask("立即补验 x-mainnet"));
        valid &= refused.contains("同一网络");
        let proposal = chat.propose("立即补验 x-replica");
        let sample = last(chat.confirm(&proposal));
        let progress = last(chat.ask("核验进度"));
        eprintln!("{sample}\n{progress}");
        valid &= sample.contains("本轮覆盖的区块一致")
            && progress.contains("网络 12227332")
            && progress.contains("待补验 0")
            && progress.contains("共同高度 0");
    }
    for id in &ids {
        chat.id = id.clone();
        if repo.node_by_name_or_id(id).unwrap().status.is_running() {
            let stop = chat.propose("停止");
            let outcome = last(chat.confirm(&stop));
            eprintln!("{outcome}");
            valid &= !outcome.contains("forced");
            let path = neo_nexus::supervisor::log_path_for(
                server._home.path().join("logs"),
                &repo.node_by_name_or_id(id).unwrap(),
            );
            let log = std::fs::read_to_string(path).unwrap_or_default();
            let footer = log
                .rsplit_once("== NeoNexus stop ")
                .map(|(_, footer)| footer)
                .unwrap_or_default();
            eprintln!("{footer}");
            valid &= footer.contains("stop-mode: graceful")
                && footer.lines().any(|line| line == "exit-code: 0");
            if id == &ids[0] {
                chat.id = ids[1].clone();
                valid &= last(chat.ask("区块高度")).contains("最新区块高度");
            }
        }
    }
    assert!(repo
        .list_nodes()
        .unwrap()
        .iter()
        .all(|n| n.status.is_stopped()));
    assert!(valid);
}
