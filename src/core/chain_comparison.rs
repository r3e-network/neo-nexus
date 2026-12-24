//! Paired, read-only execution checks. Never compare two moving "latest" tips.
//! The same indexed block must be available on both clients. Missing state
//! service evidence is explicitly different from a verified match.
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};

use crate::chain_state::{ReadOnlyRpc, TelemetryProbe};
mod execution;
pub(crate) mod upgrade;
use crate::{
    config::{neox_chain_id, network_magic},
    rpc_health::node_rpc_endpoint,
    types::{ChainFamily, Network, NodeConfig},
};
pub(crate) use execution::Progress as ExecutionProgress;
pub use execution::{ExecutionCheck, Outcome as ExecutionOutcome};

#[derive(Debug, Serialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Verified,
    MissingStateRoot,
    DifferentGenesis,
    DifferentBlock,
    DifferentState,
}

#[derive(Debug, Serialize)]
pub struct Evidence {
    pub node_id: String,
    pub client: String,
    pub version: String,
    pub tip: u64,
    pub genesis: String,
    pub block_hash: String,
    pub state_root: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Divergence {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution: Option<ExecutionCheck>,
    #[serde(skip)]
    shared_hash: Option<String>,
    /// Earliest mismatch contiguous with the requested height in this probe.
    pub earliest_observed: u64,
    pub previous_agreement: Option<u64>,
    pub blocks_examined: u64,
    pub reason: &'static str,
}

#[derive(Debug, Serialize)]
pub struct Comparison {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub divergence: Option<Divergence>,
    pub verdict: Verdict,
    pub network: String,
    pub network_id: u64,
    pub height: u64,
    pub left: Evidence,
    pub right: Evidence,
    pub next_step: &'static str,
}

impl Comparison {
    pub fn verified(&self) -> bool {
        self.verdict == Verdict::Verified
    }

    pub fn summary(&self) -> String {
        format!(
            "{} {} vs {} {} at {} block {}. {:?}. {}",
            self.left.client,
            self.left.version,
            self.right.client,
            self.right.version,
            self.network,
            self.height,
            self.verdict,
            self.next_step
        )
    }
}

pub(crate) fn compare(
    labs: &std::collections::HashMap<String, u32>,
    left: &NodeConfig,
    right: &NodeConfig,
    height: Option<u64>,
    budget: Duration,
) -> Result<Comparison> {
    compare_while(labs, left, right, height, budget, None)
}

pub(crate) fn compare_while(
    labs: &std::collections::HashMap<String, u32>,
    left: &NodeConfig,
    right: &NodeConfig,
    height: Option<u64>,
    budget: Duration,
    active: Option<&dyn Fn() -> bool>,
) -> Result<Comparison> {
    let expected = expected_lab_magic(labs, left, right)?;
    let rpc = scoped_rpc(budget, active, |_| true, |_, _| {});
    let report = compare_with(left, right, height, &rpc)?;
    verify_lab_magic(expected, report.network_id)?;
    Ok(report)
}

/// One read-only request. Only sources actually used for evidence join the
/// pair; an unrelated replica restart must not invalidate a matching pair.
pub(crate) struct InteractivePair<'a> {
    pub repo: &'a crate::repository::Repository,
    pub labs: &'a std::collections::HashMap<String, u32>,
    pub nodes: &'a [NodeConfig],
    pub left: &'a NodeConfig,
    pub right: &'a NodeConfig,
    pub request: RouteRequest<'a>,
}

struct ReadScope<'a> {
    active: &'a dyn Fn() -> bool,
    include: &'a dyn Fn(&NodeConfig) -> bool,
}

