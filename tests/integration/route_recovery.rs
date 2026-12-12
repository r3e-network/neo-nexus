//! Exercise real block production, checkpointing and recovery without external peers.
use super::{launch, started_pid, stop, LaunchAction, ProcessSupervisor, Workspace};
use anyhow::{ensure, Context, Result};
use neo_nexus::{
    chain_state::call_read_only_rpc,
    roles::PrivateNetworkTemplate,
    rpc_health::node_rpc_endpoint,
    runtime::{RuntimeInstallation, RuntimePlatform},
    snapshots::sha256_file,
    supervisor::process_is_live,
    types::{NodeConfig, NodeType},
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

pub(super) fn wait_for_common_tip(nodes: &[NodeConfig], minimum: u64) -> Result<u64> {
    let deadline = Instant::now() + Duration::from_secs(90);
    loop {
        let counts = nodes
            .iter()
            .map(|node| {
                call_read_only_rpc(
                    &node_rpc_endpoint(node),
                    node.node_type.family(),
                    "getblockcount",
                    json!([]),
                    Duration::from_secs(1),
                )
                .ok()
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
            })
            .collect::<Vec<_>>();
        if counts[0] > minimum && counts.iter().all(|c| *c == counts[0]) {
            return Ok(counts[0] - 1);
        }
        ensure!(
            Instant::now() < deadline,
            "Waiting for block {minimum}. Counts {counts:?}"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
#[ignore = "requires NEONEXUS_TEST_NEO_GO and four local validator processes"]
fn live_private_route_recovery() -> Result<()> {
    let binary = PathBuf::from(
        std::env::var_os("NEONEXUS_TEST_NEO_GO").context("set NEONEXUS_TEST_NEO_GO")?,
    )
    .canonicalize()?;
    let (sha256, bytes) = sha256_file(&binary)?;
    let runtime = RuntimeInstallation {
        package_id: "live-go".into(),
        label: "Local neo-go".into(),
        version: "live-test".into(),
        node_type: NodeType::NeoGo,
        platform: RuntimePlatform::current(),
        binary_path: binary,
        bytes,
        sha256,
        signature_verified: false,
        signer_public_key: None,
        installed_at_unix: 1,
    };
    let workspace = Workspace::new()?;
    let repo = workspace.repository();
    let mut supervisor = ProcessSupervisor::default();
    let nodes = repo.create_private_lab(
        &workspace.path().join("nodes"),
        PrivateNetworkTemplate::FourValidators,
        &runtime,
    )?;
    for node in &nodes {
        let (outcome, _) = launch(&workspace, &mut supervisor, node, LaunchAction::Start)?;
        started_pid(outcome)?;
    }
    let cli = |flag: &str, args: &[&str], success: bool| -> Result<Value> {
        let out = Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg(flag)
            .arg(repo.db_path())
            .args(args)
            .output()?;
        ensure!(
            out.status.success() == success,
            "{flag} returned {} {} {}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(if success {
            serde_json::from_slice(&out.stdout)?
        } else {
            Value::Null
        })
    };
    let (offline, witness, target) = (&nodes[0].id, &nodes[1].id, &nodes[2].id);
    let height = wait_for_common_tip(&nodes, 2)?;
    let witnesses = cli("--consensus-witnesses-json", &[witness, "2", "2"], true)?;
    assert_eq!(witnesses["blocks"].as_array().unwrap().len(), 2);
    assert_eq!(witnesses["validators"].as_array().unwrap().len(), 4);
    assert!(witnesses["selected_key"].is_string());
    for block in witnesses["blocks"].as_array().unwrap() {
        assert_eq!(block["required"], 3);
        assert_eq!(block["included"].as_array().unwrap().len(), 3);
    }
    eprintln!("Verified two linked dBFT headers, each with three of four signatures");
    let audit = cli("--audit-blocks-json", &[witness, target, "1", "2"], true)?;
    assert_eq!(audit["matched"], 2);
    assert_eq!(audit["verified"], true);
    eprintln!("Live range audit verified both blocks 1 and 2");
    assert_eq!(cli("--audit-progress-json", &[witness], true)?, json!([]));
    let sample = cli("--run-audit-json", &[witness, target], true)?;
    let progress = cli("--audit-progress-json", &[target], true)?;
    assert_eq!(progress[0]["last_height"], sample["through"]);
    assert_eq!(progress[0]["remaining"], 0);
    assert_eq!(sample["verified"], true);
    eprintln!(
        "Saved live progress through {} with no missing heights",
        sample["through"]
    );
    let before = cli(
        "--switch-read-route-json",
        &["team", witness, offline],
        true,
    )?;
    assert_eq!(before["node_id"], *offline);
    assert!(before["height"].as_u64().unwrap() >= height);
    let guard = cli("--guard-read-route-json", &["team", offline, witness], true)?;
    assert!(guard["guard"]["standby_id"].is_null());
    let hash = cli("--routed-rpc-json", &["team", "getblockhash", "[1]"], true)?;
    assert!(hash.as_str().is_some_and(|h| h.len() >= 64));
    let checked = cli("--route-query-json", &["team", "getstateroot", "[1]"], true)?;
    assert_eq!(checked["witness"], *witness);
    assert_eq!(checked["assurance"], "paired_indexed");
    assert_eq!(checked["result"]["index"], 1);
    assert_eq!(cli("--route-incidents-json", &["team"], true)?, json!([]));
    let before = cli("--unguard-read-route-json", &["team", offline], true)?;
    eprintln!("Two live validators agreed on the indexed block hash and state root reply");
    wait_for_common_tip(&nodes, 2)?;
    cli(
        "--create-guarded-route-json",
        &["paired", offline, witness],
        true,
    )?;
    let preview = cli(
        "--plan-route-handoff-json",
        &["paired", offline, witness],
        true,
    )?;
    assert_eq!(preview["witness"]["id"], *offline);
    let switched = cli(
        "--handoff-read-route-json",
        &["paired", offline, witness],
        true,
    )?;
    assert_eq!(switched["guard"]["witness_id"], *offline);
    let reply = cli(
        "--route-query-json",
        &["paired", "getblockhash", "[1]"],
        true,
    )?;
    assert_eq!(reply["target"], *witness);
    assert_eq!(reply["witness"], *offline);
    assert_eq!(reply["result"], hash);
    assert_eq!(reply["assurance"], "paired_indexed");
    let balance = cli(
        "--route-balance-json",
        &["paired", "NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v"],
        true,
    )?;
    assert_eq!(balance["assurance"], "paired_stable_tip");
    assert_eq!(balance["result"]["neo"], "0");
    assert_eq!(balance["result"]["gas"], "0");
    let governance = cli("--route-governance-json", &["paired"], true)?;
    assert_eq!(governance["witness"], *offline);
    assert_eq!(
        governance["result"]["next_validators"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    eprintln!(
        "Confirmed NEO and GAS balances and four next validators through the protected route"
    );
    cli("--remove-read-route-json", &["paired", witness], true)?;
    eprintln!("Swapped two live validators without an unguarded read or restart");
    let source = &nodes[3].id;
    for _ in 0..2 {
        cli("--cache-blocks-json", &[source, "1"], true)?;
    }
    let cache = rusqlite::Connection::open(workspace.path().join("n3-blocks.sqlite3"))?;
    let tamper = |h: u32, value: &str| {
        cache.execute(
            "UPDATE n3_checkpoints SET root=?2 WHERE height=?1",
            rusqlite::params![h, value],
        )
    };
    let root = |h: u32| {
        cache.query_row(
            "SELECT root FROM n3_checkpoints WHERE height=?1",
            [h],
            |row| row.get::<_, String>(0),
        )
    };
    let saved = root(2)?;
    let bad = format!("0x{}", "ff".repeat(32));
    assert_eq!(tamper(2, &bad)?, 1);
    cli("--routed-rpc-json", &["team", "getblockcount"], false)?;
    assert_eq!(tamper(2, &saved)?, 1);
    cli("--routed-rpc-json", &["team", "getblockcount"], true)?;
    let old = root(1)?;
    assert_eq!(tamper(1, &bad)?, 1);
    cli("--run-cache-review-json", &[offline], false)?;
    cli("--run-cache-review-json", &[witness], false)?;
    let blocked = cli("--block-cache-review-json", &[offline], true)?;
    assert_eq!(blocked["blocked"], true);
    assert_eq!(blocked["issues"][0]["height"], 1);
    assert_eq!(blocked["issues"][0]["problem"], "different_state");
    assert_eq!(blocked["corroboration"]["finding"], "live_pair_agrees");
    assert_eq!(blocked["corroboration"]["is_original_source"], true);
    assert_eq!(blocked["independent_matches"], 1);
    assert_eq!(tamper(1, &old)?, 1);
    cli("--routed-rpc-json", &["team", "getblockcount"], false)?;
    cli("--run-cache-review-json", &[offline], true)?;
    cli("--routed-rpc-json", &["team", "getblockcount"], true)?;
    eprintln!("A live tip match did not clear a historical conflict. Reads resumed only after rechecking block 1.");
    let recovery = ["team", offline, witness, target];
    cli("--recover-read-route-json", &recovery, false)?;
    let stopped = stop(&workspace, &mut supervisor, offline)?;
    assert!(!process_is_live(stopped.pid));
    cli("--routed-rpc-json", &["team", "getblockcount"], false)?;
    cli(
        "--recover-read-route-json",
        &["team", offline, witness, witness],
        false,
    )?;
    assert_eq!(cli("--read-routes-json", &[], true)?[0], before);
    let height = wait_for_common_tip(&nodes[1..], before["height"].as_u64().unwrap() + 1)?;
    cli("--recover-read-route-json", &recovery, false)?;
    assert_eq!(cli("--read-routes-json", &[], true)?[0], before);
    cli("--run-cache-review-json", &[witness], true)?;
    let after = cli("--recover-read-route-json", &recovery, true)?;
    let next = cli("--run-audit-json", &[target, witness], true)?;
    let records = cli("--audit-progress-json", &[witness], true)?;
    assert_eq!(records.as_array().unwrap().len(), 1);
    assert_eq!(records[0]["last_height"], next["through"]);
    assert!(next["through"].as_u64().unwrap() >= height);
    assert_eq!(records[0]["remaining"], 0);
    assert_eq!(after["node_id"], *target);
    assert_eq!(after["genesis"], before["genesis"]);
    assert!(after["height"].as_u64().unwrap() >= height);
    let count = cli("--routed-rpc-json", &["team", "getblockcount"], true)?;
    assert!(count.as_u64().unwrap() > height);
    eprintln!(
        "Verified recovery from block {} to {}. Routed block count {count}",
        before["height"], after["height"]
    );
    wait_for_common_tip(&nodes[1..], height)?;
    cli(
        "--create-guarded-route-json",
        &["dual", target, witness],
        true,
    )?;
    cli(
        "--block-cache-witness-json",
        &[target, "set", witness],
        true,
    )?;
    let run =
        |limit: &str, ok: bool| cli("--block-cache-backfill-json", &[target, "run", limit], ok);
    let progress = || cli("--block-cache-backfill-json", &[source], true);
    let query = |ok: bool| cli("--route-query-json", &["dual", "getblockhash", "[1]"], ok);
    assert_eq!(tamper(1, &bad)?, 1);
    assert_eq!(tamper(2, &bad)?, 1);
    run("2", false)?;
    assert_eq!(progress()?["conflict_heights"], json!([1, 2]));
    assert_eq!(tamper(1, &old)?, 1);
    let partial = run("1", true)?;
    assert_eq!(partial["through"], 1);
    assert_eq!(partial["blocked"], true);
    assert_eq!(partial["first_conflict"]["height"], 2);
    assert_eq!(tamper(2, &saved)?, 1);
    // Even with the local bytes restored and all readers in agreement, a
    // normal sample cannot substitute for a successful dual-reader retry.
    cli("--run-cache-review-json", &[witness], false)?;
    let gate = cli("--block-cache-review-json", &[witness], true)?;
    assert_eq!(gate["issues"], json!([]));
    assert_eq!(gate["network_conflict"]["height"], 2);
    assert_eq!(gate["blocked"], true);
    cli("--routed-rpc-json", &["team", "getblockcount"], false)?;
    cli(
        "--plan-route-handoff-json",
        &["dual", target, witness],
        false,
    )?;
    query(false)?;
    assert_eq!(progress()?["conflict_heights"], json!([2]));
    assert_eq!(run("2", true)?["blocked"], false);
    assert_eq!(progress()?["conflict_heights"], json!([]));
    assert_eq!(query(true)?["result"], hash);
    cli("--routed-rpc-json", &["team", "getblockcount"], true)?;
    cli(
        "--plan-route-handoff-json",
        &["dual", target, witness],
        true,
    )?;
    cli("--remove-read-route-json", &["dual", target], true)?;
    eprintln!("Rechecked two historical conflicts independently. Guarded and single reads resumed only after both held heights passed.");
    cli("--remove-read-route-json", &["team", offline], false)?;
    cli("--remove-read-route-json", &["team", target], true)?;
    assert_eq!(cli("--read-routes-json", &[], true)?, json!([]));
    for node in &nodes[1..] {
        let stopped = stop(&workspace, &mut supervisor, &node.id)?;
        assert!(!process_is_live(stopped.pid));
    }
    Ok(())
}
