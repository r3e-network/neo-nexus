use super::*;
use crate::{
    config::{ConfigGenerator, GenerationContext, RuntimeConfigProfile},
    roles::NodeRole,
    runtime::{RuntimeInstallation, RuntimePackageManager, RuntimePlatform},
    types::{node_workspace_path, NodeType},
};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
    process::{Command, Stdio},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub node: NodeConfig,
    pub tip: Tip,
    pub package: RuntimeInstallation,
    pub(super) role: Option<NodeRole>,
    pub(super) profile: Option<RuntimeConfigProfile>,
}

fn destination(repo: &Repository, node: &NodeConfig) -> Result<PathBuf> {
    let root = repo
        .db_path()
        .parent()
        .context("Missing workspace")?
        .join("nodes");
    let dir = node_workspace_path(&root, &node.id)?;
    let target = dir.join("data");
    for path in [&root, &dir] {
        match path_entry_state(path)? {
            PathEntryState::Missing | PathEntryState::Directory => {}
            _ => anyhow::bail!("Invalid node directory"),
        }
    }
    match path_entry_state(&target)? {
        PathEntryState::Missing => {}
        _ => anyhow::bail!("已有链数据，回放仅适用于尚未启动且没有链数据目录的新节点。"),
    }
    Ok(target)
}

pub(crate) fn prepare(repo: &Repository, node: &NodeConfig, height: Option<u32>) -> Result<Plan> {
    ensure!(
        matches!(node.node_type, NodeType::NeoGo | NodeType::NeoRs),
        "请选择 neo-go 或 neo-rs 节点。"
    );
    ensure!(
        node.status.is_stopped() && node.pid.is_none() && node.args.is_empty(),
        "请使用已停止、无自定义参数的节点。"
    );
    destination(repo, node)?;
    let role = repo.load_node_role(&node.id)?;
    let profile = repo.lab_profile(&node.id)?;
    ensure!(
        !role.is_some_and(NodeRole::requires_signer)
            && repo.load_node_signer_key(&node.id)?.is_none()
            && !profile.as_ref().is_some_and(|p| p.consensus_enabled),
        "回放仅适用于没有签名职责的节点。"
    );
    let magic = network(repo, node)?;
    require_cache_database(repo, "当前网络没有缓存，请先在运行中的节点上缓存区块。")?;
    let tip =
        tip_at(&reader(repo)?, magic, height.unwrap_or(u32::MAX))?.context("当前网络尚无缓存。")?;
    ensure!(
        tip.height > 0 && tip.height < u32::MAX && height.is_none_or(|h| h == tip.height),
        "所选高度未缓存或只有创世块。"
    );
    ensure!(
        public_genesis(node).is_none_or(|g| g == tip.genesis),
        "Unexpected cached genesis"
    );
    let package = repo
        .list_runtime_installations()?
        .into_iter()
        .find(|p| {
            p.node_type == node.node_type
                && p.version == node.runtime_version
                && p.binary_path == node.binary_path
                && p.platform == RuntimePlatform::current()
        })
        .context("请先绑定本机已安装的对应运行版本。")?;
    Ok(Plan {
        node: node.clone(),
        tip,
        package,
        role,
        profile,
    })
}

fn write_acc(db: &Connection, tip: &Tip, out: &mut impl Write) -> Result<()> {
    // N3 range dump. Both importers understand start, count and a series
    // of little-endian length-prefixed raw blocks.
    out.write_all(&0u32.to_le_bytes())?;
    out.write_all(&(tip.height + 1).to_le_bytes())?;
    let mut parent = None;
    let mut total = 0;
    let mut txs = 0;
    let mut query=db.prepare("SELECT height,hash,payload,digest FROM n3_blocks WHERE magic=?1 AND height<=?2 ORDER BY height")?;
    let mut rows = query.query(params![tip.magic, tip.height])?;
    for h in 0..=tip.height {
        let row = rows.next()?.context("Missing cached block")?;
        let hash: String = row.get(1)?;
        let raw: Vec<u8> = row.get(2)?;
        ensure!(
            row.get::<_, u32>(0)? == h
                && (h != 0 || hash == tip.genesis)
                && (h != tip.height || hash == tip.hash)
                && row.get::<_, String>(3)? == sha256_hex(&raw),
            "Cache integrity mismatch at block {h}"
        );
        let (next, n) = checked(&raw, h, &hash, tip.magic, parent.as_ref())
            .with_context(|| format!("Invalid cached block {h}"))?;
        parent = Some(next);
        total += raw.len() as u64;
        txs += n as u64;
        out.write_all(&(raw.len() as u32).to_le_bytes())?;
        out.write_all(&raw)?;
    }
    ensure!(
        total == tip.bytes && txs == tip.transactions,
        "Cache totals changed"
    );
    out.flush()?;
    Ok(())
}

