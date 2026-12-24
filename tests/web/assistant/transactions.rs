use super::*;
#[path = "neo_rs.rs"]
mod neo_rs;
#[path = "neox.rs"]
mod neox;
use axum::{routing::post, Json, Router};
use neo_nexus::signing::{LocalWalletConfig, LocalWalletSigner, SignerKeyRef};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};

fn hidden<'a>(page: &'a str, name: &str) -> &'a str {
    page.split_once(&format!("name=\"{name}\" value=\""))
        .expect("form field")
        .1
        .split('"')
        .next()
        .unwrap()
}

fn fixture(path: &Path) -> (Custody, SignerKeyRef) {
    let wallet_path = path.join("wallet.json");
    let password_file = path.join("test.password");
    std::fs::write(
        &wallet_path,
        json!({
            "name":"demo","version":"1.0","extra":null,
            "scrypt":{"n":16384,"r":8,"p":8},
            "accounts":[{"address":"NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v","isDefault":true,"label":"test","lock":false,"extra":null,
                "key":"6PYRs1PSxgTKGgoYnCfpMkb93WDTjmPgsneJgRWDxQL8D1RWjS6mAoMUxd",
                "contract":{"parameters":[{"name":"signature","type":"Signature"}],"deployed":false,"script":"DCEDHhhTL9R1TALzBB2cdc6zO4P/2BrHzk/ogsyxyYvFiW5BVuezJw=="}}]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(&password_file, "correct horse battery staple\n").unwrap();
    crate::wallet_fixture::protect_password(&password_file);
    let wallet = LocalWalletSigner::open(LocalWalletConfig {
        wallet_path,
        password_file,
        account: None,
        network: "private".into(),
        network_magic: 1230000,
        allow_transaction: true,
        allow_consensus: false,
        allow_raw: false,
    })
    .unwrap();
    let key = SignerKeyRef::new("local-wallet", wallet.key_info().key_id).unwrap();
    (Custody::local_wallet(wallet).unwrap(), key)
}

#[test]
fn sign_only_the_reviewed_native_call_and_keep_the_download_out_of_chat() {
    let temp = tempfile::tempdir().unwrap();
    let (custody, key) = fixture(temp.path());
    let server = spawn_server_custody(custody);
    let repo = Repository::open(&server.db_path).unwrap();
    let price = Arc::new(AtomicU64::new(900000));
    let rpc_price = price.clone();
    let sends = Arc::new(AtomicU64::new(0));
    let rpc_sends = sends.clone();
    let genesis = Arc::new(AtomicU64::new(1));
    let rpc_genesis = genesis.clone();
    let app = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let minimum = rpc_price.load(Ordering::SeqCst);
            let sent = rpc_sends.clone();
            let genesis = rpc_genesis.load(Ordering::SeqCst);
            async move {
                let result = match req["method"].as_str().unwrap() {
                    "getversion" => {
                        json!({"protocol":{"network":1230000, "maxvaliduntilblockincrement":12}})
                    }
                    "getblockcount" => json!(10),
                    "getblockhash" => json!(format!("0x{genesis:064x}")),
                    "getstateroot" => json!({"index":req["params"][0],"roothash":format!("0x{:064x}",2)}),
                    "sendrawtransaction" => {
                        use base64::{engine::general_purpose::STANDARD, Engine as _};
                        use sha2::{Digest, Sha256};
                        let bytes=STANDARD.decode(req["params"][0].as_str().unwrap()).unwrap();
                        let hash=Sha256::digest(&bytes[..bytes.len()-109]).iter().rev().map(|b|format!("{b:02x}")).collect::<String>();
                        let count = sent.fetch_add(1,Ordering::SeqCst);
                        if count == 0 {json!({"hash":format!("0x{hash}")})}
                        else {json!({"hash":"wrong-ack"})}
                    }
                    "getrawtransaction" => json!({"hash":req["params"][0],"confirmations":3,"blockhash":format!("0x{:064x}",123)}),
                    "getapplicationlog" => json!({"txid":req["params"][0],"executions":[{"trigger":"Application","vmstate":"FAULT"}]}),
                    "invokefunction" if req["params"][1] == "balanceOf" => {
                        let amount = match req["params"][0].as_str().unwrap() {
                            "0xef4073a0f2b305a38ec4050e4d3d28bc40ea63f5" => "17",
                            "0xd2a4cff31913016155e38e474a2c06d08be276cf" => "128",
                            _ => "0",
                        };
                        json!({"state":"HALT","stack":[{"type":"Integer","value":amount}]})
                    }
                    "invokescript" => json!({"state":"HALT","gasconsumed":"12000"}),
                    "calculatenetworkfee" => json!({"networkfee":minimum.to_string()}),
                    _ => Value::Null,
                };
                Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
            }
        }),
    );
    let rpc_port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, app).await.unwrap() });
        port
    });
    let id = repo
        .create_node(NewNode {
            name: "voter".into(),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: "neo-go".into(),
            args: vec![],
            runtime_version: "0.122".into(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port,
            p2p_port: 30331,
            ws_port: None,
        })
        .unwrap()
        .id;
    let chat = Chat::new(&server, &id);
    let rejected = chat.ask(&format!("诊断 {TOKEN}"));
    assert!(rejected.contains("敏感信息") && !rejected.contains(TOKEN));
    assert!(chat.ask("签名器").contains("local-wallet"));
    let nonce = chat.propose("绑定签名器 local-wallet");
    assert!(repo.load_node_signer_key(&id).unwrap().is_none());
    chat.confirm(&nonce);
    assert_eq!(repo.load_node_signer_key(&id).unwrap(), Some(key));
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    assert!(chat
        .ask("余额 NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v")
        .contains("17 NEO · 0.00000128 GAS"));
    let hash = format!("0x{:064x}", 42);
    assert!(chat.ask(&format!("交易回执 {hash}")).contains("敏感信息"));
    let ticket = chat.receipt_ticket();
    assert!(chat
        .submit(&format!("lookup={hash}&lookup_ticket={ticket}"))
        .contains("已确认 3 次 · 执行失败"));
    let other = Chat::new(&server, &id);
    let review = |action: &str, fields: &str| {
        let page = chat.ask(action);
        assert!(page.contains("/assistant/preview"));
        let body = format!("node={id}&nonce={}&{fields}", hidden(&page, "nonce"));
        let url = format!("{}/preview", chat.url);
        assert_eq!(
            post_form_as(&chat.http, &other.session, &url, &body).status(),
            409
        );
        assert_eq!(
            post_form_as(&chat.http, &chat.session, &url, &body).status(),
            303
        );
        // A successful preview rotates the nonce, so repeating the old body is
        // refused. A failed preview keeps the blank form and its nonce, so the
        // repeat fails again instead of reporting an expired request.
        let repeat = post_form_as(&chat.http, &chat.session, &url, &body);
        if chat.page().contains("name=\"approval\"") {
            assert_eq!(repeat.status(), 409);
        } else {
            assert_eq!(repeat.status(), 303);
        }
        chat.page()
    };
    let sign = |chat: &Chat, page: &str, fee: &str, token: &str| {
        post_form_as(
            &chat.http,
            &chat.session,
            &format!("{}/sign", chat.url),
            &format!(
                "node={id}&nonce={}&approval={}&fee={fee}&token={token}",
                hidden(page, "nonce"),
                hidden(page, "approval")
            ),
        )
    };
    let transfer = "recipient=NepwUjd9GhqgNkrfXaxj9mmsFhFzGoFuWM&asset=GAS&amount=0.00000128";
    let page = chat.ask("转账");
    let bad = post_form_as(
        &chat.http,
        &chat.session,
        &format!("{}/preview", chat.url),
        &format!(
            "node={id}&nonce={}&recipient=NepwUjd9GhqgNkrfXaxj9mmsFhFzGoFuWM&asset=GAS&amount=nope",
            hidden(&page, "nonce")
        ),
    );
    assert_eq!(bad.status(), 303);
    let kept = chat.page();
    assert!(
        kept.contains("预演失败") && kept.contains("表单已保留"),
        "a mistyped preview field must keep the blank form so the operator can fix it: {kept}"
    );
    assert_eq!(hidden(&kept, "nonce"), hidden(&page, "nonce"));
    let retried = post_form_as(
        &chat.http,
        &chat.session,
        &format!("{}/preview", chat.url),
        &format!("node={id}&nonce={}&{transfer}", hidden(&kept, "nonce")),
    );
    assert_eq!(retried.status(), 303);
    assert!(chat.page().contains("name=\"approval\""));
    let preview = review("转账", transfer);
    assert!(preview.contains("转账 0.00000128 GAS"));
    assert!(preview.contains("手续费合计 0.00912 GAS"));
    assert!(preview.contains("有效至区块 21"));
    assert_eq!(sign(&other, &preview, "0.00912", TOKEN).status(), 409);
    assert_eq!(sign(&chat, &preview, "0.00912", "bad-token").status(), 409);
    // A mistyped token must not cost the reviewed plan: the same single-use
    // confirmation is still offered to the operator who can sign.
    let kept = chat.page();
    assert_eq!(hidden(&kept, "nonce"), hidden(&preview, "nonce"));
    assert_eq!(hidden(&kept, "approval"), hidden(&preview, "approval"));
    let vote = review(
        "投票",
        "candidate=031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e",
    );
    assert!(vote.contains("投票给候选人"));
    let wrong_fee = sign(&chat, &vote, "0.012", TOKEN);
    assert_eq!(wrong_fee.status(), 409);
    let refusal = wrong_fee.into_string().unwrap_or_default();
    assert!(
        refusal.contains("签名未完成") && refusal.contains("手续费不匹配"),
        "the refusal page must state why signing failed: {refusal}"
    );
    assert!(
        refusal.contains("本次确认仍然有效") && !refusal.contains("本次确认已失效"),
        "the page must not call a kept confirmation spent: {refusal}"
    );
    // A mistyped fee must not cost the reviewed plan: the same single-use
    // confirmation is still offered to the operator who corrects it.
    let kept = chat.page();
    assert_eq!(hidden(&kept, "nonce"), hidden(&vote, "nonce"));
    assert_eq!(hidden(&kept, "approval"), hidden(&vote, "approval"));
    let own_key = "candidate=031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";
    let register = review("注册候选人", own_key);
    assert!(register.contains("注册候选人") && register.contains("注册价格"));
    let unregister = review("注销候选人", own_key);
    assert!(unregister.contains("注销候选人") && unregister.contains("已有票数清零"));
    let unvote = review("撤票", "");
    price.store(1000000, Ordering::SeqCst);
    assert_eq!(sign(&chat, &unvote, "0.00912", TOKEN).status(), 409);
    assert!(repo
        .list_recent_events(20)
        .unwrap()
        .iter()
        .all(|e| !e.message.contains("signing allowed")));
    price.store(900000, Ordering::SeqCst);
    let final_page = review("转账", transfer);
    let response = sign(&chat, &final_page, "0.00912", TOKEN);
    assert_eq!(response.status(), 200);
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert!(response
        .header("content-disposition")
        .unwrap()
        .contains("attachment"));
    let signed = json_body(response);
    assert_eq!(signed["intent"]["action"]["amount"], 128);
    assert_eq!(signed["approval_sha256"], hidden(&final_page, "approval"));
    assert_eq!(signed["broadcast"], false);
    assert!(signed["signed_transaction_base64"].as_str().unwrap().len() > 200);
    assert_eq!(sign(&chat, &final_page, "0.00912", TOKEN).status(), 409);
    let page = chat.page();
    assert!(!page.contains("signed_transaction_base64") && !page.contains(TOKEN));
    assert!(!page.contains("NepwUjd9"));
    assert!(!page.contains("correct horse"));
    let events = repo.list_recent_events(20).unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|e| e.message.contains("transaction signing allowed"))
            .count(),
        1
    );
    assert_eq!(sends.load(Ordering::SeqCst), 0);
    let submit = |page: &str, id: &str| {
        post_form_as(
            &chat.http,
            &chat.session,
            &format!("{}/sign", chat.url),
            &format!(
                "node={}&nonce={}&approval={}&fee=0.00912&token={TOKEN}&broadcast_txid={id}",
                chat.id,
                hidden(page, "nonce"),
                hidden(page, "approval")
            ),
        )
    };
    let transaction_id = |page: &str| page.rsplit_once("交易 ID 0x").unwrap().1[..64].to_owned();
    let prepare = || review("撤票", "delivery=submit");
    let plan = prepare();
    assert!(plan.contains("确认签名并提交到网络"));
    let wrong_id = submit(&plan, "wrong-id");
    assert_eq!(wrong_id.status(), 409);
    let refusal = wrong_id.into_string().unwrap_or_default();
    assert!(
        refusal.contains("签名未完成") && refusal.contains("交易 ID 与预演不匹配"),
        "{refusal}"
    );
    assert!(
        refusal.contains("本次确认仍然有效") && !refusal.contains("本次确认已失效"),
        "a mistyped transaction id must not spend the confirmation: {refusal}"
    );
    let kept = chat.page();
    assert_eq!(hidden(&kept, "nonce"), hidden(&plan, "nonce"));
    assert_eq!(hidden(&kept, "approval"), hidden(&plan, "approval"));
    let changed = prepare();
    genesis.store(2, Ordering::SeqCst);
    assert_eq!(
        submit(&changed, &format!("0x{}", transaction_id(&changed))).status(),
        409
    );
    assert_eq!(sends.load(Ordering::SeqCst), 0);
    genesis.store(1, Ordering::SeqCst);
    let valid = prepare();
    let txid = format!("0x{}", transaction_id(&valid));
    assert_eq!(submit(&valid, &txid).status(), 303);
    assert_eq!(submit(&valid, &txid).status(), 409);
    let outcome = chat.page();
    assert!(outcome.contains("节点已返回匹配的交易哈希") && outcome.contains(&txid));
    assert_eq!(sends.load(Ordering::SeqCst), 1);
    let ambiguous = prepare();
    assert_eq!(
        submit(&ambiguous, &format!("0x{}", transaction_id(&ambiguous))).status(),
        303
    );
    assert!(chat.page().contains("提交结果未知"));
    assert_eq!(sends.load(Ordering::SeqCst), 2);
    let (peer, fault) = witness(&server, &repo);
    let witness_input = format!("{transfer}&witness={peer}");
    let verified = review("转账", &witness_input);
    assert!(verified.contains("独立预演通过"));
    fault.store(1, Ordering::SeqCst);
    assert_eq!(sign(&chat, &verified, "0.00912", TOKEN).status(), 409);
    let mismatch = review("转账", &witness_input);
    assert!(!mismatch.contains("name=\"approval\""));
    assert!(mismatch.contains("双节点 VM 消耗不一致"));
    fault.store(2, Ordering::SeqCst);
    let mismatch = review("转账", &witness_input);
    assert!(!mismatch.contains("name=\"approval\""));
    assert!(mismatch.contains("DifferentState"));
    assert_eq!(
        repo.list_recent_events(60)
            .unwrap()
            .iter()
            .filter(|e| e.message.contains("transaction signing allowed"))
            .count(),
        3
    );
    fault.store(0, Ordering::SeqCst);
    let verified = review("转账", &witness_input);
    let stray = post_form_as(
        &chat.http,
        &chat.session,
        &format!("{}/sign", chat.url),
        &format!(
            "node={id}&nonce={}&approval={}&fee=0.00912&token={TOKEN}&broadcast_txid=0x00",
            hidden(&verified, "nonce"),
            hidden(&verified, "approval")
        ),
    );
    assert_eq!(stray.status(), 409);
    let refusal = stray.into_string().unwrap_or_default();
    assert!(
        refusal.contains("请重新预演并核对提交方式") && refusal.contains("本次确认仍然有效"),
        "a stray submission value must not spend a download confirmation: {refusal}"
    );
    let kept = chat.page();
    assert_eq!(hidden(&kept, "nonce"), hidden(&verified, "nonce"));
    assert_eq!(hidden(&kept, "approval"), hidden(&verified, "approval"));
    let download = sign(&chat, &verified, "0.00912", TOKEN);
    assert_eq!(download.status(), 200);
    let report = json_body(download);
    assert_eq!(report["simulation"]["cross_check"]["height"], 9);
    assert_eq!(report["simulation"]["cross_check"]["witness_id"], peer);
    assert_eq!(sends.load(Ordering::SeqCst), 2);
    assert!(repo
        .list_recent_events(30)
        .unwrap()
        .iter()
        .all(|e| !e.message.contains(TOKEN) && !e.message.contains("signed_transaction")));
    let refused_review = review("转账", transfer);
    rusqlite::Connection::open(&server.db_path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        )
        .unwrap();
    let refused_signing = sign(&chat, &refused_review, "0.00912", TOKEN);
    assert_eq!(refused_signing.status(), 200);
    let report = json_body(refused_signing);
    assert_eq!(report["signing_usage_recorded"], false, "{report}");
    assert!(
        report["signing_usage_error"]
            .as_str()
            .unwrap_or_default()
            .contains("journal unavailable test"),
        "a signing usage entry refused by the journal must be named: {report}"
    );
    rusqlite::Connection::open(&server.db_path)
        .unwrap()
        .execute_batch("DROP TRIGGER refuse_journal")
        .unwrap();
}