impl<'a> RouteRequest<'a> {
    /// A lost session, changed source or revoked grant ends this operation,
    /// even if the remaining calls would otherwise accept incomplete data.
    pub(crate) fn guarding(self, verify: impl Fn() -> Result<bool> + 'a) -> impl Fn() -> bool + 'a {
        let stopped = std::cell::Cell::new(false);
        move || {
            let current = !stopped.get()
                && (self.active)()
                && match verify() {
                    Ok(true) => (self.authorized)(),
                    Ok(false) => (self.active)(),
                    Err(_) => false,
                };
            stopped.set(!current);
            current
        }
    }
}

impl InteractivePair<'_> {
    fn read<T>(&self, run: impl FnOnce(ReadScope<'_>) -> Result<T>) -> Result<T> {
        let members = std::cell::RefCell::new(vec![self.left, self.right]);
        let verify = self.repo.chain_verifier(&members, self.labs)?;
        let current = self.request.guarding(verify);
        let unknown = std::cell::Cell::new(false);
        let include = |node: &NodeConfig| {
            if members.borrow().iter().any(|n| n.id == node.id) {
                return true;
            }
            // Audit picks at most two witnesses, and only on disagreement.
            if let Some(peer) = self.nodes.iter().find(|n| *n == node) {
                members.borrow_mut().push(peer);
                true
            } else {
                unknown.set(true);
                false
            }
        };
        let result = run(ReadScope {
            active: &current,
            include: &include,
        });
        // Incomplete evidence normally yields a partial report. A changed
        // source or a cancelled request must discard even a partial result.
        ensure!(
            !unknown.get() && current(),
            "Comparison source or access changed. Select the nodes again."
        );
        result
    }

    pub(crate) fn compare(&self, height: Option<u64>) -> Result<Comparison> {
        self.read(|scope| {
            compare_while(
                self.labs,
                self.left,
                self.right,
                height,
                Duration::from_secs(12),
                Some(scope.active),
            )
        })
    }

    pub(crate) fn audit(&self, window: Window<'_>) -> Result<Audit> {
        self.read(|scope| {
            audit::audit_while(
                self.labs,
                self.nodes,
                self.left,
                self.right,
                window,
                Duration::from_secs(12),
                Some(scope),
            )
        })
    }
}

fn bounded_rpc(budget: Duration) -> impl Fn(&NodeConfig, &str, Value) -> Result<Value> {
    observed_rpc(budget, |_, _| {})
}

fn observed_rpc<'a>(
    budget: Duration,
    limited: impl Fn(&NodeConfig, bool) + 'a,
) -> impl Fn(&NodeConfig, &str, Value) -> Result<Value> + 'a {
    scoped_rpc(budget, None, |_| true, limited)
}

/// Interactive queries share the usual deadline and connection pool. A
/// cancelled session or HTTP gate stops further reads for this operation.
fn scoped_rpc<'a>(
    budget: Duration,
    active: Option<&'a dyn Fn() -> bool>,
    source_allowed: impl Fn(&NodeConfig) -> bool + 'a,
    limited: impl Fn(&NodeConfig, bool) + 'a,
) -> impl Fn(&NodeConfig, &str, Value) -> Result<Value> + 'a {
    let start = Instant::now();
    let client = ReadOnlyRpc::new(budget.min(Duration::from_secs(3)));
    let stopped = std::cell::Cell::new(false);
    move |node, method, params| {
        ensure!(!stopped.get(), "RPC limit reached for this read");
        let remaining = budget
            .checked_sub(start.elapsed())
            .context("comparison deadline exceeded")?;
        ensure!(!remaining.is_zero(), "comparison timed out");
        let endpoint = node_rpc_endpoint(node);
        let family = node.node_type.family();
        let allowed = || source_allowed(node) && active.is_none_or(|check| check());
        let probe = active.map(|_| TelemetryProbe::new(&endpoint, family, &allowed));
        client
            .read_scoped(
                &endpoint,
                family,
                method,
                params,
                remaining.min(Duration::from_secs(3)),
                probe.as_ref(),
            )
            .map_err(|err| {
                if probe.as_ref().is_some_and(TelemetryProbe::http_limited) {
                    stopped.set(true);
                }
                if matches!(err, crate::chain_state::ChainQueryError::RateLimited { .. }) {
                    limited(
                        node,
                        client.blocked_for(&endpoint, budget.saturating_sub(start.elapsed())),
                    );
                    anyhow::anyhow!(
                        "{} RPC rate limit reached for {method}. Wait before retrying.",
                        node.name
                    )
                } else {
                    anyhow::anyhow!("{} did not return usable data for {method}", node.name)
                }
            })
    }
}

