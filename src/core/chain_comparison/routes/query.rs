//! A verified checkpoint alone cannot attest an arbitrary business reply.
//! Compare raw values before redaction, then recheck chain and inventory.
use super::*;
use sha2::{Digest, Sha256};
mod compare;
mod views;
use compare::{first_difference, plan, validate, Scope};
pub(crate) use views::{protected_view, RouteView};

#[derive(Serialize)]
pub(crate) struct RouteIncident {
    pub target: String,
    pub witness: String,
    pub method: String,
    pub height: u64,
    pub field: String,
    pub observed: u64,
}

#[derive(Serialize)]
pub(crate) struct Answer {
    route: String,
    method: String,
    target: String,
    witness: Option<String>,
    network_id: u64,
    checkpoint: u64,
    block_hash: String,
    state_root: String,
    assurance: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    query_height: Option<u64>,
    pub result: Value,
}

pub(crate) fn routed_read(
    repo: &Repository,
    name: &str,
    method: &str,
    params: Value,
) -> Result<Answer> {
    ensure!(
        params.is_array() && serde_json::to_vec(&params)?.len() <= 65536,
        "Expected a JSON array of public parameters up to 64 KiB"
    );
    let route = repo.read_route(name)?.context("Unknown read route")?;
    let nodes = repo.list_nodes()?;
    let current = nodes
        .iter()
        .find(|n| n.id == route.node_id)
        .context("Target is missing")?;
    let allowed = match current.node_type.family() {
        ChainFamily::NeoN3 => crate::chain_state::NEO_N3_READ_ONLY_RPC_METHODS,
        ChainFamily::NeoX => crate::chain_state::NEOX_READ_ONLY_RPC_METHODS,
    };
    ensure!(
        allowed.contains(&method),
        "Method is not permitted for this read route"
    );
    let (checked, assurance, query_height, mut result) = if let Some(policy) = &route.guard {
        let witness = nodes
            .iter()
            .find(|n| n.id == policy.witness_id)
            .context("Missing route witness")?;
        guarded(repo, &route, current, witness, method, params)?
    } else {
        verify_target(repo, &route, current)?;
        let result = bounded_rpc(Duration::from_secs(5))(current, method, params)?;
        repo.confirm_route(&route, &[current])?;
        (route, "single_checkpoint", None, result)
    };
    crate::redaction::redact_rpc_result(&mut result);
    Ok(Answer {
        route: checked.name,
        method: method.to_owned(),
        target: checked.node_id,
        witness: checked.guard.map(|g| g.witness_id),
        network_id: checked.network_id,
        checkpoint: checked.height,
        block_hash: checked.block_hash,
        state_root: checked.state_root,
        assurance,
        query_height,
        result,
    })
}

fn verified_pin(
    repo: &Repository,
    prior: &ReadRoute,
    nodes: [&NodeConfig; 2],
) -> Result<(ReadRoute, u64, Vec<RouteAudit>)> {
    let [current, witness] = nodes;
    crate::core::block_cache::replica::require_consistent(repo, &nodes)?;
    let mut audits = Vec::new();
    let report = verified_pair(
        repo,
        Some(prior),
        current,
        witness,
        &bounded_rpc(Duration::from_secs(8)),
        &mut audits,
    )?;
    let witness_tip = report.right.tip;
    require_caught_up(repo, prior, &report, &nodes, &audits)?;
    let mut pin = checkpoint(&prior.name, report)?;
    pin.node_id = current.id.clone();
    pin.guard = prior.guard.clone();
    Ok((pin, witness_tip, audits))
}

fn recheck(pin: &ReadRoute, nodes: [&NodeConfig; 2], live: bool, rpc: &Call<'_>) -> Result<()> {
    for n in nodes {
        let (id, tip) = identity(n, rpc)?;
        ensure!(
            id == pin.network_id && tip >= pin.height && (!live || tip == pin.height),
            "Chain changed during the request. Retry at a stable height"
        );
        check_evidence(pin, &evidence(n, tip, pin.height, rpc)?)?;
    }
    Ok(())
}

fn guarded(
    repo: &Repository,
    prior: &ReadRoute,
    current: &NodeConfig,
    witness: &NodeConfig,
    method: &str,
    mut params: Value,
) -> Result<(ReadRoute, &'static str, Option<u64>, Value)> {
    let nodes = [current, witness];
    let (pin, witness_tip, audits) = verified_pin(repo, prior, nodes)?;
    // Fingerprint the original request. A later 'latest' sample can
    // acknowledge agreement without claiming a previous block was correct.
    let request_id = Sha256::digest(serde_json::to_vec(&(
        &current.id,
        &witness.id,
        method,
        &params,
    ))?);
    let scope = plan(method, &mut params, &pin)?;
    let (result, mode, height, delta) = match scope {
        Scope::Checkpoint(value) => (value, "paired_checkpoint", Some(pin.height), None),
        _ => {
            let live = matches!(scope, Scope::Live);
            ensure!(
                !live || witness_tip == pin.height,
                "This query requires both nodes at the same height. Retry after synchronization"
            );
            let rpc = bounded_rpc(Duration::from_secs(8));
            let left = rpc(current, method, params.clone())?;
            let right = rpc(witness, method, params.clone())?;
            if left == right
                && !left.is_null()
                && matches!(
                    method,
                    "eth_getTransactionReceipt" | "eth_getTransactionByHash"
                )
            {
                compare::confirm_transaction(nodes, method, &params, &left, &pin, &rpc)?;
                if method == "eth_getTransactionReceipt" {
                    execution::receipt_fields(
                        &left,
                        &hash(&params[0])?,
                        quantity(&left["blockNumber"])?,
                        &hash(&left["blockHash"])?,
                        usize::try_from(quantity(&left["transactionIndex"])?)?,
                    )
                    .context("Invalid receipt or inconsistent event metadata")?;
                }
            }
            recheck(&pin, nodes, live, &rpc)?;
            let original = matches!(method, "getstateroot" | "getblockhash").then(|| left.clone());
            let mut a = left;
            let mut b = right;
            let query_height = if let Scope::Indexed(h) = scope {
                h
            } else {
                pin.height
            };
            let valid_left = validate(method, &mut a, query_height, &pin);
            let valid_right = validate(method, &mut b, query_height, &pin);
            let delta = if a == b {
                valid_left?;
                valid_right?;
                None
            } else {
                Some(first_difference(&a, &b))
            };
            (
                original.unwrap_or(a),
                if live {
                    "paired_stable_tip"
                } else {
                    "paired_indexed"
                },
                Some(query_height),
                delta,
            )
        }
    };
    repo.finish_route_read(
        prior,
        &pin,
        nodes,
        &audits,
        (method, &request_id, delta.as_deref()),
    )?;
    if let Some(field) = delta {
        anyhow::bail!("Route {} response mismatch for {method} at {field} (checkpoint {}). Result withheld. Compare both clients and retry.",prior.name,pin.height);
    }
    Ok((pin, mode, height, result))
}