fn witness(server: &Server, repo: &Repository) -> (String, Arc<AtomicU64>) {
    let fault = Arc::new(AtomicU64::new(0));
    let mode = fault.clone();
    let app=Router::new().route("/",post(move|Json(req):Json<Value>|{
        let mode=mode.load(Ordering::SeqCst);
        async move {
            let result=match req["method"].as_str().unwrap() {
                "getversion"=>json!({"protocol":{"network":1230000,"maxvaliduntilblockincrement":12}}),
                "getblockcount"=>json!(10),
                "getblockhash"=>json!(format!("0x{:064x}",1)),
                "getstateroot"=>json!({"index":req["params"][0],"roothash":format!("0x{:064x}",if mode==2{3}else{2})}),
                "invokescript"=>json!({"state":"HALT","gasconsumed":if mode==1{"12001"}else{"12000"}}),
                "calculatenetworkfee"=>json!({"networkfee":"900000"}),
                _=>Value::Null,
            };
            Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
        }
    }));
    let rpc_port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, app).await.unwrap() });
        port
    });
    let id = repo
        .create_node(NewNode {
            name: "witness".into(),
            node_type: NodeType::NeoCli,
            network: Network::Private,
            binary_path: "neo-cli".into(),
            args: vec![],
            runtime_version: "3".into(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port,
            p2p_port: 30332,
            ws_port: None,
        })
        .unwrap()
        .id;
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    (id, fault)
}

