//! Typed N3 and Neo X transactions. Submission requires a separate confirmation.
pub(crate) mod accounts;
pub(crate) mod neox;
mod quote;
mod submission;
mod wire;
mod witness;
pub(crate) use quote::{format_amount, Quote};
pub(crate) use wire::{Action as Payment, Asset};

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;

use super::node_signer::{ensure_neo_n3_identity, resolve_node_signer};
use crate::{
    chain_state::call_read_only_rpc,
    config::network_magic,
    repository::Repository,
    rpc_health::node_rpc_endpoint,
    signer_client::{KeyPublic, SignRequest},
    signing::{
        decode_request_hex, hex_encode, transaction_hash_display, SignerKeyRef, SignerRegistry,
    },
    types::{ChainFamily, NodeConfig},
    wallet::crypto::{hash160, sha256_hex},
};

pub(crate) struct Plan {
    node: NodeConfig,
    key: SignerKeyRef,
    magic: u32,
    intent: wire::Intent,
    sender: [u8; 20],
    script: Vec<u8>,
    unsigned: Vec<u8>,
    approval: String,
    witness: Option<Box<witness::CrossCheck>>,
}

impl Plan {
    pub(crate) fn prepare(node: NodeConfig, key: SignerKeyRef, document: &[u8]) -> Result<Self> {
        ensure!(
            node.node_type.family() == ChainFamily::NeoN3,
            "native transactions require a Neo N3 node"
        );
        let intent: wire::Intent = serde_json::from_slice(document)
            .map_err(|err| anyhow::anyhow!("invalid transaction intent at line {}, column {}. Check the fields and integer units in docs/transactions.md", err.line(), err.column()))?;
        Self::from_intent(node, key, intent)
    }

    fn from_intent(node: NodeConfig, key: SignerKeyRef, intent: wire::Intent) -> Result<Self> {
        let sender = wire::account(&intent.sender).context("invalid sender")?;
        let script = intent.script(&sender)?;
        let unsigned = intent.unsigned(&sender, &script)?;
        let magic = network_magic(node.network);
        // A txid alone does not commit to the chain or custody route.
        let approval = sha256_hex(&serde_json::to_vec(&(
            "neo-nexus/intent/v1",
            &node.id,
            magic,
            &key.backend_id,
            &key.key_id,
            &unsigned,
        ))?);
        Ok(Self {
            node,
            key,
            magic,
            intent,
            sender,
            script,
            unsigned,
            approval,
            witness: None,
        })
    }

    pub(crate) fn preview(&self) -> Value {
        json!({
            "node_id": self.node.id, "node_name": self.node.name,
            "network": self.node.network.to_string(), "network_magic": self.magic,
            "backend_id": self.key.backend_id, "key_id": self.key.key_id,
            "intent": self.intent, "witness_scope": "CalledByEntry",
            "total_fee": self.intent.system_fee + self.intent.network_fee,
            "units": "Fees and GAS in 10^-8 GAS, NEO in whole tokens",
            "txid": transaction_hash_display(&self.unsigned), "unsigned_hex": hex_encode(&self.unsigned),
            "approval_sha256": self.approval, "broadcast": false,
        })
    }

    pub(crate) fn confirm(&self, supplied: &str) -> Result<()> {
        ensure!(supplied == self.approval, "approval mismatch. Review the current intent, network and signer again with --node-tx-preview-json");
        Ok(())
    }

    pub(crate) fn approval(&self) -> &str {
        &self.approval
    }

    pub(crate) fn txid(&self) -> String {
        transaction_hash_display(&self.unsigned)
    }

    fn chain_window(node: &NodeConfig) -> Result<(u64, u64)> {
        ensure!(
            node.status.is_running() && node.rpc_port != 0,
            "start the node and enable RPC before checking or signing"
        );
        let endpoint = node_rpc_endpoint(node);
        let rpc = |method: &str, params| {
            call_read_only_rpc(
                &endpoint,
                ChainFamily::NeoN3,
                method,
                params,
                Duration::from_secs(5),
            )
            .map_err(|_| {
                anyhow::anyhow!("node RPC {method} failed. Check node health and RPC settings")
            })
        };
        let protocol = rpc("getversion", json!([]))?;
        ensure!(
            protocol
                .pointer("/protocol/network")
                .and_then(Value::as_u64)
                == Some(u64::from(network_magic(node.network))),
            "RPC network magic does not match the selected node"
        );
        let height = rpc("getblockcount", json!([]))?
            .as_u64()
            .and_then(|n| n.checked_sub(1))
            .context("invalid node block count")?;
        // A node that does not report its window has not said what it will
        // accept, and an unbounded expiry is exactly what this check exists to
        // refuse. Treating the missing field as "no limit" removed the check
        // instead of failing it.
        let limit = protocol
            .pointer("/protocol/maxvaliduntilblockincrement")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
            .context("node did not report a usable validity window")?;
        Ok((height, limit))
    }