fn expected_lab_magic(
    labs: &std::collections::HashMap<String, u32>,
    left: &NodeConfig,
    right: &NodeConfig,
) -> Result<Option<u32>> {
    let a = labs.get(&left.id).copied();
    let b = labs.get(&right.id).copied();
    if let (Some(a), Some(b)) = (a, b) {
        ensure!(
            a == b,
            "Selected nodes belong to different private labs ({a} and {b})"
        );
    }
    Ok(a.or(b))
}

/// Distinguish a proven chain mismatch from a missing or unreadable response.
#[derive(Debug)]
pub(crate) struct ChainMismatch;
impl std::fmt::Display for ChainMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("巡检来源的网络编号或创世块与预期不一致。")
    }
}

pub(crate) fn require_chain(matches: bool, reason: impl Into<String>) -> Result<()> {
    if !matches {
        return Err(anyhow::Error::msg(ChainMismatch).context(reason.into()));
    }
    Ok(())
}

fn verify_lab_magic(expected: Option<u32>, observed: u64) -> Result<()> {
    if let Some(magic) = expected {
        require_chain(u64::from(magic) == observed,format!(
            "The private lab requires network ID {magic}, but RPC reported {observed}. Check managed configuration and listener ports"))?;
    }
    Ok(())
}

type Call<'a> = dyn Fn(&NodeConfig, &str, Value) -> Result<Value> + 'a;

fn compare_with(
    left: &NodeConfig,
    right: &NodeConfig,
    height: Option<u64>,
    rpc: &Call<'_>,
) -> Result<Comparison> {
    let (network_id, left_tip, right_tip) = pair_identity(left, right, rpc)?;
    let common = left_tip.min(right_tip);
    let height = height.unwrap_or(common);
    ensure!(
        height <= common,
        "height {height} exceeds the common tip {common}"
    );
    let a = evidence(left, left_tip, height, rpc)?;
    let b = evidence(right, right_tip, height, rpc)?;
    let mut report = classify(left, network_id, height, a, b);
    let verdict = report.verdict;
    let mut divergence = match verdict {
        Verdict::DifferentBlock | Verdict::DifferentState => {
            Some(trace(left, right, height, verdict, rpc))
        }
        _ => None,
    };
    if let Some(trace) = divergence
        .as_mut()
        .filter(|_| verdict == Verdict::DifferentState)
    {
        let pinned = trace
            .shared_hash
            .as_deref()
            .unwrap_or(&report.left.block_hash);
        trace.execution = Some(execution::inspect(
            left,
            right,
            trace.earliest_observed,
            pinned,
            rpc,
        ));
    }
    report.divergence = divergence;
    Ok(report)
}

pub(crate) fn distinct_endpoints(left: &NodeConfig, right: &NodeConfig) -> bool {
    left.id != right.id && left.rpc_port != right.rpc_port
}

fn pair_identity(left: &NodeConfig, right: &NodeConfig, rpc: &Call<'_>) -> Result<(u64, u64, u64)> {
    ensure!(
        distinct_endpoints(left, right),
        "select two distinct RPC endpoints"
    );
    ensure!(
        left.network == right.network && left.node_type.family() == right.node_type.family(),
        "select nodes on the same chain family and network"
    );
    for node in [left, right] {
        ensure!(
            node.status.is_running() && node.rpc_port > 0,
            "{} requires a running node with RPC enabled",
            node.name
        );
    }
    let (network_id, left_tip) = identity(left, rpc)?;
    let (right_id, right_tip) = identity(right, rpc)?;
    ensure!(
        network_id == right_id,
        "nodes report different network IDs {network_id} and {right_id}"
    );
    Ok((network_id, left_tip, right_tip))
}