#[test]
fn wallet_binding_checks_profile_identity_and_preserves_the_existing_lease() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let id = node(&repo, NodeType::NeoGo);
    let second = create_neo_cli_node(&server.db_path, "other", 27335);
    let chat = Chat::new(&server, &id);
    let mut profile = neo_nexus::wallet::NeoWalletProfile {
        id: "primary".into(),
        label: "Primary".into(),
        source_path: "test-wallet.json".into(),
        wallet_version: Some("3.0".into()),
        primary_address: "NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v".into(),
        contract_public_keys: Vec::new(),
        wallet_sha256: "a".repeat(64),
        account_count: 1,
        encrypted_account_count: 1,
        default_account_count: 1,
        watch_only_account_count: 0,
        validated_at_unix: 1,
        last_used_at_unix: None,
    };
    repo.upsert_neo_wallet_profile(&profile).unwrap();
    let stale = chat.propose("绑定钱包 primary");
    profile.wallet_sha256 = "b".repeat(64);
    repo.upsert_neo_wallet_profile(&profile).unwrap();
    assert!(chat.confirm(&stale).contains("已变化"));
    assert!(repo.load_node_wallet(&id).unwrap().is_none());
    let key = chat.propose("bind wallet primary");
    chat.confirm(&key);
    assert_eq!(
        repo.load_node_wallet(&id).unwrap().as_deref(),
        Some("primary")
    );
    assert!(chat.ask("钱包").contains("当前节点"));
    profile.wallet_sha256 = "c".repeat(64);
    assert!(repo.upsert_neo_wallet_profile(&profile).is_err());
    assert!(repo.delete_neo_wallet_profile("primary").is_err());
    profile.id = "alias".into();
    repo.upsert_neo_wallet_profile(&profile).unwrap();
    assert!(repo.set_node_wallet(&second, Some("alias")).is_err());
    let key = chat.propose("解绑钱包");
    chat.confirm(&key);
    assert!(repo.load_node_wallet(&id).unwrap().is_none());
    repo.delete_neo_wallet_profile("primary").unwrap();
    repo.set_node_wallet(&second, Some("alias")).unwrap();
}

