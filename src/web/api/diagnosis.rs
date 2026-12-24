//! Evidence for the node-scoped agent. Do not send raw logs, paths, other
//! nodes' evidence, private material or arbitrary RPC responses to the model.
use anyhow::Result;
use serde_json::{json, Value};

use crate::{
    core::{
        chain_comparison::RouteRequest,
        node::NodeConfig,
        node_health::{prior_identity, SampleNetwork, CHAIN_VIEW_WINDOW},
        runtime::{log_path_for, LogReader},
    },
    observe::NextStep,
    roles::NodeRole,
    types::ChainFamily,
    web::{
        node_diagnosis::{block_index, count_notice, expected_magic, reading},
        WebState,
    },
};

/// One thing worth doing next, and what can do it.
///
/// The consumer of this report is a model holding a tool list, not an operator
/// with a browser. A sentence that says "open the Alerts page" is advice it
/// cannot take, and a model that cannot take the advice it was given acts on
/// what it can — a restart. So every entry names the tool that answers it, and
/// a null `tool` says plainly that no tool can: an operator has to do it.
#[derive(serde::Serialize)]
struct NextAction {
    text: String,
    tool: Option<&'static str>,
}

impl NextAction {
    /// Advice only an operator can act on, in the console.
    fn operator(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tool: None,
        }
    }

    /// Advice a tool answers.
    fn with_tool(tool: &'static str, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tool: Some(tool),
        }
    }
}

pub(crate) fn diagnose(
    state: &WebState,
    node: &NodeConfig,
    active: &dyn Fn() -> bool,
) -> Result<Value> {
    let report = diagnose_evidence(state, node, RouteRequest::session(active))?;
    // Do not bind a slow diagnostic to a replacement process or network.
    anyhow::ensure!(
        state.workspace.node_by_id(&node.id)?.as_ref() == Some(node),
        "The selected node changed during diagnosis. Select it again."
    );
    Ok(report)
}

