use super::*;
use crate::types::{Network, NewNode, NodeStatus, NodeType, StorageEngine};

const SENDER: &str = "NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v";
const PUBLIC: &str = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";

#[test]
fn amount_conversion_preserves_atomic_units_and_rejects_rounding() {
    for (text, expected) in [
        ("0.00000001", 1),
        ("3.5", 350_000_000),
        ("1", 100_000_000),
        ("92233720368.54775807", i64::MAX),
    ] {
        assert_eq!(Asset::Gas.parse_amount(text).unwrap(), expected);
        assert_eq!(quote::format_amount(Asset::Gas, expected), text);
    }
    assert_eq!(Asset::Neo.parse_amount("12").unwrap(), 12);
    for invalid in [
        "0",
        "-1",
        "+1",
        "1e1",
        "0.000000001",
        "1.",
        ".2",
        "2,000",
        "92233720368.54775808",
    ] {
        assert!(Asset::Gas.parse_amount(invalid).is_err());
    }
    assert!(Asset::Neo.parse_amount("1.0").is_err());
}

#[test]
fn native_balances_require_two_error_free_unsigned_integer_replies() {
    let account = "0x3385d9a741308f0694913f116a574e7fd4dd6d91";
    let calls = std::cell::Cell::new(0usize);
    let read = |neo: &Value, gas: &Value| {
        calls.set(0);
        accounts::n3_balances(account, |params| {
            let i = calls.get();
            calls.set(i + 1);
            let asset = if i == 0 { Asset::Neo } else { Asset::Gas };
            assert_eq!(
                params,
                json!([asset.contract(), "balanceOf", [{"type":"Hash160","value":account}]])
            );
            Ok([neo, gas][i].clone())
        })
    };
    let reply = |value: &str| json!({"state":"HALT", "stack":[{"type":"Integer", "value":value}]});
    let mut valid = reply("00017");
    valid["error"] = Value::Null;
    valid["stack"][0]["error"] = Value::Null;
    assert_eq!(
        read(&valid, &reply("9223372036854775807")).unwrap(),
        ("17".to_owned(), "92233720368.54775807".to_owned())
    );
    assert_eq!(calls.get(), 2);
    assert_eq!(
        read(&reply("0"), &reply("0")).unwrap(),
        ("0".to_owned(), "0".to_owned())
    );

    let reject = |bad: Value| {
        assert!(read(&bad, &valid).is_err());
        assert_eq!(calls.get(), 1);
        assert!(read(&valid, &bad).is_err());
        assert_eq!(calls.get(), 2);
    };
    for text in [
        "",
        "+17",
        "-0",
        "-1",
        " 1",
        "１",
        "1z",
        "1_",
        "1e3",
        "9223372036854775808",
    ] {
        reject(reply(text));
    }
    let mut numeric = reply("17");
    numeric["stack"][0]["value"] = json!(17);
    reject(numeric);
    for error in [json!({"message":"fixture"}), json!(false), json!(0)] {
        let mut bad = reply("17");
        bad["error"] = error.clone();
        reject(bad);
        let mut bad = reply("17");
        bad["stack"][0]["error"] = error;
        reject(bad);
    }
}

fn intent(action: Value) -> Value {
    json!({"sender": SENDER, "nonce": 42, "valid_until_block": 100,
        "network_fee": 1500000, "system_fee": 2000000, "action": action})
}

fn node(repo: &Repository) -> Result<NodeConfig> {
    repo.create_node(NewNode {
        name: "n3 voter".into(),
        node_type: NodeType::NeoGo,
        network: Network::Private,
        binary_path: "neo-go".into(),
        args: vec![],
        runtime_version: "0.122.0".into(),
        storage_engine: StorageEngine::LevelDb,
        rpc_port: 30333,
        p2p_port: 30334,
        ws_port: None,
    })
}