/// A failed application-log read must not fall back to the transaction's own
/// vmstate and claim execution succeeded without the log consistency checks.
#[test]
fn n3_receipt_does_not_turn_a_failed_application_log_read_into_success() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let app = Router::new().route(
        "/",
        post(|Json(req): Json<Value>| async move {
            let reply = match req["method"].as_str() {
                Some("getversion") => json!({"jsonrpc":"2.0","id":req["id"],"result":{"protocol":{"network":1230000,"maxvaliduntilblockincrement":12}}}),
                Some("getblockcount") => json!({"jsonrpc":"2.0","id":req["id"],"result":10}),
                Some("getblockhash") => json!({"jsonrpc":"2.0","id":req["id"],"result":format!("0x{:064x}", 1)}),
                Some("getrawtransaction") => json!({"jsonrpc":"2.0","id":req["id"],"result":{"hash":req["params"][0],"confirmations":3,"blockhash":format!("0x{:064x}",123),"vmstate":"HALT"}}),
                Some("getapplicationlog") => json!({"jsonrpc":"2.0","id":req["id"],"error":{"code":-32601,"message":"Method not found"}}),
                _ => json!({"jsonrpc":"2.0","id":req["id"],"result":null}),
            };
            Json(reply)
        }),
    );
    let rpc_port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, app).await.unwrap() });
        port
    });
    let id = repo
        .create_node(NewNode {
            name: "receipt-log-failure".into(),
            node_type: NodeType::NeoGo,
            network: Network::Private,
            binary_path: "neo-go".into(),
            args: vec![],
            runtime_version: "0.122".into(),
            storage_engine: StorageEngine::LevelDb,
            rpc_port,
            p2p_port: 30333,
            ws_port: None,
        })
        .unwrap()
        .id;
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    let chat = Chat::new(&server, &id);
    let ticket = chat.receipt_ticket();
    let hash = format!("0x{:064x}", 9);
    let reply = chat.submit(&format!("lookup={hash}&lookup_ticket={ticket}"));
    assert!(reply.contains("已确认 3 次 · 执行日志读取失败"), "{reply}");
    assert!(!reply.contains("执行成功"), "{reply}");
}

