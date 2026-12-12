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
            ("getversion", json!({"protocol":{"network":1230000}})),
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
    Ok(())
}