#[test]
fn native_calls_match_neo_go_fixtures_and_approval_binds_route() -> Result<()> {
    // Independent neo-go v0.122.0 CreateCallWithAssertScript + transaction.Hash().
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let node = node(&repo)?;
    let key = SignerKeyRef::new("first", "wallet")?;
    for (action, hash) in [
        (
            json!({"type":"vote","candidate":PUBLIC}),
            "c2217271f07de0d4a1b813620901e7d7dd7dae90b7199389dd67dc9a8e10cbf4",
        ),
        (
            json!({"type":"unvote"}),
            "1adeb1c657b3d9dc0f812846a1a44273ff5b9fc4da96c3c0b14fbcfc19bbbbbc",
        ),
        (
            json!({"type":"transfer","asset":"GAS","recipient":"NepwUjd9GhqgNkrfXaxj9mmsFhFzGoFuWM","amount":128}),
            "5dd5f8902c3309a14722014a68f1e1bd25a47584cd2a12ce644f07da4ed6d2ad",
        ),
    ] {
        let doc = serde_json::to_vec(&intent(action))?;
        let plan = Plan::prepare(node.clone(), key.clone(), &doc)?;
        assert_eq!(plan.preview()["txid"], format!("0x{hash}"));
        assert!(plan.simulate().is_err());
        assert!(plan.confirm(hash).is_err());
        let other = Plan::prepare(node.clone(), SignerKeyRef::new("second", "wallet")?, &doc)?;
        assert!(other.confirm(&plan.approval).is_err());
        let mut testnet = node.clone();
        testnet.network = Network::Testnet;
        assert!(Plan::prepare(testnet, key.clone(), &doc)?
            .confirm(&plan.approval)
            .is_err());
    }
    Ok(())
}
/// A node that refuses a transaction says why, and that reason is the only
/// thing that tells the operator what to do next. It used to be discarded in
/// favour of a guess that sent them hunting for a receipt the node never wrote.
#[test]
fn a_refused_submission_journals_the_nodes_own_reason() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(|axum::Json(request): axum::Json<Value>| async move {
            axum::Json(json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "error": {"code": -500, "message": "Insufficient network fee"},
                "result": Value::Null
            }))
        }),
    );
    let port = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok::<u16, anyhow::Error>(port)
    })?;
    let mut subject = node(&repo)?;
    subject.rpc_port = port;
    subject.status = NodeStatus::Running;

    let message = submission::submit_verified(&repo, &subject, "signed", "0xabc")?;
    assert!(message.contains("Insufficient network fee"), "{message}");
    assert!(!message.contains("可能已存在"), "{message}");
    let journalled = repo
        .list_recent_events(10)?
        .into_iter()
        .find(|event| event.message.contains("拒绝"))
        .context("the refusal must be journalled")?;
    assert_eq!(
        journalled.kind,
        crate::events::EventKind::TransactionSubmission
    );
    assert_eq!(journalled.severity, crate::events::EventSeverity::Warning);
    Ok(())
}

/// A submission whose outcome cannot be journalled still reports the node
/// reply and names the missing journal entry.
#[test]
fn a_submission_whose_outcome_cannot_be_journalled_names_the_missing_entry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(|axum::Json(request): axum::Json<Value>| async move {
            axum::Json(json!({
                "jsonrpc": "2.0",
                "id": request["id"],
                "error": {"code": -500, "message": "Insufficient network fee"},
                "result": Value::Null
            }))
        }),
    );
    let port = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok::<u16, anyhow::Error>(port)
    })?;
    let mut subject = node(&repo)?;
    subject.rpc_port = port;
    subject.status = NodeStatus::Running;
    rusqlite::Connection::open(repo.db_path())?.execute(
        "CREATE TRIGGER refuse_outcome BEFORE INSERT ON runtime_events WHEN NEW.message NOT LIKE '%已批准提交交易%' BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
        [],
    )?;

    let message = submission::submit_verified(&repo, &subject, "signed", "0xabc")?;
    assert!(message.contains("Insufficient network fee"), "{message}");
    assert!(message.contains("审计事件未能记录"), "{message}");
    assert!(message.contains("journal unavailable test"), "{message}");
    let records = repo.list_recent_events(10)?;
    assert!(records
        .iter()
        .any(|event| event.message.contains("已批准提交交易")));
    assert!(!records
        .iter()
        .any(|event| event.message.contains("节点拒绝了交易")));
    Ok(())
}
/// A node that does not report its validity window has not said what it will
/// accept. Treating the missing field as "no limit" removed the very check that
/// refuses an unbounded expiry.
#[test]
fn a_node_that_reports_no_validity_window_is_refused() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let mut subject = node(&repo)?;
    let magic = crate::config::network_magic(subject.network);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |axum::Json(request): axum::Json<Value>| async move {
            let result = match request["method"].as_str() {
                Some("getversion") => json!({"protocol": {"network": magic}}),
                Some("getblockcount") => json!(10),
                _ => Value::Null,
            };
            axum::Json(json!({"jsonrpc": "2.0", "id": request["id"], "result": result}))
        }),
    );
    let port = runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok::<u16, anyhow::Error>(port)
    })?;
    subject.rpc_port = port;
    subject.status = NodeStatus::Running;

    let error = Plan::chain_window(&subject).expect_err("a missing window must not be a free pass");
    assert!(error.to_string().contains("validity window"), "{error}");
    Ok(())
}

