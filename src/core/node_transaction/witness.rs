//! Check a second client's execution without ever giving it a signature.
use super::*;
use crate::{
    core::chain_comparison,
    events::{EventKind, EventSeverity, NewRuntimeEvent},
};
use serde::Serialize;

#[derive(Serialize, PartialEq, Eq)]
pub(super) struct Proof {
    witness_id: String,
    height: u64,
    genesis: String,
    block: String,
    root: String,
    gas_consumed: i64,
    minimum_network_fee: i64,
}

pub(super) struct CrossCheck {
    peer: NodeConfig,
    genesis: String,
    reviewed: Option<Proof>,
}

impl Plan {
    pub(super) fn add_witness(
        &mut self,
        repo: &Repository,
        peer: NodeConfig,
        identity: &KeyPublic,
        height: u64,
        genesis: &str,
    ) -> Result<()> {
        let mut check = CrossCheck {
            peer,
            genesis: genesis.into(),
            reviewed: None,
        };
        let proof = check.verify(
            repo,
            self,
            identity,
            height,
            self.intent.system_fee,
            self.intent.network_fee,
        )?;
        self.approval = sha256_hex(&serde_json::to_vec(&(
            "neo-nexus/witness/v1",
            &self.approval,
            &proof,
        ))?);
        check.reviewed = Some(proof);
        self.witness = Some(Box::new(check));
        Ok(())
    }
}

impl CrossCheck {
    pub(super) fn description(&self) -> String {
        let peer = &self.peer;
        format!("独立预演通过 · {} · {} {} · {}\n区块、状态根、VM 执行费用和网络费一致。签名前将再次核对。", peer.name,peer.node_type,peer.runtime_version,peer.id)
    }

    pub(super) fn verify(
        &self,
        repo: &Repository,
        plan: &Plan,
        identity: &KeyPublic,
        height: u64,
        gas: i64,
        network_fee: i64,
    ) -> Result<Proof> {
        let result = self.verify_inner(repo, plan, identity, height, gas, network_fee);
        if let Err(error) = &result {
            let _ = repo.record_event(NewRuntimeEvent {
                node_id: Some(plan.node.id.clone()),
                node_name: Some(plan.node.name.clone()),
                kind: EventKind::ChainComparisonChanged,
                severity: EventSeverity::Warning,
                message: format!(
                    "Transaction cross-check stopped at block {height} with witness {}. {error}",
                    self.peer.id
                ),
            });
        }
        result
    }

    fn verify_inner(
        &self,
        repo: &Repository,
        plan: &Plan,
        identity: &KeyPublic,
        height: u64,
        gas: i64,
        network_fee: i64,
    ) -> Result<Proof> {
        let node = &plan.node;
        let peer = &self.peer;
        ensure!(
            height > 0
                && peer.id != node.id
                && peer.node_type.family() == ChainFamily::NeoN3
                && peer.network == node.network
                && peer.rpc_port != node.rpc_port
                && peer.rpc_port != 0
                && peer.status.is_running()
                && repo.node_by_name_or_id(&peer.id)? == *peer,
            "请重新选择同一网络上独立运行的核验节点。"
        );
        let labs = repo.lab_groups()?;
        let compare =
            |h| chain_comparison::compare(&labs, node, peer, Some(h), Duration::from_secs(8));
        if let Some(pin) = &self.reviewed {
            ensure!(
                height >= pin.height
                    && gas == pin.gas_consumed
                    && network_fee == pin.minimum_network_fee,
                "高度回退或交易费用与预演不同。"
            );
            if height > pin.height {
                let past = compare(pin.height)?;
                ensure!(
                    past.verified()
                        && past.left.block_hash == pin.block
                        && past.left.state_root.as_ref() == Some(&pin.root),
                    "预演时的区块或状态根已发生变化。"
                );
                chain_comparison::verify_review_interval(node, peer, pin.height, height)?;
            }
        }
        let replay = Plan::from_intent(peer.clone(), plan.key.clone(), plan.intent.clone())?;
        let (other_height, limit) = Plan::chain_window(peer)?;
        let until = u64::from(plan.intent.valid_until_block);
        ensure!(
            other_height == height && until > height && until - height <= limit,
            "核验节点高度或交易有效期窗口不一致。请等待同步后重试。"
        );
        ensure!(
            replay.script_cost()? == gas,
            "双节点 VM 消耗不一致，已停止签名。"
        );
        ensure!(
            replay.minimum_fee(identity)? == network_fee,
            "双节点网络费估算不一致，已停止签名。"
        );
        let current = compare(height)?;
        ensure!(current.verified(), "双节点核验失败。{}", current.summary());
        chain_comparison::verify_open_dispute(repo, node, peer, &current)?;
        ensure!(
            current.left.tip == height
                && current.right.tip == height
                && current.left.genesis == self.genesis
                && current.network_id == u64::from(plan.magic),
            "预演期间链或高度发生变化，请重新预演。"
        );
        let proof = Proof {
            witness_id: peer.id.clone(),
            height,
            genesis: self.genesis.clone(),
            block: current.left.block_hash,
            root: current.left.state_root.context("无法核验状态根。")?,
            gas_consumed: gas,
            minimum_network_fee: network_fee,
        };
        if let Some(pin) = &self.reviewed {
            ensure!(
                height != pin.height || pin == &proof,
                "同一高度的区块执行证据已变化。"
            );
        }
        Ok(proof)
    }
}
