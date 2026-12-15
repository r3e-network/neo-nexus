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
        let usage_note = report["signing_usage_error"].as_str().map(str::to_string);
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
        let submitted = submit_verified(repository, node, signed, &id)?;
        Ok(match usage_note {
            Some(note) => format!("{submitted} — {note}"),
            None => submitted,
        })
    }
}

impl Plan {
    /// Sign the approved intent afresh and submit it once the caller confirms
    /// both the reviewed approval hash and the transaction id from the preview.
    ///
    /// Nothing is read from a signed-transaction file: the bytes sent are the
    /// ones this call built, simulated and verified itself.
    pub(crate) fn confirm_and_submit(
        &self,
        repository: &Repository,
        registry: &SignerRegistry,
        approval: &str,
        confirmed_id: &str,
    ) -> Result<String> {
        let id = self.txid();
        ensure!(confirmed_id == id, "交易 ID 与预演不匹配。");
        let report = self.sign(repository, registry, approval)?;
        let signed = report["signed_transaction_base64"]
            .as_str()
            .context("缺少签名结果。")?;
        let (height, _) = Self::chain_window(&self.node)?;
        ensure!(
            height < u64::from(self.intent.valid_until_block),
            "交易已过期。"
        );
        ensure!(
            repository.node_by_name_or_id(&self.node.id)? == self.node
                && repository.load_node_signer_key(&self.node.id)?.as_ref() == Some(&self.key),
            "节点或签名器已更改。"
        );
        submit_verified(repository, &self.node, signed, &id)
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
        Ok(Ack::Accepted) => (
            EventSeverity::Info,
            "节点已返回匹配的交易哈希。仍需检查确认数和执行结果。".to_string(),
        ),
        // A JSON-RPC error with no result is the node refusing the transaction,
        // and its own reason is the one fact that says what to do next. It used
        // to be discarded in favour of a guess that sent the operator hunting
        // for a receipt the node had never written.
        Ok(Ack::Refused(reason)) => (
            EventSeverity::Warning,
            format!(
                "节点拒绝了交易，未写入交易池：{reason}。请按该原因处理后重新预演，不要直接重发。"
            ),
        ),
        Err(_) => (
            EventSeverity::Warning,
            "提交结果未知。请核对回执和节点交易池，避免重复转账。".to_string(),
        ),
    };
    let mut message = format!("{state}\n交易 {id}");
    // The submission outcome is already decided; a journal failure must not be
    // reported as a submission failure, but the answer has to name it.
    if let Err(error) = repository.record_event(event(severity, message.clone())) {
        log::warn!("transaction submission outcome was not journalled: {error}");
        message.push_str(&format!(
            "\n审计事件未能记录：{error}。上述提交结果仍然有效，请查询回执核对交易状态，避免重复转账。"
        ));
    }
    Ok(message)
}

/// What the node said about the transaction it was handed.
enum Ack {
    /// A matching hash came back: the node took it.
    Accepted,
    /// An error with no result: the node refused it, and this is its reason.
    Refused(String),
}

fn send_once(node: &NodeConfig, signed: &str, expected: &str) -> Result<Ack> {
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
        let message = reply["error"]["message"].as_str().unwrap_or("no message");
        let reason: String = crate::redaction::redact_sensitive_text(message)
            .chars()
            .take(400)
            .collect();
        let reason = match reply["error"]["code"].as_i64() {
            Some(code) => format!("{reason}（代码 {code}）"),
            None => reason,
        };
        return Ok(Ack::Refused(reason));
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
    Ok(Ack::Accepted)
}