fn import(plan: &Plan, dir: &Path) -> Result<PathBuf> {
    let ctx = GenerationContext {
        role: plan.role,
        ..Default::default()
    };
    let node = &plan.node;
    let mut command = Command::new(node.binary_path.canonicalize()?);
    match node.node_type {
        NodeType::NeoGo => {
            fs::write(
                dir.join("replay.yml"),
                ConfigGenerator::neo_go_yaml_with_context(node, plan.profile.as_ref(), &ctx)?,
            )?;
            command.args([
                "db",
                "restore",
                "--config-file",
                "replay.yml",
                "--in",
                "blocks.acc",
            ]);
        }
        NodeType::NeoRs => {
            fs::write(
                dir.join("replay.toml"),
                ConfigGenerator::neo_rs_toml_with_context(node, plan.profile.as_ref(), &ctx)?,
            )?;
            command.args([
                "--config",
                "replay.toml",
                "--import-acc",
                "blocks.acc",
                "--import-only",
            ]);
        }
        _ => anyhow::bail!("Unsupported replay client"),
    };
    crate::child_environment::scrub_control_plane_environment(&mut command);
    for (name, _) in std::env::vars_os() {
        let key = name.to_string_lossy().to_ascii_uppercase();
        if key.starts_with("NEO_") || key.starts_with("NEOGO_") || key.starts_with("NEO_GO_") {
            command.env_remove(name);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let log = dir.join("replay.log");
    let file = fs::File::create_new(&log)?;
    RuntimePackageManager::verify_installation(&plan.package)?;
    let mut child = command
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file)
        .spawn()?;
    let start = Instant::now();
    let result = loop {
        match child.try_wait() {
            Ok(Some(exit)) => break exit,
            Ok(None) if start.elapsed() < Duration::from_secs(1800) => {
                std::thread::sleep(Duration::from_millis(80))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                anyhow::bail!("Replay did not finish within 30 minutes or could not be monitored")
            }
        }
    };
    if !result.success() {
        let detail = crate::logs::LogReader::snapshot(&log, 4096)
            .map(|s| crate::redaction::redact_multiline(&s.lines.join("\n")))
            .unwrap_or_default();
        anyhow::bail!("Offline replay failed ({result}). {detail}")
    }
    let data = crate::snapshots::resolve_node_data_dir(node, dir);
    ensure!(
        !dir.join("data").is_symlink()
            && !data.is_symlink()
            && chain_database_file_exists(&data.join("CURRENT"))?,
        "Client did not create the expected chain database"
    );
    // neo-rs keeps historical roots under data/Plugins, alongside the chain DB.
    // Publish both stores in one rename so a restart can verify the entire range.
    Ok(dir.join("data"))
}

pub(super) fn stage_data(repo: &Repository, plan: &Plan, dir: &Path) -> Result<PathBuf> {
    let mut output = BufWriter::new(fs::File::create_new(dir.join("blocks.acc"))?);
    write_acc(&reader(repo)?, &plan.tip, &mut output)?;
    drop(output);
    import(plan, dir)
}

pub(crate) fn restore(repo: &Repository, plan: &Plan) -> Result<Tip> {
    let target = destination(repo, &plan.node)?;
    let parent = target.parent().context("Missing destination parent")?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix(".replay-")
        .tempdir_in(parent)?;
    let data = stage_data(repo, plan, stage.path())?;
    repo.publish_replay(|| {
        let current = repo.node_by_name_or_id(&plan.node.id)?;
        ensure!(
            prepare(repo, &current, Some(plan.tip.height))? == *plan,
            "Node, installation or checkpoint changed during replay"
        );
        fs::rename(&data, &target)?;
        Ok(())
    })?;
    let _ = journal(
        repo,
        &plan.node,
        EventKind::BlockCacheReplayed,
        format!(
            "{} replayed {} through {} ({}). Verify after launch.",
            plan.node.node_type, plan.tip.magic, plan.tip.height, plan.tip.hash
        ),
    );
    Ok(plan.tip.clone())
}