fn classify(
    left: &NodeConfig,
    network_id: u64,
    height: u64,
    a: Evidence,
    b: Evidence,
) -> Comparison {
    let (verdict, next_step) = if public_genesis(left)
        .is_some_and(|expected| a.genesis != expected || b.genesis != expected)
    {
        (Verdict::DifferentGenesis, "At least one genesis hash differs from the configured public network. Check the client preset, committee and data directory before using this pair.")
    } else if a.genesis != b.genesis {
        (Verdict::DifferentGenesis, "Different genesis blocks. Check private chain membership and genesis configuration before comparing execution.")
    } else if a.block_hash != b.block_hash {
        (Verdict::DifferentBlock, "Different block histories. Compare earlier heights and inspect peer sets, headers and validator changes. Do not choose a winner from two nodes.")
    } else if a.state_root.is_none() || b.state_root.is_none() {
        (Verdict::MissingStateRoot, "Block hashes match. Check StateService or state root retention on the missing side before trusting execution.")
    } else if a.state_root != b.state_root {
        (Verdict::DifferentState, "Same block, different execution roots. Pause dependent signing, preserve both stores and compare application logs and hardfork settings against a third client.")
    } else {
        (Verdict::Verified, "The block and state root agree at this height. This does not prove agreement at other heights.")
    };
    Comparison {
        divergence: None,
        verdict,
        next_step,
        network: left.network.to_string(),
        network_id,
        height,
        left: a,
        right: b,
    }
}

// State can reconverge. A binary search that assumes every later root differs
// can skip a discrepancy. Walk a bounded, contiguous range, never bridge gaps.
fn trace(
    left: &NodeConfig,
    right: &NodeConfig,
    height: u64,
    kind: Verdict,
    rpc: &Call<'_>,
) -> Divergence {
    let mut result = Divergence {
        execution: None,
        shared_hash: None,
        earliest_observed: height,
        previous_agreement: None,
        blocks_examined: 1,
        reason: "Reached the 16-block lookback limit",
    };
    for h in (height.saturating_sub(15)..height).rev() {
        let pair = |node: &NodeConfig| -> Result<_> {
            let (block, root) = block_at(node, h, rpc, kind == Verdict::DifferentState)?;
            if kind == Verdict::DifferentState {
                ensure!(root.is_some(), "missing prior state root");
            }
            Ok((block, root))
        };
        let (Ok(a), Ok(b)) = (pair(left), pair(right)) else {
            result.reason = "Earlier evidence unavailable or comparison deadline reached";
            return result;
        };
        result.blocks_examined += 1;
        if a.0 == b.0 && (kind == Verdict::DifferentBlock || a.1 == b.1) {
            result.previous_agreement = Some(h);
            result.reason = if kind == Verdict::DifferentBlock {
                "Previous block hashes match"
            } else {
                "Previous block hashes and state roots match"
            };
            return result;
        }
        if kind == Verdict::DifferentState && a.0 != b.0 {
            result.reason = "Earlier block hashes differ. Check for a moving fork";
            return result;
        }
        if kind == Verdict::DifferentState {
            result.shared_hash = Some(a.0);
        }
        result.earliest_observed = h;
    }
    if result.earliest_observed == 0 {
        result.reason = "Mismatch extends to genesis";
    }
    result
}

/// A pair can agree on the wrong genesis even with the expected magic.
/// The N3 values were independently reproduced with neo-go and neo-rs
/// using the public MainNet and N3 T5 committees, respectively.
pub(crate) fn public_genesis(node: &NodeConfig) -> Option<&'static str> {
    match (node.node_type.family(), node.network) {
        (ChainFamily::NeoX, network) => crate::config::neox_genesis_hash(network),
        (ChainFamily::NeoN3, Network::Private) => None,
        (ChainFamily::NeoN3, Network::Mainnet) => {
            Some("0x1f4d1defa46faa5e7b9b8d3f79a06bec777d7c26c4aa5f6f5899a291daa87c15")
        }
        (ChainFamily::NeoN3, Network::Testnet) => {
            Some("0x9d3276785e7306daf59a3f3b9e31912c095598bbfb8a4476b821b0e59be4c57a")
        }
    }
}

/// Verify a single RPC listener before attributing live identity observations
/// to a configured node. Private networks may use a custom network magic.
pub(crate) fn chain_identity(node: &NodeConfig, lab: Option<u32>) -> Result<(u64, u64, String)> {
    chain_identity_while(node, lab, None)
}