#[test]
fn invalid_intents_are_refused_without_echoing_unknown_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let node = node(&repo)?;
    let key = SignerKeyRef::new("first", "wallet")?;
    let mut overflow = intent(json!({"type":"unvote"}));
    overflow["system_fee"] = json!(i64::MAX);
    for value in [
        overflow,
        intent(json!({"type":"vote","candidate":"invalid"})),
        intent(json!({"type":"unvote","script":"never-print-this"})),
        intent(json!({"type":"transfer","recipient":SENDER,"amount":1,"asset":"GAS"})),
        intent(json!({"type":"transfer","recipient":"bad","amount":1,"asset":"NEO"})),
        intent(json!({"type":"transfer","recipient":SENDER,"amount":0,"asset":"NEO"})),
    ] {
        let error = Plan::prepare(node.clone(), key.clone(), &serde_json::to_vec(&value)?)
            .err()
            .expect("invalid plan");
        assert!(!format!("{error:#}").contains("never-print-this"));
    }
    Ok(())
}

#[test]
fn single_signature_witness_uses_the_bound_base64_wallet() -> Result<()> {
    use crate::signing::{
        ConfiguredSignerBackend, LocalWalletConfig, LocalWalletSigner, SignerBackendKind,
        SignerBackendProfile,
    };
    let home = tempfile::tempdir()?;
    let repo = Repository::open(home.path().join("workspace.db"))?;
    let mut node = node(&repo)?;
    let wallet_path = home.path().join("wallet.json");
    let password_file = home.path().join("password");
    std::fs::write(
        &wallet_path,
        serde_json::to_vec(&json!({
            "scrypt": {"n":16384,"r":8,"p":8},
            "accounts":[{"address":SENDER,"isDefault":true,
              "key":"6PYRs1PSxgTKGgoYnCfpMkb93WDTjmPgsneJgRWDxQL8D1RWjS6mAoMUxd",
              "contract":{"script":"DCEDHhhTL9R1TALzBB2cdc6zO4P/2BrHzk/ogsyxyYvFiW5BVuezJw=="}},
              {"address":"NepwUjd9GhqgNkrfXaxj9mmsFhFzGoFuWM","key":null,"contract":null}]
        }))?,
    )?;
    std::fs::write(&password_file, "correct horse battery staple\n")?;
    crate::secret_file::protect_for_test(&password_file)?;
    let wallet = LocalWalletSigner::open(LocalWalletConfig {
        wallet_path,
        password_file,
        account: None,
        network: "private".into(),
        network_magic: 1_230_000,
        allow_transaction: true,
        allow_consensus: false,
        allow_raw: false,
    })?;
    let key = SignerKeyRef::new("test", wallet.key_info().key_id)?;
    let backend = ConfiguredSignerBackend::local_wallet(
        SignerBackendProfile::new("test", "Test", SignerBackendKind::LocalWallet)?,
        wallet,
    )?;
    let registry = SignerRegistry::new([backend], None, None)?;
    repo.set_node_signer_key(&node.id, Some(&key))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    node.rpc_port = listener.local_addr()?.port();
    let mut next = node.clone();
    next.rpc_port = 30333;
    repo.update_node_network(
        &next,
        &NewNode {
            name: node.name.clone(),
            node_type: node.node_type,
            network: node.network,
            binary_path: node.binary_path.clone(),
            args: vec![],
            runtime_version: node.runtime_version.clone(),
            storage_engine: node.storage_engine,
            rpc_port: node.rpc_port,
            p2p_port: node.p2p_port,
            ws_port: None,
        },
    )?;
    node.status = NodeStatus::Running;
    repo.update_node_status(&node.id, node.status, None)?;
    let plan = Plan::prepare(
        node.clone(),
        key,
        &serde_json::to_vec(&intent(json!({"type":"vote","candidate":PUBLIC})))?,
    )?;
    assert!(plan.sign(&repo, &registry, "unapproved").is_err());
    let mock = std::thread::spawn(move || -> Result<()> {
        use std::io::{BufRead, BufReader, Read, Write};
        for (method, result) in [
            // A node that reports no window is refused, so the fixture states
            // one wide enough for the intent it is asked to simulate.
            (
                "getversion",
                json!({"protocol":{"network":1230000,"maxvaliduntilblockincrement":200}}),
            ),
            ("getblockcount", json!(10)),
            (
                "invokescript",
                json!({"state":"HALT","gasconsumed":"12000"}),
            ),
            ("calculatenetworkfee", json!({"networkfee":"900000"})),
        ] {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(&stream);
            let mut length = 0;
            for line in reader.by_ref().lines() {
                let line = line?;
                if line.is_empty() {
                    break;
                }
                if let Some(len) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = len.trim().parse::<usize>()?;
                }
            }
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes)?;
            let request: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(request["method"], method);
            if method == "calculatenetworkfee" {
                let raw = STANDARD.decode(request["params"][0].as_str().unwrap())?;
                assert_eq!(&raw[raw.len() - 105..raw.len() - 41], &[0u8; 64]);
            }
            let body = json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )?;
        }
        Ok(())
    });
    let report = plan.sign(&repo, &registry, &plan.approval)?;
    mock.join().expect("RPC mock")?;
    assert_eq!(report["simulation"]["height"], 9);
    assert_eq!(report["simulation"]["minimum_network_fee"], 900000);
    let signed = STANDARD.decode(report["signed_transaction_base64"].as_str().unwrap())?;
    assert!(signed.starts_with(&plan.unsigned));
    assert_eq!(signed.len(), plan.unsigned.len() + 109);
    let records = repo.list_recent_events(10)?;
    assert!(records.iter().any(|e| e.node_id.as_ref() == Some(&node.id)
        && e.message.contains("transaction signing allowed")));

    // Confirmation requires the exact transaction id before any signing or
    // submission happens; a mistyped id stops here without touching the node.
    let mismatch = plan
        .confirm_and_submit(&repo, &registry, &plan.approval, "0xnot-the-txid")
        .err()
        .context("a mismatched transaction id must be refused")?;
    assert!(
        mismatch.to_string().contains("交易 ID 与预演不匹配"),
        "{mismatch}"
    );
    assert!(!repo
        .list_recent_events(20)?
        .iter()
        .any(|event| event.message.contains("已批准提交交易")));

    // The submit path signs afresh, checks the expiry and node binding, and
    // sends exactly one sendrawtransaction whose bytes are the reviewed plan.
    let listener = std::net::TcpListener::bind(("127.0.0.1", node.rpc_port))?;
    let expected_txid = plan.txid();
    let unsigned = plan.unsigned.clone();
    let approval = plan.approval.clone();
    let mock = std::thread::spawn(move || -> Result<()> {
        use std::io::{BufRead, BufReader, Read, Write};
        for (method, result) in [
            (
                "getversion",
                json!({"protocol":{"network":1230000,"maxvaliduntilblockincrement":200}}),
            ),
            ("getblockcount", json!(10)),
            (
                "invokescript",
                json!({"state":"HALT","gasconsumed":"12000"}),
            ),
            ("calculatenetworkfee", json!({"networkfee":"900000"})),
            (
                "getversion",
                json!({"protocol":{"network":1230000,"maxvaliduntilblockincrement":200}}),
            ),
            ("getblockcount", json!(10)),
            ("sendrawtransaction", json!({"hash": expected_txid})),
        ] {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(&stream);
            let mut length = 0;
            for line in reader.by_ref().lines() {
                let line = line?;
                if line.is_empty() {
                    break;
                }
                if let Some(len) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = len.trim().parse::<usize>()?;
                }
            }
            let mut bytes = vec![0; length];
            reader.read_exact(&mut bytes)?;
            let request: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(request["method"], method);
            if method == "sendrawtransaction" {
                let raw = request["params"][0].as_str().expect("signed transaction");
                let decoded = STANDARD.decode(raw)?;
                assert!(
                    decoded.starts_with(&unsigned),
                    "the submitted bytes must be the reviewed transaction"
                );
            }
            let body = json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )?;
        }
        Ok(())
    });
    let submitted = plan.confirm_and_submit(&repo, &registry, &approval, &plan.txid())?;
    mock.join().expect("RPC mock")?;
    assert!(
        submitted.contains("节点已返回匹配的交易哈希"),
        "{submitted}"
    );
    let records = repo.list_recent_events(20)?;
    assert!(records
        .iter()
        .any(|event| event.message.contains("已批准提交交易")));
    Ok(())
}

