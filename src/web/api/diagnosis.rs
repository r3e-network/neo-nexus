//! Evidence for the node-scoped agent. Do not send raw logs, paths, other
//! nodes' evidence, private material or arbitrary RPC responses to the model.
use anyhow::Result;
use serde_json::{json, Value};

use crate::{
    core::{
        node::NodeConfig,
        runtime::{log_path_for, LogReader},
    },
    observe::NextStep,
    roles::NodeRole,
    types::ChainFamily,
    web::WebState,
};

pub(crate) fn diagnose(state: &WebState, node: &NodeConfig) -> Result<Value> {
    let role = state.workspace.load_node_role(&node.id)?;
    let signer = state.workspace.load_node_signer_key(&node.id)?;
    let health = state
        .workspace
        .list_node_health()?
        .into_iter()
        .find(|h| h.node_id == node.id);
    let history = state.workspace.node_sample_history(&node.id, 12)?;
    let endpoint = crate::rpc_health::node_rpc_endpoint(node);
    let mut samples = history.iter().filter(|s| s.endpoint == endpoint);
    let newest = samples.next();
    let first = samples.next_back();
    let height = newest.and_then(|s| s.block_height.value()?.checked_sub(1));
    let previous = first.and_then(|s| s.block_height.value()?.checked_sub(1));
    let now = crate::web::time::now_unix();
    let mut actions = Vec::new();
    let binding = crate::core::runtime_change::diagnosis(
        &state.engine_state().repository,
        node,
        now,
        &mut actions,
    )?;
    let delivery =
        crate::web::alert_status::report(&state.engine_state().repository, Some(&node.id))?;
    let alert_delivery = json!({"enabled":delivery["enabled"],"pending":delivery["pending"],"retrying":delivery["retrying"],"failed":delivery["failed"],"kind_scope":delivery["kind_scope"]});
    if delivery["failed"].as_u64().is_some_and(|n| n > 0) {
        actions.push("近期有事件尚未确认投递成功。用「告警投递」核对重试队列和接收端状态。".into());
    }
    let source = state
        .engine_state()
        .repository
        .inspection_source(&node.id)?;
    if node.rpc_port == 0 {
        if source.is_none() && node.node_type.family() == ChainFamily::NeoN3 {
            actions.push(
                "本机 RPC 已关闭。输入「巡检来源」选择同网节点核对链上身份和共识签名。".into(),
            );
        } else {
            actions.push("本机 RPC 已关闭，请结合本机日志核对同步进度。".into());
        }
    } else if let Some(row) = &health {
        if row.state.needs_attention() {
            let step = match &row.next {
                NextStep::Here { label, .. } => label,
                NextStep::External { text } => text,
            };
            actions.push(step.clone());
        }
    } else {
        actions.push("Collect a fresh RPC sample before diagnosing progress.".into());
    }
    let native_duty =
        role.filter(|r| node.node_type == crate::types::NodeType::NeoRs && r.requires_signer());
    if let Some(duty) = native_duty {
        if let Some(reason) = crate::roles::node_launch_support(node, duty).reason() {
            actions.push(reason.into());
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
                    actions.push("dBFT is in WatchOnly mode. Check the elected public key, signer availability and validator configuration. RPC availability does not imply signing.".into());
                } else if dbft.as_ref().is_some_and(|r| r.struggling()) {
                    actions.push("Repeated dBFT view changes. Compare the current height and peer connectivity across validators before restarting.".into());
                }
            }
            let native = native_duty.map(|duty| {
                let evidence = crate::logs::neo_rs::ServiceEvidence::read(
                    snapshot.lines.iter().map(String::as_str),
                );
                if let Some(reason) = evidence.failure {
                    actions.push(format!("最近一次启动日志显示，{reason}"));
                } else if node.status.is_running() && evidence.ready(duty) {
                    actions.push(
                        "日志显示本地钱包与签名服务已加载。请另行核对链上资格和实际签名记录。"
                            .into(),
                    );
                }
                evidence
            });
            let result = LogReader::diagnose(&snapshot);
            let findings=result.findings.iter().map(|f|{
                actions.push(f.recommendation.clone());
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
            actions.push(reader.scoped_description().into());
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
                actions.push(text.to_owned());
            }
        }
        status
    } else {
        Value::Null
    };
    // The gate affects every node on this network. Keep other node IDs
    // and raw observations out of the node-scoped diagnostic.
    let mut cache_conflict = Value::Null;
    if let Ok(magic) = crate::core::block_cache::network(&state.engine_state().repository, node) {
        if let Some(pin) = state.engine_state().repository.cache_conflict(magic)? {
            actions.push(pin.summary());
            cache_conflict =
                json!({"height":pin.height,"problem":pin.problem(),"live_pair_agrees":true});
        }
    }
    let cache_backfill = if node.node_type.family() == ChainFamily::NeoN3 {
        crate::core::block_cache::backfill::diagnostic(
            &state.engine_state().repository,
            node,
            &mut actions,
        )?
    } else {
        Value::Null
    };
    let identity_monitor = if node.node_type.family() == ChainFamily::NeoN3 {
        let mut status =
            crate::core::identity::status_at(&state.engine_state().repository, node, now)?;
        if status["target"] == true {
            if let Some(text) = status["notice"].as_str() {
                actions.push(text.to_owned());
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
            actions.push("Bind the validator's expected signer before starting consensus.".into());
        }
        let evidence = inspect_identity(state, node).unwrap_or(Value::Null);
        let elected = evidence["validators"]["includes_bound_key"].as_bool();
        if elected == Some(false) {
            actions.push("The bound signing key is absent from the next validator set. Check the network and election before restarting.".into());
        }
        if elected.is_none() {
            actions.push("Validator membership is unknown. Check public key availability and getnextblockvalidators.".into());
        }
        json!({"witness_monitor":inspection,"latest_logged_round":dbft,"validator_count":evidence["validators"]["count"],"bound_key_in_next_validator_set":elected,
            "participation":"membership and chain progress do not prove this node signed a block"})
    } else {
        Value::Null
    };
    Ok(json!({
        "alert_delivery":alert_delivery,"runtime_change":binding,"node_id":node.id, "status":node.status.label(),"role":role.map(|r|r.slug()),
        "cache_conflict":cache_conflict,"cache_backfill":cache_backfill,"signer_bound":bound,"consensus":consensus,"identity_monitor":identity_monitor,
        "health":health.map(|h|json!({"state":h.state.label(),"age_seconds":h.evaluated_seconds_ago(now),
            "reason":crate::redaction::redact_sensitive_text(&h.reason),"suspected_cause":h.cause})),
        "progress":{"height":height,"earlier_height":previous,
            "sample_age_seconds":newest.map(|s|now.saturating_sub(s.sampled_at_unix)),
            "peers":newest.and_then(|s|s.peers_connected.value())},
        "logs":log,"recommended_checks":actions
    }))
}

pub(crate) fn consensus_witnesses(
    state: &WebState,
    node: &NodeConfig,
    count: u32,
    through: Option<u32>,
) -> Result<crate::core::consensus::Participation> {
    let engine = state.engine_state();
    crate::core::consensus::inspect(
        node,
        &engine.repository,
        &engine.signer_registry,
        count,
        through,
    )
    .map_err(|e| {
        if e.is::<crate::core::consensus::monitor::WaitingForBlock>() {
            e
        } else {
            anyhow::anyhow!("{e}")
        }
    })
}

pub(crate) fn inspect_identity(state: &WebState, node: &NodeConfig) -> Result<Value> {
    let engine = state.engine_state();
    crate::core::identity::inspect(&engine.repository, &engine.signer_registry, node)
}
