use super::{launch, started_pid, stop, LaunchAction, ProcessSupervisor, Workspace};
use anyhow::{ensure, Context, Result};
use neo_nexus::{
    chain_state::call_read_only_rpc,
    port_planner::plan_available_node_ports,
    roles::NodeRole,
    rpc_health::node_rpc_endpoint,
    runtime::{RuntimeInstallation, RuntimePlatform},
    types::{Network, NewNode, NodeConfig, NodeType},
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

#[test]
#[ignore = "needs NEONEXUS_TEST_NEO_GO, NEONEXUS_TEST_NEO_RS and public P2P"]
fn live_n3_offline_replay_from_shared_cache() -> Result<()> {
    let workspace = Workspace::new()?;
    let repo = workspace.repository();
    let mut supervisor = ProcessSupervisor::default();
    let create = |kind: NodeType, name: &str, network: Network| -> Result<NodeConfig> {
        let key = if kind == NodeType::NeoGo {
            "NEONEXUS_TEST_NEO_GO"
        } else {
            "NEONEXUS_TEST_NEO_RS"
        };
        let binary =
            PathBuf::from(std::env::var_os(key).context("Missing runtime")?).canonicalize()?;
        let (sha256, bytes) = neo_nexus::snapshots::sha256_file(&binary)?;
        repo.upsert_runtime_installation(&RuntimeInstallation {
            package_id: kind.to_string(),
            node_type: kind,
            label: kind.to_string(),
            version: "live-test".into(),
            platform: RuntimePlatform::current(),
            binary_path: binary.clone(),
            bytes,
            sha256,
            signature_verified: false,
            signer_public_key: None,
            installed_at_unix: 1,
        })?;
        let ports = plan_available_node_ports(&repo.list_nodes()?, None, 43232, false)?;
        let node = repo.create_node(NewNode {
            name: name.into(),
            node_type: kind,
            network,
            binary_path: binary,
            args: vec![],
            runtime_version: "live-test".into(),
            storage_engine: kind.default_storage_engine(),
            rpc_port: ports.rpc_port,
            p2p_port: ports.p2p_port,
            ws_port: None,
        })?;
        if kind == NodeType::NeoRs {
            repo.set_node_role(&node.id, Some(NodeRole::Auditor))?;
        }
        Ok(node)
    };
    let cli = |flag: &str, node: &NodeConfig, args: &[&str], ok: bool| -> Result<Value> {
        let out = Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg(flag)
            .arg(repo.db_path())
            .arg(&node.id)
            .args(args)
            .output()?;
        ensure!(
            out.status.success() == ok,
            "{flag} {} {} {}",
            node.name,
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        Ok(if ok {
            serde_json::from_slice(&out.stdout)?
        } else {
            Value::Null
        })
    };
    let start =
        |supervisor: &mut ProcessSupervisor, node: &NodeConfig, height: u64| -> Result<()> {
            started_pid(launch(&workspace, supervisor, node, LaunchAction::Start)?.0)?;
            let deadline = Instant::now() + Duration::from_secs(80);
            loop {
                let count = call_read_only_rpc(
                    &node_rpc_endpoint(node),
                    node.node_type.family(),
                    "getblockcount",
                    json!([]),
                    Duration::from_secs(2),
                )
                .ok()
                .and_then(|v| v.as_u64())
                .unwrap_or_default();
                if count > height {
                    return Ok(());
                }
                ensure!(
                    Instant::now() < deadline,
                    "{} failed to reach height {height}, count {count}",
                    node.name
                );
                std::thread::sleep(Duration::from_millis(300));
            }
        };
    for network in [Network::Mainnet, Network::Testnet] {
        let source = create(NodeType::NeoGo, &format!("{network}-source"), network)?;
        let go = create(NodeType::NeoGo, &format!("{network}-go"), network)?;
        let rust = create(NodeType::NeoRs, &format!("{network}-rust"), network)?;
        assert_eq!(cli("--block-cache-json", &rust, &[], true)?, Value::Null);
        start(&mut supervisor, &source, 128)?;
        let first = cli("--cache-blocks-json", &source, &["32"], true)?;
        assert_eq!(first["tip"]["height"], 32);
        let second = cli("--cache-blocks-json", &source, &["96"], true)?;
        assert_eq!(second["tip"]["height"], 128);
        assert_eq!(second["appended"], 96);
        eprintln!("{network} cached {}", second["tip"]);
        let same = cli("--block-cache-json", &rust, &[], true)?;
        assert_eq!(same, second["tip"]);
        cli("--verify-block-cache-json", &source, &[], false)?;
        cli("--replay-blocks-json", &source, &[], false)?;
        stop(&workspace, &mut supervisor, &source.id)?;
        let name = format!("{network}-verified");
        let package = if network == Network::Mainnet {
            "neo-rs"
        } else {
            "neo-go"
        };
        let args = [name.as_str(), package, "128"];
        let preview = cli("--plan-verified-replica-json", &source, &args, true)?;
        assert_eq!(preview["manifest"]["checkpoints"], 3);
        assert!(repo.node_by_name_or_id(&name).is_err());
        let published = cli("--create-verified-replica-json", &source, &args, true)?;
        assert_eq!(published["verified"], true);
        assert_eq!(published["verified_through"], 128);
        assert!(published["observed_height"].as_u64().unwrap() >= 128);
        assert_eq!(published["manifest"], preview["manifest"]);
        let replica = repo.node_by_name_or_id(&name)?;
        assert_eq!(published["node_id"], replica.id);
        let receipt = cli("--replica-report-json", &replica, &[], true)?;
        assert_eq!(receipt["receipt"]["manifest"], preview["manifest"]);
        assert_eq!(receipt["cache_matches"], true);
        assert_eq!(receipt["registration_matches"], true);
        assert!(replica.status.is_stopped() && replica.pid.is_none());
        assert!(repo.load_node_signer_key(&replica.id)?.is_none());
        assert!(workspace.stored(&source.id)?.status.is_stopped());
        assert_eq!(
            repo.load_node_role(&replica.id)?,
            Some(if package == "neo-go" {
                NodeRole::Observer
            } else {
                NodeRole::Auditor
            })
        );
        start(&mut supervisor, &replica, 128)?;
        for h in ["32", "96", "128"] {
            assert_eq!(
                cli("--verify-block-cache-json", &replica, &[h], true)?["verified"],
                true
            );
        }
        // A different historical root must block selection before any live
        // comparison, even when the last cached hash and root still match.
        let evidence = rusqlite::Connection::open(workspace.path().join("n3-blocks.sqlite3"))?;
        let network_id = same["magic"].as_u64().unwrap();
        let old_root: String = evidence.query_row(
            "SELECT root FROM n3_checkpoints WHERE magic=?1 AND height=32",
            [network_id],
            |r| r.get(0),
        )?;
        let replace = |value: &str| {
            evidence.execute(
                "UPDATE n3_checkpoints SET root=?2 WHERE magic=?1 AND height=32",
                rusqlite::params![network_id, value],
            )
        };
        assert_eq!(replace(&format!("0x{}", "aa".repeat(32)))?, 1);
        let denied = Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--switch-read-route-json")
            .arg(repo.db_path())
            .args(["checked", &replica.id, &go.id])
            .output()?;
        assert!(!denied.status.success());
        let error = String::from_utf8_lossy(&denied.stderr);
        assert!(error.contains("检查点清单已变化"), "{error}");
        assert_eq!(replace(&old_root)?, 1);
        stop(&workspace, &mut supervisor, &replica.id)?;
        eprintln!(
            "{network} published and reopened {package} at three independently checked heights"
        );
        for node in [&go, &rust] {
            let replay = cli("--replay-blocks-json", node, &["128"], true)?;
            assert_eq!(replay["imported"], same);
            assert!(workspace.stored(&node.id)?.status.is_stopped());
            cli("--replay-blocks-json", node, &[], false)?;
            eprintln!("{} import finished with the source stopped", node.name);
        }
        check_replayed_membership(&workspace, &mut supervisor, &go, &rust, &same)?;
        for node in [&go, &rust] {
            start(&mut supervisor, node, 132)?;
        }
        let check = cli("--audit-blocks-json", &go, &[&rust.id, "65", "128"], true)?;
        assert_eq!(check["verified"], true);
        assert_eq!(check["matched"], 64);
        assert_eq!(check["focus"]["left"]["block_hash"], same["hash"]);
        eprintln!("{network} Go and Rust agreed on all 64 replayed hashes and state roots");
        for height in ["32", "128"] {
            let result = cli("--verify-block-cache-json", &rust, &[height], true)?;
            assert_eq!(result["verified"], true);
            assert_eq!(result["cross_client"], true);
            assert_eq!(result["cached_root"], result["live_root"]);
            assert_eq!(result["source_id"], source.id);
        }
        cli("--verify-block-cache-json", &rust, &["31"], false)?;
        let cache = rusqlite::Connection::open(workspace.path().join("n3-blocks.sqlite3"))?;
        let magic = same["magic"].as_u64().unwrap();
        let review = cli("--run-cache-review-json", &rust, &[], true)?;
        assert_eq!(review["sampled"], json!([32, 96, 128]));
        assert_eq!(review["independent_matches"], 3);
        assert_eq!(review["verified"], true);
        assert_eq!(review["blocked"], false);
        assert_eq!(cli("--block-cache-review-json", &rust, &[], true)?, review);
        let root: String = cache.query_row(
            "SELECT root FROM n3_checkpoints WHERE magic=?1 AND height=128",
            [magic],
            |row| row.get(0),
        )?;
        let set_root = |value: &str| {
            cache.execute(
                "UPDATE n3_checkpoints SET root=?2 WHERE magic=?1 AND height=128",
                rusqlite::params![magic, value],
            )
        };
        assert_eq!(set_root(&format!("0x{}", "00".repeat(32)))?, 1);
        cli("--replica-report-json", &replica, &[], false)?;
        let rejected = format!("{network}-rejected");
        cli(
            "--create-verified-replica-json",
            &source,
            &[&rejected, package, "128"],
            false,
        )?;
        assert!(repo.node_by_name_or_id(&rejected).is_err());
        assert!(repo
            .list_recent_events(50)?
            .iter()
            .any(|e| e.kind == neo_nexus::events::EventKind::ReplicaRejected
                && e.message.contains("128")
                && e.message.contains("状态根分歧")));
        assert!(std::fs::read_dir(workspace.path())?
            .flatten()
            .all(|e| !e.file_name().to_string_lossy().starts_with(".n3-replica-")));
        cli("--verify-block-cache-json", &rust, &[], false)?;
        cli("--cache-blocks-json", &rust, &["1"], false)?;
        cli("--run-cache-review-json", &rust, &[], false)?;
        let blocked = cli("--block-cache-review-json", &rust, &[], true)?;
        assert_eq!(blocked["blocked"], true);
        assert_eq!(blocked["issues"][0]["problem"], "different_state");
        assert_eq!(blocked["issues"][0]["actual_root"], root);
        assert_eq!(blocked["corroboration"]["finding"], "live_pair_agrees");
        assert_eq!(blocked["corroboration"]["is_original_source"], false);
        assert_eq!(blocked["corroboration"]["peer"], go.id);
        assert_eq!(cli("--block-cache-json", &rust, &[], true)?, same);
        assert_eq!(set_root(&root)?, 1);
        cli("--cache-blocks-json", &rust, &["1"], false)?;
        let recovered = cli("--run-cache-review-json", &rust, &[], true)?;
        assert_eq!(recovered["revision"], 3);
        assert_eq!(recovered["issues"], json!([]));
        eprintln!("{network} conflicting saved state blocked continuation at height 128");
        let simulated = create(NodeType::NeoGo, &format!("{network}-divergent"), network)?;
        let listener = divergent_reader(&go, simulated.rpc_port, &same)?;
        repo.update_node_status(&simulated.id, neo_nexus::types::NodeStatus::Running, None)?;
        cli(
            "--block-cache-witness-json",
            &rust,
            &["set", &simulated.id],
            true,
        )?;
        cli("--cache-blocks-json", &rust, &["4"], false)?;
        assert_eq!(cli("--block-cache-json", &rust, &[], true)?, same);
        assert!(cli("--block-cache-witness-json", &rust, &[], true)?["latest"].is_null());
        assert_eq!(
            cache.query_row(
                "SELECT COUNT(*) FROM n3_checkpoints WHERE magic=?1 AND height>128",
                [magic],
                |r| r.get::<_, u32>(0)
            )?,
            0
        );
        let disputes = repo.list_recent_events(30)?;
        ensure!(
            disputes
                .iter()
                .any(|e| e.node_id.as_deref() == Some(rust.id.as_str())
                    && e.kind == neo_nexus::events::EventKind::ChainComparisonChanged
                    && e.message.contains("状态根分歧 [130]")),
            "Expected a recorded dispute at 130"
        );
        eprintln!("{network} isolated height 130 disagreement rejected all staged blocks 129..132");
        repo.update_node_status(&simulated.id, neo_nexus::types::NodeStatus::Stopped, None)?;
        drop(listener);
        let policy = cli("--block-cache-witness-json", &rust, &["set", &go.id], true)?;
        assert_eq!(policy["witness"]["id"], go.id);
        cli("--cache-blocks-json", &go, &["1"], false)?;
        let extended = cli("--cache-blocks-json", &rust, &["4"], true)?;
        assert_eq!(extended["tip"]["height"], 132);
        assert_eq!(extended["paired_blocks"], 4);
        let saved = cli("--block-cache-witness-json", &go, &[], true)?;
        assert_eq!(saved["latest"]["from"], 129);
        assert_eq!(saved["latest"]["through"], 132);
        assert_eq!(saved["latest"]["cross_client"], true);
        for h in ["129", "130", "131", "132"] {
            let proof = cli("--verify-block-cache-json", &go, &[h], true)?;
            assert_eq!(proof["source_id"], rust.id);
            assert_eq!(proof["cached_root"], proof["live_root"]);
            assert_eq!(proof["verified"], true);
        }
        eprintln!("{network} persisted all four cross-client roots at 129..132 and independently verified each checkpoint");
        let second = cli(
            "--plan-verified-replica-json",
            &rust,
            &["paired-copy", package, "132"],
            true,
        )?;
        assert_eq!(second["manifest"]["checkpoints"], 7);
        let history = |args: &[&str], ok: bool| cli("--block-cache-backfill-json", &rust, args, ok);
        assert_eq!(history(&[], true)?["through"], 0);
        history(&["start", "200"], false)?;
        let started = history(&["start", "125"], true)?;
        assert_eq!(started["target"], 125);
        assert_eq!(history(&[], true)?["job"]["target"], 125);
        cli("--block-cache-witness-json", &go, &["clear"], false)?;
        history(&["run"], false)?;
        history(&["stop"], true)?;
        let part = history(&["run"], true)?;
        assert_eq!(part["from"], 1);
        assert_eq!(part["through"], 64);
        assert_eq!(part["remaining"], 68);
        let supplemented = cli("--verify-block-cache-json", &go, &["31"], true)?;
        assert_eq!(supplemented["cross_client"], true);
        assert_eq!(supplemented["supplement"]["witness_client"], "neo-go");
        assert_eq!(supplemented["supplement"]["cross_client"], true);
        assert_eq!(cli("--replica-report-json", &replica, &[], true)?, receipt);
        let historical = cli(
            "--plan-verified-replica-json",
            &rust,
            &["checked-prefix", package, "31"],
            true,
        )?;
        assert_eq!(historical["manifest"]["checkpoints"], 31);
        assert_eq!(historical["manifest"]["backfilled_through"], 31);
        // A late mismatch must roll back all earlier supplemental rows in this batch.
        assert_eq!(set_root(&format!("0x{}", "33".repeat(32)))?, 1);
        history(&["run"], false)?;
        let held = history(&[], true)?;
        assert_eq!(held["through"], 64);
        assert_eq!(held["blocked"], true);
        assert_eq!(held["conflict_heights"], json!([128]));
        assert_eq!(held["first_conflict"]["height"], 128);
        assert_eq!(held["first_conflict"]["live_root"], root);
        let report = cli("--block-cache-review-json", &go, &[], true)?;
        assert_eq!(report["blocked"], true);
        assert_eq!(report["network_conflict"]["height"], 128);
        cli("--cache-blocks-json", &rust, &["1"], false)?;
        cli(
            "--plan-verified-replica-json",
            &rust,
            &["held-copy", package, "132"],
            false,
        )?;
        let route = |left: &NodeConfig, right: &NodeConfig| {
            Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
                .arg("--switch-read-route-json")
                .arg(repo.db_path())
                .args([&format!("{network}-confirmed"), &left.id, &right.id])
                .output()
        };
        let denied = route(&rust, &go)?;
        let detail = String::from_utf8_lossy(&denied.stderr);
        ensure!(
            !denied.status.success()
                && detail.contains("高度 128")
                && detail.contains("本地状态根"),
            "{detail}"
        );
        history(&["start", "128"], true)?;
        history(&["stop"], true)?;
        assert_eq!(
            history(&[], true)?["first_conflict"],
            held["first_conflict"]
        );
        cache.execute(
            "UPDATE n3_checkpoints SET root=NULL WHERE magic=?1 AND height=128",
            [magic],
        )?;
        history(&["run", "128"], false)?;
        assert_eq!(history(&[], true)?["blocked"], true);
        assert_eq!(
            cache.query_row(
                "SELECT COUNT(*) FROM n3_rechecks WHERE magic=?1",
                [magic],
                |r| r.get::<_, u32>(0)
            )?,
            64
        );
        assert_eq!(set_root(&root)?, 1);
        // Restoring the reference allows the interrupted prefix to resume.
        let second_pass = if package == "neo-rs" {
            // The old replica is now the reader. Its immutable receipt still
            // points to the first source, not to this later self-check.
            start(&mut supervisor, &replica, 128)?;
            cli(
                "--block-cache-backfill-json",
                &replica,
                &["run", "128"],
                true,
            )?
        } else {
            history(&["run", "128"], true)?
        };
        assert_eq!(second_pass["from"], 65);
        assert_eq!(second_pass["through"], 128);
        assert_eq!(history(&[], true)?["blocked"], false);
        // Model an interruption after the cache commit but before the workspace
        // transaction retired the conflict. Recovery must preserve prior proof.
        let original_reader = || {
            cache.query_row(
                "SELECT source_id FROM n3_rechecks WHERE magic=?1 AND height=128",
                [magic],
                |r| r.get::<_, String>(0),
            )
        };
        let proof_reader = original_reader()?;
        rusqlite::Connection::open(repo.db_path())?.execute(
            "INSERT INTO n3_cache_conflicts(magic,genesis,height,local_hash,local_root,live_hash,live_root,baseline)
             VALUES(?1,?2,128,?3,'old',?3,?4,2)",rusqlite::params![magic,same["genesis"].as_str().unwrap(),same["hash"].as_str().unwrap(),root])?;
        assert_eq!(history(&[], true)?["through"], 127);
        let retry = history(&["run", "128"], true)?;
        assert_eq!(retry["from"], 128);
        assert_eq!(original_reader()?, proof_reader);
        assert_eq!(history(&[], true)?["blocked"], false);
        if package == "neo-rs" {
            assert_eq!(proof_reader, replica.id);
            cli("--verify-block-cache-json", &replica, &["128"], false)?;
            let first = route(&replica, &go)?;
            if !first.status.success() {
                let error = String::from_utf8_lossy(&first.stderr);
                ensure!(error.contains("catch up"), "{error}");
                let other = route(&go, &replica)?;
                ensure!(
                    other.status.success(),
                    "{}",
                    String::from_utf8_lossy(&other.stderr)
                );
            }
            stop(&workspace, &mut supervisor, &replica.id)?;
            eprintln!("{network} verified old replica against original receipt after it became a backfill reader");
        }
        eprintln!("{network} blocked route at earlier conflict, rejected root deletion and recovered an interrupted two-store commit");
        let last = history(&["run"], true)?;
        assert_eq!(last["through"], 132);
        assert_eq!(last["remaining"], 0);
        assert!(history(&[], true)?["next"].is_null());
        assert_eq!(cli("--replica-report-json", &replica, &[], true)?, receipt);
        let covered = cli(
            "--plan-verified-replica-json",
            &rust,
            &["checked-all", package, "132"],
            true,
        )?;
        assert_eq!(covered["manifest"]["checkpoints"], 132);
        assert_eq!(covered["manifest"]["cross_client"], 132);
        assert_eq!(
            cache.query_row(
                "SELECT COUNT(*) FROM n3_checkpoints WHERE magic=?1",
                [magic],
                |r| r.get::<_, u32>(0)
            )?,
            7
        );
        eprintln!("{network} backfill rolled back at 128, resumed at 65 and checked all 132 blocks without changing the original 7 checkpoints or replica receipt");
        cli("--block-cache-witness-json", &go, &["clear"], true)?;
        assert_eq!(cli("--replica-report-json", &replica, &[], true)?, receipt);
        for n in [&go, &rust] {
            stop(&workspace, &mut supervisor, &n.id)?;
        }
        let empty = create(NodeType::NeoGo, &format!("{network}-empty"), network)?;
        assert_eq!(
            cache.execute(
                "UPDATE n3_blocks SET digest='invalid' WHERE magic=?1 AND height=19",
                [magic]
            )?,
            1
        );
        cli("--replay-blocks-json", &empty, &[], false)?;
        assert!(!workspace
            .path()
            .join("nodes")
            .join(&empty.id)
            .join("data")
            .exists());
    }
    Ok(())
}

// Keep the two freshly replayed clients at the same height until the
// membership RPCs have completed. The normal launch restores public seeds.
fn check_replayed_membership(
    workspace: &Workspace,
    supervisor: &mut ProcessSupervisor,
    go: &NodeConfig,
    rust: &NodeConfig,
    tip: &Value,
) -> Result<()> {
    use neo_nexus::{
        config::{ConfigGenerator, GenerationContext},
        node_lifecycle::{execute_node_launch, NodeLaunchRequest},
    };
    let repo = workspace.repository();
    for node in [go, rust] {
        let inputs = workspace.launch_inputs(node)?;
        let text = if node.node_type == NodeType::NeoGo {
            let mut config: serde_yaml::Value =
                serde_yaml::from_str(&ConfigGenerator::neo_go_yaml(node)?)?;
            config["ProtocolConfiguration"]["SeedList"] = serde_yaml::Value::Sequence(vec![]);
            config["ApplicationConfiguration"]["P2P"]["MinPeers"] = serde_yaml::Value::from(0);
            serde_yaml::to_string(&config)?
        } else {
            let context = GenerationContext {
                role: Some(NodeRole::Auditor),
                ..Default::default()
            };
            let mut config: toml::Value = toml::from_str(
                &ConfigGenerator::neo_rs_toml_with_context(node, None, &context)?,
            )?;
            config["p2p"]["seed_nodes"] =
                toml::Value::Array(vec![toml::Value::String("127.0.0.1:1".into())]);
            toml::to_string(&config)?
        };
        std::fs::create_dir_all(
            inputs
                .config_path
                .parent()
                .context("Missing config directory")?,
        )?;
        std::fs::write(&inputs.config_path, text)?;
        started_pid(execute_node_launch(
            repo,
            supervisor,
            NodeLaunchRequest {
                signer_registry: None,
                node,
                plan: &inputs.plan,
                log_path: inputs.log_path.clone(),
                action: LaunchAction::Start,
                managed_config: None,
            },
        ))?;
        let until = Instant::now() + Duration::from_secs(45);
        loop {
            if let Ok(count) = call_read_only_rpc(
                &node_rpc_endpoint(node),
                node.node_type.family(),
                "getblockcount",
                json!([]),
                Duration::from_secs(2),
            ) {
                ensure!(
                    count == 129,
                    "{} moved past replay height: {count}",
                    node.name
                );
                break;
            }
            if Instant::now() > until {
                let log = std::fs::read_to_string(&inputs.log_path).unwrap_or_default();
                anyhow::bail!(
                    "{} not ready: {:?}",
                    node.name,
                    log.lines().rev().take(4).collect::<Vec<_>>()
                );
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    let cli = |flag: &str, args: &[&str], exit: i32| -> Result<Value> {
        let out = Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg(flag)
            .arg(repo.db_path())
            .arg(&go.id)
            .args(args)
            .output()?;
        ensure!(
            out.status.code() == Some(exit),
            "{flag}: {} {}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    if go.network == Network::Mainnet {
        let trace = cli("--trace-execution-json", &[&rust.id, "105", "0"], 0)?;
        assert_eq!(trace["all_transaction_outputs_agree"], true, "{trace}");
        assert_eq!(trace["execution"]["compared"], 1);
    }
    let committee = call_read_only_rpc(
        &node_rpc_endpoint(go),
        go.node_type.family(),
        "getcommittee",
        json!([]),
        Duration::from_secs(3),
    )
    .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let public = committee[0]
        .as_str()
        .context("No committee")?
        .trim_start_matches("0x");
    let watch = cli("--identity-watch-json", &["add", "committee", public], 0)?;
    cli("--inspection-source-json", &["witness", &rust.id], 0)?;
    let first = cli("--check-identity-json", &[], 0)?;
    assert_eq!(first["report"]["height"], 128);
    assert_eq!(first["report"]["block_hash"], tip["hash"]);
    assert_eq!(first["report"]["entries"][0]["present"], true);
    assert_eq!(first["assessment"]["paired"], true);
    assert_eq!(first["assessment"]["state_root_verified"], true);
    let db = rusqlite::Connection::open(repo.db_path())?;
    let replace = |hash: &str| {
        db.execute("UPDATE identity_reports SET report=json_set(report,'$.block_hash',?1) WHERE node_id=?2",rusqlite::params![hash,go.id])
    };
    assert_eq!(replace(&format!("0x{:064x}", 77))?, 1);
    let issue = cli("--check-identity-json", &[], 1)?;
    assert_eq!(issue["assessment"]["sample"], "history_conflict");
    assert_eq!(issue["assessment"]["review"]["different_client"], true);
    assert_eq!(issue["assessment"]["review"]["finding"], "both_changed");
    assert_eq!(replace(tip["hash"].as_str().unwrap())?, 1);
    let recovered = cli("--check-identity-json", &[], 0)?;
    assert_eq!(recovered["changed"], true);
    assert_eq!(recovered["assessment"]["paired"], true);
    eprintln!("{} replayed height 128: Go + Rust committee and state root matched, independently checked conflicting retained hash and recovered",go.network);
    cli("--inspection-source-json", &["clear-witness"], 0)?;
    cli(
        "--identity-watch-json",
        &["remove", watch["watch_ids"][0].as_str().unwrap()],
        0,
    )?;
    for node in [go, rust] {
        stop(workspace, supervisor, &node.id)?;
    }
    Ok(())
}
// Use an isolated loopback reader to inject a disagreement without changing
// either live client's state. Only height 130 differs, the batch ends at 132.
fn divergent_reader(
    source: &NodeConfig,
    port: u16,
    tip: &Value,
) -> Result<tokio::runtime::Runtime> {
    use axum::{routing::post, Json, Router};
    let mut samples = std::collections::BTreeMap::new();
    for h in 128_u64..=132 {
        let query = |method: &str| {
            call_read_only_rpc(
                &node_rpc_endpoint(source),
                source.node_type.family(),
                method,
                json!([h]),
                Duration::from_secs(4),
            )
            .map_err(|e| anyhow::anyhow!("{e:?}"))
        };
        let hash = query("getblockhash")?;
        let mut root = query("getstateroot")?;
        ensure!(
            root["index"] == h && root["roothash"].is_string(),
            "source has no state at {h}"
        );
        if h == 130 {
            root["roothash"] = json!(format!("0x{}", "aa".repeat(32)));
        }
        samples.insert(h, (hash, root));
    }
    let tip = tip.clone();
    let app = Router::new().route(
        "/",
        post(move |Json(req): Json<Value>| {
            let h = req["params"][0].as_u64().unwrap_or_default();
            let result = match req["method"].as_str() {
                Some("getversion") => json!({"protocol":{"network":tip["magic"]}}),
                Some("getblockcount") => json!(133),
                Some("getblockhash") if h == 0 => tip["genesis"].clone(),
                Some("getblockhash") => samples.get(&h).map(|s| s.0.clone()).unwrap_or_default(),
                Some("getstateroot") => samples.get(&h).map(|s| s.1.clone()).unwrap_or_default(),
                _ => Value::Null,
            };
            async move { Json(json!({"id":req["id"],"jsonrpc":"2.0","result":result})) }
        }),
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Ok::<_, std::io::Error>(())
    })?;
    Ok(runtime)
}
