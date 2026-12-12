//! Explicit opt-in only. Opens real public P2P connections and separate
//! temporary stores. The supervisor owns every child even on early returns.
use super::{launch, started_pid, stop, LaunchAction, ProcessSupervisor, Workspace};
use anyhow::{ensure, Context, Result};
use neo_nexus::{
    chain_state::call_read_only_rpc,
    port_planner::plan_available_node_ports,
    roles::NodeRole,
    rpc_health::node_rpc_endpoint,
    supervisor::process_is_live,
    types::{Network, NewNode, NodeType},
};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

#[test]
#[ignore = "needs public P2P access, NEONEXUS_TEST_NEO_GO and NEONEXUS_TEST_NEO_RS with RocksDB"]
fn live_n3_public_networks() -> Result<()> {
    let runtime = |name: &str| -> Result<PathBuf> {
        let path = PathBuf::from(std::env::var_os(name).with_context(|| format!("set {name}"))?)
            .canonicalize()?;
        ensure!(path.is_file(), "{name} must name a local executable");
        Ok(path)
    };
    let go = runtime("NEONEXUS_TEST_NEO_GO")?;
    let rs = runtime("NEONEXUS_TEST_NEO_RS")?;
    let workspace = Workspace::new()?;
    let repo = workspace.repository();
    let mut supervisor = ProcessSupervisor::default();
    let mut nodes = Vec::new();
    for network in [Network::Mainnet, Network::Testnet] {
        for (node_type, binary_path) in [(NodeType::NeoGo, &go), (NodeType::NeoRs, &rs)] {
            let ports = plan_available_node_ports(&nodes, None, 40332, false)?;
            let node = repo.create_node(NewNode {
                name: format!("{network}-{node_type}"),
                node_type,
                network,
                binary_path: binary_path.clone(),
                runtime_version: "live-test".into(),
                storage_engine: node_type.default_storage_engine(),
                args: vec![],
                rpc_port: ports.rpc_port,
                p2p_port: ports.p2p_port,
                ws_port: None,
            })?;
            if node_type == NodeType::NeoRs {
                repo.set_node_role(&node.id, Some(NodeRole::State))?;
            }
            let (outcome, _) = launch(&workspace, &mut supervisor, &node, LaunchAction::Start)?;
            started_pid(outcome)?;
            nodes.push(workspace.stored(&node.id)?);
        }
    }

    let deadline = Instant::now() + Duration::from_secs(120);
    let mut counts = [0; 4];
    loop {
        for (i, node) in nodes.iter().enumerate() {
            ensure!(
                node.pid.is_some_and(process_is_live),
                "{} exited during sync",
                node.name
            );
            counts[i] = call_read_only_rpc(
                &node_rpc_endpoint(node),
                node.node_type.family(),
                "getblockcount",
                json!([]),
                Duration::from_secs(2),
            )
            .ok()
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        }
        // Historical block 5209 catches a regression in public replay rules.
        if counts[0] > 5209 && counts.iter().all(|&n| n > 500) {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "Timed out waiting for block counts (MainNet Go/Rust, TestNet Go/Rust) {counts:?}"
        );
        std::thread::sleep(Duration::from_secs(2));
    }
    eprintln!("Block counts (MainNet Go/Rust, TestNet Go/Rust) {counts:?}");
    let compare = |a: usize, b: usize| {
        Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--compare-nodes-json")
            .arg(repo.db_path())
            .args([nodes[a].id.as_str(), nodes[b].id.as_str(), "500"])
            .output()
    };
    for (a, b, magic) in [(0, 1, 860_833_102), (2, 3, 894_710_606)] {
        let output = compare(a, b)?;
        ensure!(
            output.status.success(),
            "comparison failed {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let report: Value = serde_json::from_slice(&output.stdout)?;
        assert_eq!(report["verdict"], "verified");
        assert_eq!(report["height"], 500);
        assert_eq!(report["network_id"], magic);
        assert_eq!(report["left"]["state_root"], report["right"]["state_root"]);
        let mut reports = Vec::new();
        for index in [a, b] {
            let output = Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
                .arg("--consensus-witnesses-json")
                .arg(repo.db_path())
                .args([nodes[index].id.as_str(), "3", "500"])
                .output()?;
            ensure!(
                output.status.success(),
                "{} consensus check failed {}",
                nodes[index].name,
                String::from_utf8_lossy(&output.stderr)
            );
            let evidence: Value = serde_json::from_slice(&output.stdout)?;
            assert_eq!(evidence["network_id"], magic);
            assert_eq!(evidence["blocks"].as_array().unwrap().len(), 3);
            assert!(!evidence["validators"].as_array().unwrap().is_empty());
            reports.push(evidence);
        }
        assert_eq!(reports[0]["blocks"], reports[1]["blocks"]);
        assert_eq!(reports[0]["validators"], reports[1]["validators"]);
        eprintln!(
            "{} Go and Rust RPC both verified witness inclusion at 498 through 500",
            nodes[a].network
        );
        let range = Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--audit-blocks-json")
            .arg(repo.db_path())
            .args([nodes[a].id.as_str(), nodes[b].id.as_str(), "437", "500"])
            .output()?;
        ensure!(
            range.status.success(),
            "{} range check failed {} {}",
            nodes[a].network,
            String::from_utf8_lossy(&range.stdout),
            String::from_utf8_lossy(&range.stderr)
        );
        let window: Value = serde_json::from_slice(&range.stdout)?;
        assert_eq!(window["verified"], true);
        assert_eq!(window["matched"], 64);
        assert_eq!(
            window["sampled_heights"],
            json!((437..=500).collect::<Vec<_>>())
        );
        assert_eq!(window["focus"]["network_id"], magic);
        eprintln!(
            "{} verified 64 consecutive Go/Rust block hashes and roots (437 through 500)",
            nodes[a].network
        );
    }
    let mixed = compare(0, 3)?;
    assert!(!mixed.status.success());
    assert!(String::from_utf8_lossy(&mixed.stderr).contains("same chain family and network"));
    for node in nodes {
        let stopped = stop(&workspace, &mut supervisor, &node.id)?;
        assert!(!process_is_live(stopped.pid));
    }
    Ok(())
}