#[test]
fn candidate_calls_reach_the_neo_contract_with_one_argument() -> Result<()> {
    // The NEO native contract hash in wire order, as System.Contract.Call
    // expects it.
    const NEO: [u8; 20] = [
        0xf5, 0x63, 0xea, 0x40, 0xbc, 0x28, 0x3d, 0x4d, 0x0e, 0x05, 0xc4, 0x8e, 0xa3, 0x05, 0xb3,
        0xf2, 0xa0, 0x73, 0x40, 0xef,
    ];
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let node = node(&repo)?;
    let key = SignerKeyRef::new("first", "wallet")?;
    let public = decode_request_hex(PUBLIC)?;
    let mut seen = Vec::new();
    for (kind, method) in [
        ("register_candidate", &b"registerCandidate"[..]),
        ("unregister_candidate", &b"unregisterCandidate"[..]),
    ] {
        let document = serde_json::to_vec(&intent(json!({"type": kind, "public_key": PUBLIC})))?;
        let plan = Plan::prepare(node.clone(), key.clone(), &document)?;
        let unsigned = &plan.unsigned;
        // One argument — the candidate key — is the whole script argument
        // list, so the key is pushed first and nothing precedes it.
        assert_eq!(&unsigned[49..49 + 2], &[0x0c, 33]);
        assert_eq!(&unsigned[51..51 + 33], public.as_slice());
        let mut tail = vec![0x11, 0xc0, 0x1f, 0x0c, method.len() as u8];
        tail.extend_from_slice(method);
        tail.extend_from_slice(&[0x0c, 20]);
        tail.extend_from_slice(&NEO);
        tail.extend_from_slice(&[0x41, 0x62, 0x7d, 0x5b, 0x52, 0x39]);
        assert!(
            unsigned.ends_with(&tail),
            "{kind} must call the NEO contract with one argument and assert success"
        );
        seen.push(plan.txid());
    }
    assert_ne!(seen[0], seen[1], "registering and unregistering differ");
    Ok(())
}