#[test]
fn neox_receipt_does_not_confuse_absence_or_a_different_transaction_with_success() {
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    let app=Router::new().route("/",post(|Json(req):Json<Value>| async move {
        let result=match req["method"].as_str() {
            Some("eth_chainId")=>json!("0x1"),
            Some("eth_blockNumber")=>json!("0x2"),
            Some("eth_getBlockByNumber")=>json!({"number":"0x0","hash":format!("0x{:064x}",5)}),
            Some("eth_getBalance")=>json!("0xde0b6b3a7640001"),
            Some("eth_getTransactionReceipt") if req["params"][0]!=format!("0x{:064x}",0)=>
                json!({"transactionHash":format!("0x{:064x}",1),"blockHash":format!("0x{:064x}",123),"status":"0x1"}),
            _=>Value::Null,
        };
        Json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
    }));
    let rpc_port = server._runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { serve(listener, app).await.unwrap() });
        port
    });
    let id = repo
        .create_node(NewNode {
            name: "evm".into(),
            node_type: NodeType::NeoXGeth,
            network: Network::Private,
            binary_path: "geth".into(),
            args: vec![],
            runtime_version: "1".into(),
            storage_engine: NodeType::NeoXGeth.default_storage_engine(),
            rpc_port,
            p2p_port: 30332,
            ws_port: None,
        })
        .unwrap()
        .id;
    repo.update_node_status(&id, NodeStatus::Running, None)
        .unwrap();
    let chat = Chat::new(&server, &id);
    assert!(chat.ask("转账").contains("绑定签名器"));
    assert!(chat.ask("投票").contains("仅支持 Neo N3"));
    assert!(chat
        .ask(&format!("余额 0x{:040x}", 1))
        .contains("1.000000000000000001 GAS"));
    let check = |id: u8| {
        let ticket = chat.receipt_ticket();
        chat.submit(&format!("lookup=0x{id:064x}&lookup_ticket={ticket}"))
    };
    assert!(check(0).contains("暂无交易回执"));
    assert!(check(2).contains("回执与请求的交易不匹配"));
    assert!(check(1).contains("执行成功"));
}