/// MCP validates the target and agent grant together after rendering.
pub(super) fn diagnose_evidence(
    state: &WebState,
    node: &NodeConfig,
    request: RouteRequest<'_>,
) -> Result<Value> {
    let role = state.workspace.load_node_role(&node.id)?;
    let signer = state.workspace.load_node_signer_key(&node.id)?;
    let (health, history, policy, boundary, lab_magic) = state
        .engine_state()
        .repository
        .with_health_snapshot(|view| {
            let health = view.load_node_health(&node.id)?;
            let history = view.recent_node_samples(&node.id, CHAIN_VIEW_WINDOW)?;
            let policy = view.monitor().ok();
            let since = history
                .last()
                .map_or_else(crate::web::time::now_unix, |s| s.sampled_at_unix);
            let boundary = view
                .process_boundaries(Some(&node.id), since)?
                .get(&node.id)
                .copied();
            let lab_magic = if node.node_type.family() == ChainFamily::NeoN3 {
                view.lab_magic(node)?
            } else {
                None
            };
            Ok((health, history, policy, boundary, lab_magic))
        })?;
    let now = crate::web::time::now_unix();
    let observation = |offset: usize| {
        let rows = &history[offset..];
        reading(
            node,
            rows.first(),
            policy,
            health.as_ref(),
            boundary,
            SampleNetwork {
                lab_magic,
                prior: prior_identity(rows),
            },
            now,
        )
    };
    let current = observation(0);
    let reading = current.as_ref().ok();
    let identity = reading.map_or("unavailable", |row| row.identity(node));
    let current_health = health
        .as_ref()
        .filter(|h| reading.is_some_and(|row| row.covers_verdict(node, h, now)));
    let height = current
        .as_ref()
        .ok()
        .and_then(|row| block_index(node, row.sample));
    // A failed or changed endpoint breaks continuity. Compare adjacent
    // successful rounds only, even if an older round used the same URL.
    let previous = current.as_ref().ok().and_then(|row| {
        height?;
        let earlier = observation(1).ok()?;
        (earlier.sample.sampled_at_unix < row.sample.sampled_at_unix).then_some(())?;
        block_index(node, earlier.sample)
    });
    // Two producers below take a plain list of sentences. They keep their own
    // sink rather than learning this type for a field only this consumer reads.
    let mut prose: Vec<String> = Vec::new();
    let mut actions: Vec<NextAction> = Vec::new();
    let binding = crate::core::runtime_change::diagnosis(
        &state.engine_state().repository,
        node,
        now,
        &mut prose,
    )?;
    let delivery =
        crate::web::alert_status::report(&state.engine_state().repository, Some(&node.id))?;
    let alert_delivery = json!({"enabled":delivery["enabled"],"pending":delivery["pending"],"retrying":delivery["retrying"],"failed":delivery["failed"],"kind_scope":delivery["kind_scope"]});
    if delivery["failed"].as_u64().is_some_and(|n| n > 0) {
        actions.push(NextAction::with_tool(
            "get_alert_status",
            "近期有事件尚未确认投递成功。用「告警投递」核对重试队列和接收端状态。",
        ));
    }
    let source = state
        .engine_state()
        .repository
        .inspection_source(&node.id)?;
    let mut signer_backend_loaded = None;
    let mut signer_backend_ready = None;
    if let Some(key) = &signer {
        let registry = state.custody().registry();
        let backend = registry.backend(&key.backend_id).ok();
        let loaded = backend.is_some();
        let ready = backend.is_some_and(|backend| backend.signing_ready());
        signer_backend_loaded = Some(loaded);
        signer_backend_ready = Some(ready);
        if !loaded {
            actions.push(NextAction::operator(format!(
                "绑定的签名后端 {} 未在本工作台加载，节点无法用该密钥签名；请在 Signer profiles 中加载或注册该后端，或为该节点重新绑定可用的签名器。",
                key.backend_id
            )));
        } else if !ready {
            actions.push(NextAction::operator(format!(
                "绑定的签名后端 {} 已加载但缺少受限签名身份，无法签名；请在 Signer profiles 中为该后端补充签名凭据，或为该节点重新绑定可用的签名器。",
                key.backend_id
            )));
        }
    }
    if node.rpc_port == 0 {
        if source.is_none() && node.node_type.family() == ChainFamily::NeoN3 {
            // Choosing an inspection source is an operator action; no tool does
            // it, so this stays untagged rather than naming a tool that would
            // only answer half of the sentence.
            actions.push(NextAction::operator(
                "本机 RPC 已关闭。输入「巡检来源」选择同网节点核对链上身份和共识签名。",
            ));
        } else {
            actions.push(NextAction::with_tool(
                "get_node_logs",
                "本机 RPC 已关闭，请结合本机日志核对同步进度。",
            ));
        }
    } else if let Err(reason) = &current {
        actions.push(NextAction::operator(reason));
    } else if let Some(notice) = reading.and_then(|r| count_notice(node, r.sample)) {
        actions.push(NextAction::operator(notice));
    } else if height.is_none() {
        actions.push(NextAction::operator(
            "Wait for a valid RPC block count before diagnosing progress.",
        ));
    } else if let Some(row) = current_health.filter(|h| h.state.needs_attention()) {
        let step = match &row.next {
            NextStep::Here { label, .. } => label,
            NextStep::External { text } => text,
        };
        actions.push(NextAction::operator(step.clone()));
    } else if let Some((hint, _)) = reading.and_then(|row| {
        row.rollback_check(node, &history[1..], policy, health.as_ref(), boundary, now)
    }) {
        actions.push(NextAction::operator(hint));
    } else if current_health.is_none() {
        actions.push(NextAction::operator(
            "Collect a fresh RPC sample before diagnosing progress.",
        ));
    }
    let native_duty =
        role.filter(|r| node.node_type == crate::types::NodeType::NeoRs && r.requires_signer());
    if let Some(duty) = native_duty {
        if let Some(reason) = crate::roles::node_launch_support(node, duty).reason() {
            actions.push(NextAction::operator(reason));
        }
    }
    let mut dbft = None;
    let log = match LogReader::snapshot(
        log_path_for(state.workspace_child_dir("logs"), node),
        65536,
    ) {
        Ok(snapshot) => {
            if role == Some(NodeRole::Consensus)
                && node.node_type == crate::types::NodeType::NeoGo
                && node.status.is_running()
            {
                dbft = crate::logs::consensus::latest(&snapshot);
                if dbft.as_ref().is_some_and(|r| r.watch_only()) {
                    actions.push(NextAction::with_tool("inspect_node_identity", "dBFT is in WatchOnly mode. Check the elected public key, signer availability and validator configuration. RPC availability does not imply signing."));
                } else if dbft.as_ref().is_some_and(|r| r.struggling()) {
                    actions.push(NextAction::with_tool("get_peer_health", "Repeated dBFT view changes. Compare the current height and peer connectivity across validators before restarting."));
                }
            }
            let native = native_duty.map(|duty| {
                let evidence = crate::logs::neo_rs::ServiceEvidence::read(
                    snapshot.lines.iter().map(String::as_str),
                );
                if let Some(reason) = evidence.failure {
                    actions.push(NextAction::operator(format!(
                        "最近一次启动日志显示，{reason}"
                    )));
                } else if node.status.is_running() && evidence.ready(duty) {
                    actions.push(NextAction::with_tool(
                        "inspect_node_identity",
                        "日志显示本地钱包与签名服务已加载。请另行核对链上资格和实际签名记录。",
                    ));
                }
                evidence
            });
            let result = LogReader::diagnose(&snapshot);
            let findings=result.findings.iter().map(|f|{
                actions.push(NextAction::operator(f.recommendation.clone()));
                json!({"category":f.label,"line_in_tail":f.line_number,"severity":f.status.label()})
            }).collect::<Vec<_>>();
            json!({"status":result.status.label(),"findings":findings,"truncated":snapshot.truncated,"native_service":native})
        }
        Err(_) => json!({"status":"unavailable"}),
    };
    let lab_key = state
        .engine_state()
        .repository
        .lab_validator_key(&node.id)?;
    let bound = signer.is_some() || lab_key.is_some();
    let monitor = crate::core::consensus::monitor::eligible(node, role);
    if !monitor {
        if let Some(reader) = &source {
            actions.push(NextAction::operator(reader.scoped_description()));
        }
    }
    let inspection = if monitor {
        let mut status = crate::core::consensus::monitor::status_for(
            &state.engine_state().repository,
            node,
            now,
            false,
        )?;
        if let Some(summary) = status.as_object_mut().and_then(|o| o.remove("summary")) {
            if let Some(text) = summary.as_str() {
                actions.push(NextAction::operator(text.to_owned()));
            }
        }
        status
    } else {
        Value::Null
    };
    // The N3 cache gate affects every node on the network. An unchecked
    // conflict is distinct from a clean result. Neo X has no such cache.
    let mut cache_conflict = Value::Null;
    let mut cache_conflict_checked = false;
    let cache_backfill = if node.node_type.family() == ChainFamily::NeoN3 {
        let repo = state.engine_state().repository;
        match expected_magic(node,lab_magic) {
            Some(magic) => {
                cache_conflict_checked = true;
                if let Some(pin) = repo.cache_conflict(magic)? {
                    actions.push(NextAction::operator(pin.summary()));
                    cache_conflict =
                        json!({"height":pin.height,"problem":pin.problem(),"live_pair_agrees":true});
                }
            }
            None => actions.push(NextAction::operator(
                "This private node has no registered lab network. A block cache conflict could not be ruled out. Use get_block_cache_review.",
            )),
        }
        crate::core::block_cache::backfill::diagnostic(&repo, node, &mut prose)?
    } else {
        Value::Null
    };
    let identity_monitor = if node.node_type.family() == ChainFamily::NeoN3 {
        let mut status =
            crate::core::identity::status_at(&state.engine_state().repository, node, now)?;
        if status["target"] == true {
            if let Some(text) = status["notice"].as_str() {
                actions.push(NextAction::operator(text.to_owned()));
            }
            status["assessment"].take()
        } else {
            Value::Null
        }
    } else {
        Value::Null
    };
    let consensus = if node.node_type.family() == ChainFamily::NeoX {
        if monitor {
            json!({"witness_monitor":inspection,"participation":"Neo X dBFT seals describe network blocks. BLS does not identify individual signers."})
        } else {
            Value::Null
        }
    } else if role == Some(NodeRole::Consensus) {
        if !bound {
            actions.push(NextAction::operator(
                "Bind the validator's expected signer before starting consensus.",
            ));
        }
        // A reader that is down and a node that genuinely has no membership
        // data are indistinguishable in the fields below. The next action
        // already says membership is unknown; this says whether the read ran.
        let (evidence, identity_inspection_checked) = match inspect_identity(state, node, request) {
            Ok(evidence) => (evidence, true),
            Err(err) if err.is::<crate::core::identity::Changed>() => return Err(err),
            Err(_) => (Value::Null, false),
        };
        let elected = evidence["validators"]["includes_bound_key"].as_bool();
        if elected == Some(false) {
            actions.push(NextAction::with_tool("inspect_node_identity", "The bound signing key is absent from the next validator set. Check the network and election before restarting."));
        }
        if elected.is_none() {
            actions.push(NextAction::with_tool("inspect_node_identity", "Validator membership is unknown. Check public key availability and getnextblockvalidators."));
        }
        json!({"witness_monitor":inspection,"latest_logged_round":dbft,"validator_count":evidence["validators"]["count"],"bound_key_in_next_validator_set":elected,"identity_inspection_checked":identity_inspection_checked,
            "participation":"membership and chain progress do not prove this node signed a block"})
    } else {
        Value::Null
    };
    // The two producers that speak in sentences come last, untagged: nothing
    // here can tell which tool, if any, answers them.
    actions.extend(prose.into_iter().map(NextAction::operator));

    let mut report = json!({
        "alert_delivery":alert_delivery,"runtime_change":binding,"node_id":node.id, "status":node.status.label(),"role":role.map(|r|r.slug()),
        "cache_conflict":cache_conflict,"cache_conflict_checked":cache_conflict_checked,"cache_backfill":cache_backfill,"signer_bound":bound,"signer_backend_loaded":signer_backend_loaded,"signer_backend_ready":signer_backend_ready,"consensus":consensus,"identity_monitor":identity_monitor,
        "health":health.as_ref().map(|h|json!({
            "current":current_health.is_some(),"state":current_health.map(|row|row.state.label()),
            "age_seconds":now.checked_sub(h.evaluated_at_unix),
            "reason":current_health.map(|row|&row.reason),"suspected_cause":current_health.and_then(|row|row.cause.as_ref())
        })),
        "progress":{"height":height,"earlier_height":previous,
            "configured_network":node.network.to_string(),"network_identity":identity,
            "prior_identity_age_seconds":reading.and_then(|row|row.earlier_match_age),
            "sample_age_seconds":reading.map(|row|row.age),
            "peers":reading.and_then(|row|row.sample.peers_connected.value())},
        "logs":log,"recommended_checks":actions,
        "recommended_checks_note":"Each entry names the MCP tool that answers it. A null tool means no tool can do it and an operator has to, in the console."
    });
    crate::redaction::redact_model_evidence(&mut report);
    Ok(report)
}

pub(crate) fn consensus_witnesses(
    state: &WebState,
    node: &NodeConfig,
    count: u32,
    through: Option<u32>,
) -> Result<crate::core::consensus::Participation> {
    let engine = state.engine_state();
    let signer_registry = engine.signer_registry();
    crate::core::consensus::inspect(node, &engine.repository, &signer_registry, count, through)
        .map_err(|e| {
            if e.is::<crate::core::consensus::monitor::WaitingForBlock>() {
                e
            } else {
                anyhow::anyhow!("{e}")
            }
        })
}

pub(crate) fn inspect_identity(
    state: &WebState,
    node: &NodeConfig,
    request: RouteRequest<'_>,
) -> Result<Value> {
    let engine = state.engine_state();
    let signer_registry = engine.signer_registry();
    crate::core::identity::inspect_while(&engine.repository, &signer_registry, node, request)
}