    fn script_cost(&self) -> Result<i64> {
        let result = call_read_only_rpc(
            &node_rpc_endpoint(&self.node), ChainFamily::NeoN3,
            "invokescript",
            json!([STANDARD.encode(&self.script), [{
                "account": format!("0x{}", hex_encode(&self.sender.iter().rev().copied().collect::<Vec<_>>())), "scopes": "CalledByEntry"
            }]]),
            Duration::from_secs(5),
        ).map_err(|_| anyhow::anyhow!("node RPC invokescript failed"))?;
        ensure!(
            result["state"] == "HALT" && result["exception"].is_null(),
            "transaction simulation did not HALT successfully"
        );
        let consumed = result["gasconsumed"]
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| result["gasconsumed"].as_i64())
            .context("invalid gasconsumed in simulation")?;
        ensure!(consumed > 0, "invalid gas consumption");
        Ok(consumed)
    }

    pub(crate) fn simulate(&self) -> Result<Value> {
        let (height, limit) = Self::chain_window(&self.node)?;
        let until = u64::from(self.intent.valid_until_block);
        ensure!(
            until > height,
            "transaction expired at block {until} (current height {height})"
        );
        ensure!(
            until - height <= limit,
            "valid_until_block exceeds the node's allowed window"
        );
        let consumed = self.script_cost()?;
        ensure!(
            consumed <= self.intent.system_fee,
            "simulation used {consumed} atomic GAS. Review system_fee"
        );
        Ok(json!({"height": height, "gas_consumed": consumed, "network_fee_verified": false}))
    }

    fn minimum_fee(&self, identity: &KeyPublic) -> Result<i64> {
        // Estimate the exact single-signature witness size without sending
        // a usable signature to the node.
        let script = decode_request_hex(&identity.verification_script)?;
        let mut placeholder = [0u8; 66];
        placeholder[..2].copy_from_slice(&[0x0c, 64]);
        let sample = self.with_witness(&placeholder, &script);
        let fee = call_read_only_rpc(
            &node_rpc_endpoint(&self.node),
            ChainFamily::NeoN3,
            "calculatenetworkfee",
            json!([sample]),
            Duration::from_secs(5),
        )
        .map_err(|_| {
            anyhow::anyhow!("node could not calculate the single-signature network fee")
        })?;
        let minimum = fee["networkfee"]
            .as_str()
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| fee["networkfee"].as_i64())
            .context("invalid network fee estimate")?;
        ensure!(minimum > 0, "invalid minimum network fee");
        Ok(minimum)
    }

    pub(crate) fn sign(
        &self,
        repository: &Repository,
        registry: &SignerRegistry,
        approval: &str,
    ) -> Result<Value> {
        self.confirm(approval)?;
        let mut simulation = self.simulate()?;
        let route = resolve_node_signer(repository, registry, &self.node)?
            .context("node no longer has a signer")?;
        ensure!(
            route.key() == &self.key,
            "signer binding changed since preview"
        );
        let identity = route
            .key_info()?
            .into_parts()
            .map_err(|_| anyhow::anyhow!("signer refused key inspection"))?;
        let verifier = self.check_identity(&identity)?;
        let minimum = self.minimum_fee(&identity)?;
        ensure!(self.intent.network_fee >= minimum, "node requires {minimum} atomic GAS for network_fee. Update the intent and review again");
        if let Some(check) = &self.witness {
            let height = simulation["height"]
                .as_u64()
                .context("missing simulation height")?;
            let gas = simulation["gas_consumed"]
                .as_i64()
                .context("missing simulation cost")?;
            let proof = check.verify(repository, self, &identity, height, gas, minimum)?;
            simulation["cross_check"] = serde_json::to_value(proof)?;
        }
        let current = repository.node_by_name_or_id(&self.node.id)?;
        ensure!(
            current == self.node
                && current.status.is_running()
                && repository.load_node_signer_key(&current.id)?.as_ref() == Some(&self.key),
            "node or signer changed. Repeat the preview"
        );
        let request = SignRequest {
            request_id: Some(self.approval.clone()),
            chain_family: Some("neo-n3".to_string()),
            ..SignRequest::neo_n3(&self.key.key_id, hex_encode(&self.unsigned))
        };
        let (outcome, usage_note) = route.sign_transaction(&request)?;
        let reply = match outcome.into_parts() {
            Ok(reply) => reply,
            Err(_) => {
                let reason = usage_note.as_deref().map_or_else(
                    || "transaction refused by signer policy".to_string(),
                    |note| format!("transaction refused by signer policy — {note}"),
                );
                return Err(anyhow::anyhow!(reason));
            }
        };
        ensure!(
            reply.key_id == self.key.key_id
                && reply.address == identity.address
                && reply.chain_id.is_none()
                && reply
                    .chain_family
                    .as_deref()
                    .is_none_or(|family| family == "neo-n3"),
            "unexpected signer response identity"
        );
        let invocation = decode_request_hex(
            reply
                .invocation_script
                .as_deref()
                .context("no invocation script")?,
        )?;
        let verification = decode_request_hex(
            reply
                .verification_script
                .as_deref()
                .context("no verification script")?,
        )?;
        ensure!(
            invocation.len() == 66
                && invocation.starts_with(&[0x0c, 64])
                && verification == decode_request_hex(&identity.verification_script)?,
            "unexpected transaction witness"
        );
        let mut preimage = self.magic.to_le_bytes().to_vec();
        preimage.extend(Sha256::digest(&self.unsigned));
        let signature = Signature::from_slice(&invocation[2..])
            .map_err(|_| anyhow::anyhow!("invalid witness signature"))?;
        verifier.verify(&preimage, &signature).map_err(|_| {
            anyhow::anyhow!(
                "signature does not verify against the approved transaction and network"
            )
        })?;
        let mut report = self.preview();
        simulation["network_fee_verified"] = true.into();
        simulation["minimum_network_fee"] = minimum.into();
        report["simulation"] = simulation;
        report["signed_transaction_base64"] = self.with_witness(&invocation, &verification).into();
        report["signing_usage_recorded"] = usage_note.is_none().into();
        if let Some(note) = usage_note {
            report["signing_usage_error"] = note.into();
        }
        Ok(report)
    }

    fn with_witness(&self, invocation: &[u8], verification: &[u8]) -> String {
        let mut signed = self.unsigned.clone();
        signed.extend([1, 66]);
        signed.extend(invocation);
        signed.push(40);
        signed.extend(verification);
        STANDARD.encode(signed)
    }

    fn check_identity(&self, identity: &KeyPublic) -> Result<VerifyingKey> {
        ensure_neo_n3_identity(
            &self.node,
            identity.chain_family.as_deref(),
            identity.network_magic,
            &identity.network,
        )?;
        ensure!(
            identity.key_id == self.key.key_id
                && identity.chain_id.is_none()
                && identity.signing_enabled
                && identity.address == self.intent.sender,
            "sender must match an enabled Neo N3 signer"
        );
        let verification = decode_request_hex(&identity.verification_script)?;
        ensure!(
            verification.len() == 40
                && verification.starts_with(&[0x0c, 33])
                && verification.ends_with(&[0x41, 0x56, 0xe7, 0xb3, 0x27])
                && hash160(&verification) == self.sender
                && verification[2..35] == decode_request_hex(&identity.public_key)?,
            "sender requires a matching single-signature verification contract"
        );
        VerifyingKey::from_sec1_bytes(&verification[2..35])
            .map_err(|_| anyhow::anyhow!("invalid signer public key"))
    }
}

/// Journal a warning when a live cross-check stops, and say so in the error
/// when the journal refuses the entry. The check failed either way; the error
/// must not read as though the warning was recorded.
pub(super) fn record_cross_check_failure(
    repo: &Repository,
    node: &NodeConfig,
    message: String,
    error: anyhow::Error,
) -> anyhow::Error {
    if let Err(write_error) = repo.record_event(crate::events::NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: crate::events::EventKind::ChainComparisonChanged,
        severity: crate::events::EventSeverity::Warning,
        message: crate::redaction::redact_multiline(&message),
    }) {
        log::warn!(
            "could not record the stopped cross-check of {}: {write_error}",
            node.id
        );
        return anyhow::anyhow!(
            "{error}\n审计事件未能记录：交叉核验停止的原因未能写入事件日志（{write_error}）。"
        );
    }
    error
}

#[cfg(test)]
#[path = "../../tests/unit/core/node_transaction.rs"]
mod tests;