pub(crate) fn chain_identity_while(
    node: &NodeConfig,
    lab: Option<u32>,
    active: Option<&dyn Fn() -> bool>,
) -> Result<(u64, u64, String)> {
    ensure!(
        node.status.is_running() && node.rpc_port != 0,
        "Start the selected node and enable RPC first"
    );
    let rpc = scoped_rpc(Duration::from_secs(5), active, |_| true, |_, _| {});
    let (id, tip) = identity(node, &rpc)?;
    verify_lab_magic(lab, id)?;
    let genesis = checked_genesis(node, &rpc)?;
    Ok((id, tip, genesis))
}

pub(crate) fn node_genesis(node: &NodeConfig) -> Result<String> {
    checked_genesis(node, &bounded_rpc(Duration::from_secs(5)))
}

pub(crate) fn indexed_checkpoint(
    node: &NodeConfig,
    height: u32,
) -> Result<(String, Option<String>)> {
    checkpoint_reader(Duration::from_secs(8))(node, height)
}

pub(crate) fn checkpoint_reader(
    budget: Duration,
) -> impl Fn(&NodeConfig, u32) -> Result<(String, Option<String>)> {
    let rpc = bounded_rpc(budget);
    move |node, height| {
        let height = u64::from(height);
        let point = block_at(node, height, &rpc, true)?;
        ensure!(
            block_at(node, height, &rpc, false)?.0 == point.0,
            "Indexed hash changed during the state root query"
        );
        Ok(point)
    }
}

fn checked_genesis(node: &NodeConfig, rpc: &Call<'_>) -> Result<String> {
    let genesis = block_at(node, 0, rpc, false)?.0;
    require_chain(
        public_genesis(node).is_none_or(|pin| pin == genesis),
        "Unexpected genesis for this public network",
    )?;
    Ok(genesis)
}

fn preset_network_id(node: &NodeConfig) -> u64 {
    match node.node_type.family() {
        ChainFamily::NeoN3 => u64::from(network_magic(node.network)),
        ChainFamily::NeoX => neox_chain_id(node.network, None),
    }
}

fn identity(node: &NodeConfig, rpc: &Call<'_>) -> Result<(u64, u64)> {
    let family = node.node_type.family();
    let id = match family {
        ChainFamily::NeoN3 => {
            let version = rpc(node, "getversion", json!([]))?;
            let magic = version
                .pointer("/protocol/network")
                .and_then(Value::as_u64)
                .context("missing Neo N3 network magic")?;
            ensure!(u32::try_from(magic).is_ok(), "invalid N3 network magic");
            magic
        }
        ChainFamily::NeoX => quantity(&rpc(node, "eth_chainId", json!([]))?)?,
    };
    let expected = preset_network_id(node);
    require_chain(
        id > 0 && (node.network == Network::Private || id == expected),
        format!("{} reports network ID {id}, expected {expected}", node.name),
    )?;
    let tip = match family {
        ChainFamily::NeoN3 => {
            let count = rpc(node, "getblockcount", json!([]))?.as_u64();
            crate::observe::neo_n3::exact_index(node.node_type, count.as_ref())
                .map(u64::from)
                .context("invalid or ambiguous N3 block count")?
        }
        ChainFamily::NeoX => quantity(&rpc(node, "eth_blockNumber", json!([]))?)?,
    };
    Ok((id, tip))
}

fn quantity(value: &Value) -> Result<u64> {
    let hex = value
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .context("missing EVM hex quantity")?;
    ensure!(
        hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid EVM quantity"
    );
    Ok(u64::from_str_radix(hex, 16)?)
}

// Some N3 RPC readers echo the bare or upper-case display form.
fn n3_transaction_id(value: &Value) -> Option<&str> {
    let raw = value.as_str()?;
    let digits = raw
        .strip_prefix("0x")
        .or_else(|| raw.strip_prefix("0X"))
        .unwrap_or(raw);
    (digits.len() == 64 && digits.bytes().all(|b| b.is_ascii_hexdigit())).then_some(digits)
}

