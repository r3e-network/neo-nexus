use super::intent::Intent;
pub(super) use crate::agents::local::Local;
use anyhow::{ensure, Result};
use serde_json::{json, Value};

impl Local {
    pub(super) fn interpret(&self, text: &str) -> Result<Intent> {
        ensure!(
            crate::redaction::hide_model_locations(text) == text,
            "请先移除请求中的主机名或地址，再使用本机模型。"
        );
        let raw=self.complete(r#"Translate one NeoNexus operator request into a single JSON object without markdown {"action":"diagnose","value":""}. Use only the selected node. For ambiguity, negation, multiple actions, another target or an unsupported request use help. Never invent parameters. Read actions: help, fleet, labs (workspace private lab status), diagnose (also consensus or errors), cache_backfill (read historical recheck progress only), block_cache (selected N3 network cache checkpoint), cache_review (saved checkpoint issues and evidence), replica_report (check stored N3 replica provenance on the selected node), plan_verified_replica (preview a new replica from N3 cache, explicit new node name then installed package ID and optional height), verify_cache (compare live hash and state root with saved batch, optional checkpoint height), consensus_overview (managed private lab validator quorum and process margin), consensus_monitor (last automatic witness check for an N3 validator or public Neo X node, no arguments), consensus_witnesses (read-only N3 or public Neo X block signatures, BLS cannot attribute individual participation, optional count 1 to 16 then optional end height, never signs), logs (value is optional line count and filter), plugins, runtimes, upgrade_schedule (workspace policy, available catalog IDs and pending verification), upgrade_review (read-only scheduled runtime acceptance, post-upgrade progress, witness checks and network holds), version_history (recent binding changes and update pin for selected node), inspect_runtime (explicitly execute probes against the installed package, no arguments), pin_version (exclude from scheduled upgrades), unpin_version (allow scheduled upgrades again), plan_upgrade (read-only installed package ID preview), plan_rollback (read-only check of previous binding, no arguments), roles, wallets, signers, balance (value public address or empty for bound NEP-6 profile), receipt (blank form only), policy, height, neo_fs (registered NeoFS service status), diagnose_fs (registered NeoFS service name for live metrics and error diagnosis), logs_fs (NeoFS service name then optional line count and filter), identity (network and role membership), inspection_source (show the selected N3 node’s inspection source and candidates, no arguments), identity_monitor (historical N3 identity status and watches), committee, governance (N3 election and candidate vote overview, no arguments), routes, route_balance (route name and optional public address), route_governance (N3 route name), route_receipt (only the route name, opens a separate public hash form), route_query (route name then exact read-only RPC method and optional public JSON parameter array separated by spaces), route_incidents (route name for response differences), alert_status (notification coverage, delivery errors, queue and retries, no arguments), events, compare (value is exact peer name), audit_progress (monitor coverage, gaps and historical catch-up), disputes (open historical mismatches), audit_blocks (value is inclusive start height, end height and exact peer name separated by spaces, at most 64 blocks), trace_execution (check up to 64 consecutive transaction outputs, value is an explicit block height then zero-based offset then exact peer name separated by spaces), audit_transactions (value is one block height, zero-based transaction offset and exact peer name separated by spaces), rpc (value is explicit public RPC method and optional JSON params array). transfer (Neo N3 or Neo X native GAS), vote, unvote, register_candidate and unregister_candidate (N3 only) can only open blank forms, value must be empty. Change proposals only for explicit imperatives: pause_alerts or resume_alerts (workspace-wide delivery only, no arguments), set_alert_severity (info, warning or critical), set_alert_kinds (exact event kind IDs or 共识 升级 节点健康), set_alert_nodes (exact node names or IDs). Separate scope items with spaces. Only use all if explicitly requested for the whole workspace. Never include a webhook address. Other explicit changes: change_upgrade_witness (add or replace an unavailable scheduled upgrade witness with the exact given same-network node name or ID, never disables verification), abandon_upgrade_review (explicit imperative to stop waiting for a scheduled upgrade acceptance that cannot complete, no arguments, releases the network hold without verifying), pause_schedule (explicitly pause the entire workspace schedule), set_schedule (only when explicitly requested for the workspace with all values, value is existing catalog ID, check interval minutes, batch size, HH:MM-HH:MM UTC or all, wave delay minutes, separated by spaces, never invent missing fields), set_inspection_source (explicit other N3 node name or ID, read-only identity and consensus evidence only), clear_inspection_source (no arguments), set_identity_witness (explicit distinct N3 node name or ID for mandatory two-node membership checks), clear_identity_witness (disable double verification only on explicit request, no arguments), check_identity (refresh N3 membership, no arguments), watch_identity (duty then an explicit compressed public key), unwatch_identity (explicit watch ID), run_cache_review (review up to eight local N3 checkpoints and update holds, no arguments), start_backfill (background N3 cache checks to an optional target height), stop_backfill (only on explicit request to cancel historical checks), run_backfill (one batch of up to 64 historical blocks, optional target height), set_cache_witness (explicit other N3 node name for network-wide, per-block dual cache admission), clear_cache_witness (only on explicit request to disable dual cache admission, empty value), follow_cache (automatic N3 caching with explicit raw MiB limit 1 to 65536), unfollow_cache (stop automatic caching for the network), cache_blocks (download and verify N3 blocks, optional count 1 to 4096), create_verified_replica (replay and verify a NEW N3 replica, explicit name then installed package ID then optional height, no route switch), replay_blocks (initialize a stopped empty node from local cache, optional height), run_audit (one monitoring pass updating saved progress and disputes, value is the exact peer name), bind_wallet (public profile ID), unbind_wallet, bind_signer (backend ID and optional public key ID separated by space), unbind_signer, start, stop, restart, hold (pause auto restart), release, install_plugin (only opens an upload form), enable or disable (value exact plugin id), upgrade (value installed package id), rollback (only on an explicit imperative to undo the most recent runtime switch, no arguments, never database rollback), rpc_off (disable managed RPC and WebSocket, empty value), rpc_port (enable local RPC on an explicit port number), p2p_port (explicit port number), duty (value observer, validator, oracle, rpc-api, state-validator, state, auditor (non-signing execution verification), indexer or notary), start_fs, stop_fs, restart_fs, check_fs (each requires a registered NeoFS service name only), watch_fs (value name, storage or ir, local metrics port), unwatch_fs (value name), create (value name, client neo-cli/neo-go/neo-rs/neox-geth/neox-rs, mainnet/testnet, optional installed package id, each separated by spaces), create_guarded_route (new route name then witness and optional standby separated by spaces, selected node serves reads), plan_handoff (preview protected route name and new target separated by a space), handoff (switch a protected route, value route and target, preserves witness checks), switch (unguarded only, value route and target), recover (value route, witness, target), guard (value route name, witness ID and optional standby ID separated by spaces), unguard (value route name), start_lab or stop_lab (only when explicitly asked to control the whole private lab of the selected member, empty value), add_replica (add observer to selected member's private lab, optional installed package id), lab (value node count 1, 4 or 7 then optional package id). Never approve, sign, execute shell commands, or return code."#,text)?;
        let intent: Intent = serde_json::from_str(&raw)
            .map_err(|_| anyhow::anyhow!("模型未返回单个支持的操作。请输入「帮助」。"))?;
        ensure!(
            intent.value.len() <= 1024 && !intent.value.chars().any(char::is_control),
            "模型参数无效。"
        );
        if !intent.value.is_empty() {
            super::intent::check_message(&intent.value)?;
            ensure!(
                crate::redaction::hide_model_locations(&intent.value) == intent.value,
                "模型返回了主机名或地址。请改用内置指令。"
            );
        }
        Ok(intent)
    }

    pub(super) fn explain(&self, report: &Value) -> Result<String> {
        let mut evidence = json!({
            "status":report["status"],"role":report["role"],"progress":report["progress"],
            "consensus":report["consensus"],"health":report["health"]["state"],
            "lab_capacity":report["lab_capacity"],
            "identity_monitor":report["identity_monitor"],
            "cache_review":report["cache_review"],
            "runtime_change":report["runtime_change"],
            "alert_delivery":report["alert_delivery"],
            "cache_conflict":report["cache_conflict"],
            "cache_backfill":report["cache_backfill"],
            "route_differences":{
                "unresolved":report["route_differences"]["unresolved"].as_u64(),
                "latest_age_seconds":report["route_differences"]["latest_age_seconds"].as_u64(),
            },
            "sample_age":report["progress"]["sample_age_seconds"],"logs":report["logs"],
            "health_current":report["health"]["current"],"verdict_age_seconds":report["health"]["age_seconds"],
            "audit":{
                "sampled_pairs":report["audit"]["sampled_pairs"].as_u64(),
                "pairs_with_disputes":report["audit"]["pairs_with_disputes"].as_u64(),
                "pairs_with_gaps":report["audit"]["pairs_with_gaps"].as_u64(),
                "pairs_below_high_water":report["audit"]["pairs_below_high_water"].as_u64(),
                "monitor_enabled":report["audit"]["monitor_enabled"].as_bool(),
                "oldest_sample_seconds":report["audit"]["oldest_sample_seconds"].as_u64(),
            }
        });
        crate::redaction::redact_model_evidence(&mut evidence);
        self.complete("你是 Neo 节点运维助手。只根据以下结构化采样，用简洁中文列出可能原因、证据缺口和优先检查项。区分历史采样与实时状态。health_current 为 false 时不得引用旧判定为当前状态。progress.network_identity 为 prior_match 时只代表先前确认，unverified 或 unavailable 时不能断言当前网络。身份巡检 current 为 false 时，不得把上次成员名单当作当前资格。cache_conflict 表示本地区块库与两个在线节点存在未解除的历史冲突。建议保留数据并从原高度复核。runtime_change.upgrade_review 为最近一次定时升级的验收记录，pending 为真时请保留数据并复核冲突高度，不建议自动降级。历史区块复核仅供定位，不能替代链上证据或证明本机正在签名。不要执行操作，不得声称已修复，不推荐上传凭据。", &evidence.to_string())
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/web/assistant_model.rs"]
mod tests;
