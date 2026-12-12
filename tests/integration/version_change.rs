//! A real validator reuses the same chain across a stopped executable change.
//! Do not run the old binary on the newer store after testing the undo operation.
use super::{launch, started_pid, stop, LaunchAction, ProcessSupervisor, Workspace};
use anyhow::{ensure, Context, Result};
use neo_nexus::{
    chain_state::call_read_only_rpc,
    roles::PrivateNetworkTemplate,
    rpc_health::node_rpc_endpoint,
    runtime::{RuntimeInstallation, RuntimePlatform},
    snapshots::sha256_file,
    types::NodeType,
};
use serde_json::{json, Value};
use std::{path::PathBuf, process::Command, time::Duration};

#[test]
#[ignore = "requires two different neo-go binaries and a temporary single-validator chain"]
fn live_private_version_switch() -> Result<()> {
    // Match the real Windows entry point: a test runner is not itself the
    // console-interrupt helper. A forced stop can lose unflushed blocks.
    #[cfg(windows)]
    neo_nexus::supervisor::configure_console_shutdown(PathBuf::from(env!(
        "CARGO_BIN_EXE_neo-nexus"
    )));
    let workspace = Workspace::new()?;
    let repo = workspace.repository();
    let register = |var: &str, id: &str, version: &str| -> Result<RuntimeInstallation> {
        let binary_path =
            PathBuf::from(std::env::var_os(var).with_context(|| format!("set {var}"))?)
                .canonicalize()?;
        let (sha256, bytes) = sha256_file(&binary_path)?;
        let package = RuntimeInstallation {
            package_id: id.into(),
            label: id.into(),
            version: version.into(),
            binary_path,
            sha256,
            bytes,
            node_type: NodeType::NeoGo,
            platform: RuntimePlatform::current(),
            signature_verified: false,
            signer_public_key: None,
            installed_at_unix: 1,
        };
        repo.upsert_runtime_installation(&package)?;
        Ok(package)
    };
    let old = register("NEONEXUS_TEST_NEO_GO_117", "go-old", "0.117.0")?;
    let new = register("NEONEXUS_TEST_NEO_GO", "go-next", "0.122.0")?;
    ensure!(old.sha256 != new.sha256, "Use two distinct builds.");
    let node = repo
        .create_private_lab(
            &workspace.path().join("nodes"),
            PrivateNetworkTemplate::SingleValidator,
            &old,
        )?
        .remove(0);
    let cli = |args: &[&str], success: bool| -> Result<Value> {
        let out = Command::new(env!("CARGO_BIN_EXE_neo-nexus"))
            .arg("--node-version-json")
            .arg(repo.db_path())
            .arg(&node.id)
            .args(args)
            .output()?;
        ensure!(
            out.status.success() == success,
            "{args:?} {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(if success {
            serde_json::from_slice(&out.stdout)?
        } else {
            Value::Null
        })
    };
    let hash = |height: u64| {
        call_read_only_rpc(
            &node_rpc_endpoint(&node),
            node.node_type.family(),
            "getblockhash",
            json!([height]),
            Duration::from_secs(3),
        )
        .map_err(|e| anyhow::anyhow!("{e:?}"))
    };
    let mut supervisor = ProcessSupervisor::default();
    started_pid(launch(&workspace, &mut supervisor, &node, LaunchAction::Start)?.0)?;
    let height = super::route_recovery::wait_for_common_tip(std::slice::from_ref(&node), 2)?;
    let original = hash(height)?;
    ensure!(original.is_string());
    assert_eq!(cli(&["plan", "go-next"], true)?["requires_stop"], true);
    cli(&["apply", "go-next"], false)?;
    let exit = stop(&workspace, &mut supervisor, &node.id)?;
    eprintln!("{}", exit.operator_summary());
    ensure!(
        exit.graceful && !exit.forced && exit.exit_code == Some(0),
        "Unclean validator shutdown"
    );
    assert_eq!(cli(&["apply", "go-next"], true)?["running"], false);
    let changed = repo.node_by_name_or_id(&node.id)?;
    assert_eq!(changed.binary_path, new.binary_path);
    assert_eq!(changed.args, node.args);
    started_pid(launch(&workspace, &mut supervisor, &changed, LaunchAction::Start)?.0)?;
    let tip =
        super::route_recovery::wait_for_common_tip(std::slice::from_ref(&changed), height + 1)?;
    assert_eq!(hash(height)?, original);
    let exit = stop(&workspace, &mut supervisor, &node.id)?;
    eprintln!("{}", exit.operator_summary());
    ensure!(
        exit.graceful && !exit.forced && exit.exit_code == Some(0),
        "Unclean validator shutdown"
    );
    assert_eq!(
        cli(&["plan-rollback"], true)?["target"]["package_id"],
        "go-old"
    );
    assert_eq!(cli(&["rollback"], true)?["running"], false);
    let report = cli(&[], true)?;
    assert_eq!(report["changes"][0]["operation"], "rollback");
    assert_eq!(report["changes"][1]["current"], false);
    assert_eq!(report["pin"]["reason"], "rollback");
    assert_eq!(cli(&["unpin"], true)?["pinned"], false);
    assert_eq!(cli(&["pin"], true)?["pinned"], true);
    assert_eq!(repo.node_by_name_or_id(&node.id)?, node);
    eprintln!("Preserved block {height} {original}. New client reached {tip}. Restored the old binding offline.");
    Ok(())
}