/// The requested ID and known block already passed their respective checks.
/// A log may echo an old bare / uppercase transaction ID. Optional aliases
/// must agree and cannot substitute for the transaction's own `txid`.
pub(crate) fn matches_application_log(log: &Value, id: &str, block: &str) -> bool {
    let Some(expected) = id.strip_prefix("0x") else {
        return false;
    };
    let same_tx = |value: &Value| {
        n3_transaction_id(value).is_some_and(|hex| hex.eq_ignore_ascii_case(expected))
    };
    same_tx(&log["txid"])
        && log.get("txId").is_none_or(same_tx)
        && ["blockhash", "blockHash"].into_iter().all(|field| {
            log.get(field)
                .is_none_or(|v| hash(v).is_ok_and(|h| h.eq_ignore_ascii_case(block)))
        })
}

/// RPC clients report GAS as either an integer or its decimal digits.
pub(crate) fn application_gas(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let digits = value.as_str()?;
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()
    })
}

fn hash(value: &Value) -> Result<String> {
    let s = value.as_str().context("missing block hash or state root")?;
    let body = s.strip_prefix("0x").unwrap_or(s);
    ensure!(
        body.len() == 64 && body.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid 256-bit hash"
    );
    Ok(format!("0x{}", body.to_ascii_lowercase()))
}

pub(crate) fn n3_state_root(value: &Value, height: u64) -> Result<String> {
    ensure!(
        value["index"].as_u64() == Some(height),
        "state root for another height"
    );
    hash(&value["roothash"])
}

fn n3_root_at(node: &NodeConfig, height: u64, rpc: &Call<'_>) -> Result<Option<String>> {
    match rpc(node, "getstateroot", json!([height])) {
        Ok(value) if !value.is_null() => n3_state_root(&value, height)
            .with_context(|| {
                format!(
                    "{} returned a state root for another height or an invalid hash",
                    node.name
                )
            })
            .map(Some),
        _ => Ok(None),
    }
}

fn block_at(
    node: &NodeConfig,
    height: u64,
    rpc: &Call<'_>,
    want_root: bool,
) -> Result<(String, Option<String>)> {
    match node.node_type.family() {
        ChainFamily::NeoN3 => {
            let block = hash(&rpc(node, "getblockhash", json!([height]))?)?;
            if !want_root {
                return Ok((block, None));
            }
            Ok((block, n3_root_at(node, height, rpc)?))
        }
        ChainFamily::NeoX => {
            let block = rpc(
                node,
                "eth_getBlockByNumber",
                json!([format!("0x{height:x}"), false]),
            )?;
            ensure!(
                quantity(&block["number"])? == height,
                "unexpected EVM block number"
            );
            let root = if !want_root || block["stateRoot"].is_null() {
                None
            } else {
                Some(hash(&block["stateRoot"])?)
            };
            Ok((hash(&block["hash"])?, root))
        }
    }
}

fn evidence(node: &NodeConfig, tip: u64, height: u64, rpc: &Call<'_>) -> Result<Evidence> {
    let (block_hash, state_root) = block_at(node, height, rpc, true)?;
    let genesis = if height == 0 {
        block_hash.clone()
    } else {
        block_at(node, 0, rpc, false)?.0
    };
    Ok(Evidence {
        node_id: node.id.clone(),
        client: node.node_type.to_string(),
        version: node.runtime_version.clone(),
        tip,
        genesis,
        block_hash,
        state_root,
    })
}

mod audit;
mod coverage;
pub(crate) use audit::{audit, audit_witnesses, run_audit_pass, Audit, DisputedRange, Window};
pub(crate) use coverage::{AuditCursor, Coverage};

/// A bounded monitor pass can leave unsampled blocks even when all the
/// requested evidence was returned. Keep reads and promotions blocked.
#[derive(Debug)]
pub(crate) struct AuditCatchup(DisputedRange);

impl std::fmt::Display for AuditCatchup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f,"Historical evidence is incomplete for blocks {}–{}. Background verification is still pending. Keep monitoring enabled.",self.0.from,self.0.through)
    }
}
impl std::error::Error for AuditCatchup {}