#[test]
#[ignore = "requires NEONEXUS_TEST_NEO_GO and a disposable single-node lab"]
fn live_chat_private_balance() {
    use neo_nexus::runtime::{RuntimeInstallation, RuntimePlatform};
    let binary_path = PathBuf::from(std::env::var_os("NEONEXUS_TEST_NEO_GO").unwrap())
        .canonicalize()
        .unwrap();
    let (sha256, bytes) = neo_nexus::snapshots::sha256_file(&binary_path).unwrap();
    let server = spawn_server();
    let repo = Repository::open(&server.db_path).unwrap();
    repo.upsert_runtime_installation(&RuntimeInstallation {
        package_id: "test-go".into(),
        label: "neo-go".into(),
        node_type: NodeType::NeoGo,
        version: "0.122".into(),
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
        .timeout(Duration::from_secs(120))
        .build();
    let nonce = chat.propose("创建私链 1 test-go");
    let started = chat.confirm(&nonce);
    assert!(started.contains("Started 1 of 1 lab nodes."));
    let node = repo.list_nodes().unwrap().remove(0);
    chat.id = node.id.clone();
    let ready = wait_until(Duration::from_secs(35), || {
        chat.ask("区块高度").contains("最新区块高度")
    });
    let page = chat.ask("余额 NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v");
    let reserved = chat.ask("投票").contains("私链实验室的密钥只用于共识");
    let signed = wait_until(Duration::from_secs(40), || {
        let answer = chat.ask("共识签名 1 1");
        answer.contains("收录 1/1") && answer.contains("当前绑定")
    });
    let stop = chat.propose("停止");
    chat.confirm(&stop);
    assert!(repo
        .node_by_name_or_id(&node.id)
        .unwrap()
        .status
        .is_stopped());
    assert!(ready && reserved);
    assert!(signed);
    assert!(
        page.contains("0 NEO · 0 GAS"),
        "{}",
        page.split("assistant-answer\">")
            .last()
            .unwrap()
            .split("</pre>")
            .next()
            .unwrap()
    );
}