#[test]
fn candidate_calls_refuse_a_key_the_sender_does_not_own() -> Result<()> {
    // A valid compressed key that belongs to another account.
    const FOREIGN: &str = "036dc4bf8f0405dcf5d12a38487b359cb4bd693357a387d74fc438ffc7757948b0";
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let node = node(&repo)?;
    let key = SignerKeyRef::new("first", "wallet")?;
    for kind in ["register_candidate", "unregister_candidate"] {
        for public_key in [FOREIGN, "not-a-key"] {
            let document =
                serde_json::to_vec(&intent(json!({"type": kind, "public_key": public_key})))?;
            let error = Plan::prepare(node.clone(), key.clone(), &document)
                .err()
                .expect("a candidate key the sender does not own is refused");
            let message = format!("{error:#}");
            assert!(
                message.contains("compressed P-256 public key")
                    || message.contains("must belong to the signing account"),
                "{kind} refused for the wrong reason: {message}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_cross_check_failure_names_a_failed_journal_write() -> Result<()> {
    use crate::events::{EventKind, EventSeverity};
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;
    let node = node(&repo)?;
    let recorded = record_cross_check_failure(
        &repo,
        &node,
        "Transaction cross-check stopped at block 8 with witness peer.".to_string(),
        anyhow::anyhow!("witness disagree"),
    );
    assert_eq!(recorded.to_string(), "witness disagree");
    let events = repo.list_recent_events(10)?;
    let logged = events
        .iter()
        .find(|event| event.kind == EventKind::ChainComparisonChanged)
        .expect("the stopped cross-check is journalled");
    assert_eq!(logged.severity, EventSeverity::Warning);
    assert_eq!(logged.node_id.as_deref(), Some(node.id.as_str()));
    assert!(
        logged.message.contains("witness peer"),
        "{}",
        logged.message
    );

    rusqlite::Connection::open(repo.db_path())?.execute_batch(
        "CREATE TRIGGER refuse_journal BEFORE INSERT ON runtime_events BEGIN SELECT RAISE(ABORT, 'journal unavailable test'); END",
    )?;
    let error = record_cross_check_failure(
        &repo,
        &node,
        "Neo X transaction cross-check with peer at 8 stopped.".to_string(),
        anyhow::anyhow!("estimate disagree"),
    );
    let text = error.to_string();
    assert!(text.contains("estimate disagree"), "{text}");
    assert!(text.contains("审计事件未能记录"), "{text}");
    assert!(text.contains("journal unavailable test"), "{text}");
    assert_eq!(
        repo.list_recent_events(10)?
            .iter()
            .filter(|event| event.kind == EventKind::ChainComparisonChanged)
            .count(),
        1,
        "the refused write adds no event"
    );
    Ok(())
}
