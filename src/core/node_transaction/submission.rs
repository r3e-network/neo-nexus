//! No arbitrary bytes, RPC destination or automatic retry. Only a reviewed
//! plan can reach the write method, and it must pass signing checks afresh.
use super::*;
use crate::events::{EventKind, EventSeverity, NewRuntimeEvent};
use std::io::Read;

impl Quote {
    pub(crate) fn check_genesis(&self) -> Result<()> {
        ensure!(
            crate::core::chain_comparison::node_genesis(&self.plan.node)? == self.genesis,
            "节点创世区块已变化。"
        );
        Ok(())
    }

    pub(crate) fn sign_and_submit(
        &self,
        repository: &Repository,
        registry: &SignerRegistry,
        approval: &str,
        confirmed_id: &str,
    ) -> Result<String> {
        let id = self.plan.txid();
        ensure!(confirmed_id == id, "交易 ID 与预演不匹配。");
        self.check_genesis()?;
        let report = self.plan.sign(repository, registry, approval)?;
        let signed = report["signed_transaction_base64"]
            .as_str()
            .context("缺少签名结果。")?;
        let node = &self.plan.node;
        let (height, _) = Plan::chain_window(node)?;
        ensure!(
            height < u64::from(self.plan.intent.valid_until_block),
            "交易已过期。"
        );
        self.check_genesis()?;
        ensure!(
            repository.node_by_name_or_id(&node.id)? == *node
                && repository.load_node_signer_key(&node.id)?.as_ref() == Some(&self.plan.key),
            "节点或签名器已更改。"
        );
        submit_verified(repository, node, signed, &id)
    }
}

pub(super) fn submit_verified(
    repository: &Repository,
    node: &NodeConfig,
    signed: &str,
    id: &str,
) -> Result<String> {
    let event = |severity, message| NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::TransactionSubmission,
        severity,
        message,
    };
    repository.record_event(event(
        EventSeverity::Info,
        format!("已批准提交交易 {id}。若缺少后续记录，请查询回执，避免重复转账。"),
    ))?;
    // After this point a transport error may mean the node accepted it.
    // Do not turn an ambiguous outcome into an invitation to sign again.
    let (severity, state) = match send_once(node, signed, id) {
        Ok(true) => (
            EventSeverity::Info,
            "节点已返回匹配的交易哈希。仍需检查确认数和执行结果。",
        ),
        Ok(false) => (
            EventSeverity::Warning,
            "节点返回错误，交易可能已存在。请先查询回执。",
        ),
        Err(_) => (
            EventSeverity::Warning,
            "提交结果未知。请核对回执和节点交易池，避免重复转账。",
        ),
    };
    let message = format!("{state}\n交易 {id}");
    let _ = repository.record_event(event(severity, message.clone()));
    Ok(message)
}

fn send_once(node: &NodeConfig, signed: &str, expected: &str) -> Result<bool> {
    let method = match node.node_type.family() {
        ChainFamily::NeoN3 => "sendrawtransaction",
        ChainFamily::NeoX => "eth_sendRawTransaction",
    };
    let request_id = uuid::Uuid::new_v4().simple().to_string();
    let mut bytes = Vec::new();
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(6))
        .build()
        .post(&node_rpc_endpoint(node))
        .set("Content-Type", "application/json")
        .send_string(
            &json!({"jsonrpc":"2.0","id":request_id,"method":method,"params":[signed]}).to_string(),
        )
        .map_err(|_| anyhow::anyhow!("submission was not acknowledged"))?
        .into_reader()
        .take(65537)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 65536, "oversized response");
    let reply: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        reply["jsonrpc"] == "2.0" && reply["id"] == request_id,
        "unexpected response id"
    );
    if reply["error"].is_object() && reply["result"].is_null() {
        return Ok(false);
    }
    ensure!(
        reply["error"].is_null()
            && (match node.node_type.family() {
                ChainFamily::NeoN3 => &reply["result"]["hash"],
                ChainFamily::NeoX => &reply["result"],
            })
            .as_str()
            .is_some_and(|h| h.eq_ignore_ascii_case(expected)),
        "unverified acknowledgement"
    );
    Ok(true)
}
