use super::*;
use crate::web::node_form::{DraftOutcome, NodeDraft};

pub(super) fn listeners(
    state: &WebState,
    snapshot: &Snapshot,
    intent: &Intent,
) -> Result<(Operation, String)> {
    let node = &snapshot.node;
    ensure!(
        state
            .engine_state()
            .repository
            .lab_profile(&node.id)?
            .is_none(),
        "私链成员的端口由整组拓扑管理。"
    );
    let seed = node.node_type == NodeType::NeoRs
        && matches!(node.args.as_slice(),[flag,value] if flag=="--seed" && value.parse::<std::net::SocketAddr>().is_ok_and(|addr|addr.ip().is_loopback()&&addr.port()!=0));
    ensure!(
        node.args.is_empty() || seed,
        "已有自定义启动参数，可能覆盖端口设置。请在节点网络页核对。"
    );
    let mut draft = NodeDraft::from_node(node);
    draft.rpc_configured = "1".into();
    let change = if intent.action == RpcOff {
        ensure!(intent.value.trim().is_empty(), "关闭 RPC 无需指定端口。");
        ensure!(
            node.rpc_port != 0 || node.ws_port.is_some(),
            "RPC 和 WebSocket 已关闭。"
        );
        ensure!(
            snapshot.role != Some(NodeRole::RpcApi),
            "请先将 RPC API 职责改为普通节点。"
        );
        let repo = state.engine_state().repository;
        ensure!(
            repo.witnessed_cache_network(&node.id)?.is_none(),
            "请先切换或解除区块库见证，再关闭 RPC。"
        );
        ensure!(
            !repo
                .backfill_jobs()?
                .iter()
                .any(|job| job.source_id == node.id),
            "本节点是历史补验来源，请先停止区块库补验，再关闭 RPC。"
        );
        let subjects = repo.inspection_dependents(&node.id)?;
        ensure!(
            subjects.is_empty(),
            "本节点正在提供巡检数据。请先为以下节点切换或解除巡检来源或身份见证。\n{}",
            crate::core::inspection::affected(&subjects)
        );
        let impact = match repo.inspection_source(&node.id)? {
            Some(s) => format!(
                "仅依赖本机 RPC 的查询将不可用。独立巡检来源保持为 {}。",
                s.name
            ),
            None if node.node_type.family() == crate::types::ChainFamily::NeoN3
                && node.network == crate::types::Network::Private =>
            {
                "依赖本机 RPC 的查询和巡检将不可用。若需独立巡检，请在关闭前先绑定同链来源。".into()
            }
            None => "依赖本节点 RPC 的查询和巡检将不可用。".into(),
        };
        draft.enable_rpc = "0".into();
        draft.rpc_port.clear();
        draft.ws_port.clear();
        format!(
            "关闭托管 RPC 和 WebSocket。原 RPC 端口 {}，WebSocket {}。{impact}",
            node.rpc_port,
            node.ws_port.map_or("未设置".into(), |p| p.to_string())
        )
    } else {
        let raw = intent.value.trim();
        ensure!(
            raw.bytes().all(|c| c.is_ascii_digit()),
            "请明确指定一个 1 到 65535 的端口。"
        );
        let port = raw
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .context("请明确指定一个 1 到 65535 的端口。")?;
        let change = if intent.action == RpcPort {
            ensure!(node.rpc_port != port, "RPC 端口未变化。");
            ensure!(
                node.node_type != NodeType::NeoRs
                    || !snapshot.role.is_some_and(NodeRole::requires_signer),
                "neo-rs 签名职责要求关闭 RPC。请先切换到普通节点。"
            );
            draft.enable_rpc = "1".into();
            draft.rpc_port = port.to_string();
            format!(
                "启用本机 RPC，端口由 {} 改为 {port}。",
                if node.rpc_port == 0 {
                    "关闭".into()
                } else {
                    node.rpc_port.to_string()
                }
            )
        } else {
            ensure!(node.p2p_port != port, "P2P 端口未变化。");
            draft.p2p_port = port.to_string();
            format!(
                "P2P 端口由 {} 改为 {port}。请同步检查外部节点的种子地址和网络规则。",
                node.p2p_port
            )
        };
        ensure!(
            crate::port_planner::is_localhost_tcp_port_available(port),
            "本机 TCP 端口 {port} 已被占用。"
        );
        change
    };
    if node.node_type == NodeType::NeoCli && intent.action != P2pPort {
        bail!("neo-cli 的 RPC 还受 RpcServer 插件控制，请在节点编辑页同时配置端口和插件。");
    }
    let input = match draft.validate(&state.workspace.list_nodes()?, Some(&node.id)) {
        DraftOutcome::Valid(input) => input,
        DraftOutcome::Invalid(errors) => {
            bail!("{}", errors.values().cloned().collect::<Vec<_>>().join(" "))
        }
    };
    Ok((
        Operation::Listeners(Box::new(input)),
        format!("{change}下次启动生效，保持停止。"),
    ))
}

pub(super) fn new_node(state: &WebState, value: &str) -> Result<Plan> {
    use crate::types::{ChainFamily, Network, NewNode};
    let args = value.split_whitespace().collect::<Vec<_>>();
    ensure!(
        (3..=4).contains(&args.len()),
        "例如「创建节点 x-test neox-geth testnet 安装包ID」。"
    );
    let kind = args[1].parse::<NodeType>()?;
    let network = match args[2] {
        "主网" | "mainnet" => Network::Mainnet,
        "测试网" | "testnet" => Network::Testnet,
        _ => bail!("请选择 mainnet 或 testnet。私链请使用「创建私链」。"),
    };
    let package = installed(state, kind, args.get(3).copied().unwrap_or(""))?;
    crate::config::check_public_runtime(kind, network, &package.version)?;
    let nodes = state.workspace.list_nodes()?;
    ensure!(
        !nodes
            .iter()
            .any(|n| n.name.eq_ignore_ascii_case(args[0]) || n.id == args[0]),
        "节点名称与现有节点冲突。"
    );
    let base = match (kind.family(), network) {
        (ChainFamily::NeoX, _) => 8545,
        (_, Network::Mainnet) => 10332,
        _ => 20332,
    };
    let ports = crate::port_planner::plan_available_node_ports(&nodes, None, base, false)?;
    let input = NewNode {
        name: args[0].to_owned(),
        node_type: kind,
        network,
        binary_path: package.binary_path.clone(),
        args: vec![],
        runtime_version: package.version.clone(),
        storage_engine: kind.default_storage_engine(),
        rpc_port: ports.rpc_port,
        p2p_port: ports.p2p_port,
        ws_port: None,
    };
    let summary = format!(
        "创建普通节点 {} · {} · {}\nRPC {} · P2P {}\n{}\n不绑定钱包或签名身份。创建后保持停止。",
        input.name,
        input.network,
        input.storage_engine,
        input.rpc_port,
        input.p2p_port,
        describe(&package)
    );
    Ok(Plan {
        target: None,
        operation: Operation::CreateNode(Box::new((input, package))),
        summary,
    })
}