/// Historical disagreements can persist after the common tip has converged.
/// Review the stored height against live RPC evidence before using the pair.
pub(crate) fn verify_open_dispute(
    repo: &crate::repository::Repository,
    left: &NodeConfig,
    right: &NodeConfig,
    pair: &Comparison,
) -> Result<i64> {
    verify_open_dispute_while(repo, left, right, pair, None)
}

fn verify_open_dispute_while(
    repo: &crate::repository::Repository,
    left: &NodeConfig,
    right: &NodeConfig,
    pair: &Comparison,
    active: Option<&dyn Fn() -> bool>,
) -> Result<i64> {
    crate::core::block_cache::review::protect(
        repo,
        &[left, right],
        pair.network_id,
        &pair.left.genesis,
        pair.height,
    )?;
    let cursor = repo.chain_cursor(&left.id, &right.id, pair.network_id, &pair.left.genesis)?;
    if let Some(progress) = cursor.coverage.first_difference() {
        anyhow::bail!("Unresolved transaction output difference at block {}. Run a monitoring pass to verify the original transaction before using this pair.",progress.height)
    }
    if let Some(gap) = cursor.coverage.pending.first() {
        if cursor.disputed.is_none()
            && cursor.coverage.missing == 0
            && cursor.coverage.high_water <= pair.height
        {
            return Err(AuditCatchup(*gap).into());
        }
        anyhow::bail!("Historical evidence is incomplete for blocks {}–{}. Check audit progress and RPC state retention. Keep monitoring enabled until catch-up completes.",gap.from,gap.through);
    }
    let Some(DisputedRange { from, through }) = cursor.disputed else {
        return Ok(cursor.revision);
    };
    ensure!(
        pair.verified() && through <= pair.left.tip.min(pair.right.tip),
        "Historical disagreement in blocks {from}–{through} is still unverified"
    );
    if from == pair.height && through == pair.height {
        return Ok(cursor.revision);
    }
    ensure!(through>=from && through-from<audit::LIMIT,
        "Historical review is still in progress at block {from}. Check monitoring and wait for the interval to clear");
    let old = audit::audit_while(
        &repo.lab_groups()?,
        &[],
        left,
        right,
        Window::Range {
            from,
            through,
            offset: None,
        },
        Duration::from_secs(4),
        active.map(|active| ReadScope {
            active,
            include: &|_| true,
        }),
    )?;
    ensure!(old.verified() && old.focus.network_id==pair.network_id && old.focus.left.genesis==pair.left.genesis,
        "Unresolved historical disagreement in blocks {from}–{through}. Check both clients before continuing");
    Ok(cursor.revision)
}
fn verify_intermediate(
    left: &NodeConfig,
    right: &NodeConfig,
    prior: u64,
    current: u64,
    rpc: &Call<'_>,
) -> Result<()> {
    ensure!(
        current >= prior && current - prior <= audit::LIMIT,
        "Verification interval exceeds the bounded window"
    );
    for height in prior.saturating_add(1)..current {
        let (a, ar) = block_at(left, height, rpc, true)
            .with_context(|| format!("Missing left block {height}"))?;
        let (b, br) = block_at(right, height, rpc, true)
            .with_context(|| format!("Missing right block {height}"))?;
        ensure!(a == b, "Block hash mismatch at intermediate block {height}");
        ensure!(
            ar.is_some() && br.is_some(),
            "State root unavailable at intermediate block {height}"
        );
        ensure!(
            ar == br,
            "State root mismatch at intermediate block {height}"
        );
    }
    Ok(())
}

pub(crate) fn verify_review_interval(
    left: &NodeConfig,
    right: &NodeConfig,
    prior: u64,
    current: u64,
) -> Result<()> {
    verify_intermediate(
        left,
        right,
        prior,
        current,
        &bounded_rpc(Duration::from_secs(8)),
    )
}
mod routes;
pub(crate) use routes::{
    configure_guard, protected_view, recover_automatically, recover_route, routed_read,
    routed_read_while, switch_route, ProtectedPlan, ReadRoute, RouteAudit, RouteIncident,
    RouteRequest, RouteView,
};

#[cfg(test)]
#[path = "../../tests/unit/core/chain_comparison.rs"]
mod tests;
