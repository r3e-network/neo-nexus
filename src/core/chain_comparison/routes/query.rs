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

/// A session can end without a database commit. MCP also has a grant
/// stored in the same workspace as the route.
#[derive(Clone, Copy)]
pub(crate) struct RouteRequest<'a> {
    pub active: &'a dyn Fn() -> bool,
    pub authorized: &'a dyn Fn() -> bool,
}

impl<'a> RouteRequest<'a> {
    pub(crate) fn session(active: &'a dyn Fn() -> bool) -> Self {
        Self {
            active,
            authorized: active,
        }
    }
}

/// A live issuer and the original route members must still agree before
/// each interactive read, including retries and the final publication.
/// CLI and unattended callers retain their own pacing and checks.
fn route_scope<'a>(
    repo: &Repository,
    route: &'a ReadRoute,
    members: &'a [&'a NodeConfig],
    active: Option<RouteRequest<'a>>,
    since: Option<crate::repository::ReceiptMark>,
) -> Result<Option<impl Fn() -> bool + 'a>> {
    active
        .map(|request| {
            let verify = repo.route_verifier(route, members, since)?;
            // A fresh route snapshot must also refresh the grant. If the
            // workspace has not changed, only the request lifetime can end.
            Ok(move || match verify() {
                Ok(true) => (request.authorized)(),
                Ok(false) => (request.active)(),
                Err(_) => false,
            })
        })
        .transpose()
}

pub(crate) fn routed_read(
    repo: &Repository,
    name: &str,
    method: &str,
    params: Value,
) -> Result<Answer> {
    routed_read_while(repo, name, method, params, None)
}

pub(crate) fn routed_read_while(
    repo: &Repository,
    name: &str,
    method: &str,
    params: Value,
    active: Option<RouteRequest<'_>>,
) -> Result<Answer> {
    check_params(&params)?;
    read_members(repo, repo.query_route(name)?, method, params, active, None)
}

fn check_params(params: &Value) -> Result<()> {
    ensure!(
        params.is_array() && serde_json::to_vec(params)?.len() <= 65536,
        "Expected a JSON array of public parameters up to 64 KiB"
    );
    Ok(())
}

impl crate::repository::BoundRoute {
    pub(crate) fn query(
        self,
        repo: &Repository,
        method: &str,
        params: Value,
        active: RouteRequest<'_>,
    ) -> Result<Answer> {
        check_params(&params)?;
        read_members(
            repo,
            (self.route, self.primary, self.witness),
            method,
            params,
            Some(active),
            Some(self.mark),
        )
    }
}

fn read_members(
    repo: &Repository,
    (route, current, witness): (ReadRoute, NodeConfig, Option<NodeConfig>),
    method: &str,
    params: Value,
    active: Option<RouteRequest<'_>>,
    since: Option<crate::repository::ReceiptMark>,
) -> Result<Answer> {
    let allowed = match current.node_type.family() {
        ChainFamily::NeoN3 => crate::chain_state::NEO_N3_READ_ONLY_RPC_METHODS,
        ChainFamily::NeoX => crate::chain_state::NEOX_READ_ONLY_RPC_METHODS,
    };
    ensure!(
        allowed.contains(&method),
        "Method is not permitted for this read route"
    );
    let (checked, assurance, query_height, mut result) = if let Some(witness) = witness.as_ref() {
        guarded(
            repo,
            &route,
            [&current, witness],
            method,
            params,
            active,
            since,
        )?
    } else {
        let result = {
            let nodes = [&current];
            let scope = route_scope(repo, &route, &nodes, active, since)?;
            let live = scope.as_ref().map(|f| f as &dyn Fn() -> bool);
            verify_target(repo, &route, &current, live)?;
            let rpc = scoped_rpc(Duration::from_secs(5), live, |_| true, |_, _| {});
            let result = rpc(&current, method, params)?;
            if let Some(current) = live {
                ensure!(current(), "Read route changed during request");
            } else {
                repo.confirm_route(&route, &nodes)?;
            }
            result
        };
        (route, "single_checkpoint", None, result)
    };
    ensure!(
        active.is_none_or(|live| (live.authorized)()),
        "Read request expired"
    );
    if active.is_some() {
        crate::redaction::redact_web_rpc(method, &mut result);
    } else {
        crate::redaction::redact_rpc_result(&mut result);
    }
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
    active: Option<&dyn Fn() -> bool>,
) -> Result<(ReadRoute, u64, Vec<RouteAudit>)> {
    prior.check_presets(nodes)?;
    let [current, witness] = nodes;
    crate::core::block_cache::replica::require_consistent(repo, &nodes)?;
    let mut audits = Vec::new();
    let report = verified_pair_while(
        repo,
        Some(prior),
        current,
        witness,
        &scoped_rpc(Duration::from_secs(8), active, |_| true, |_, _| {}),
        &mut audits,
        active,
    )?;
    let witness_tip = report.right.tip;
    require_caught_up_while(repo, prior, &report, &nodes, &audits, active)?;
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
    nodes: [&NodeConfig; 2],
    method: &str,
    mut params: Value,
    active: Option<RouteRequest<'_>>,
    since: Option<crate::repository::ReceiptMark>,
) -> Result<(ReadRoute, &'static str, Option<u64>, Value)> {
    // Ineligible methods cannot establish a checkpoint or resolve an incident.
    let query = plan(method, &params)?;
    let [current, witness] = nodes;
    let guard = route_scope(repo, prior, &nodes, active, since)?;
    let live_route = guard.as_ref().map(|f| f as &dyn Fn() -> bool);
    let (pin, witness_tip, audits) = verified_pin(repo, prior, nodes, live_route)?;
    // Fingerprint the original request. A later 'latest' sample can
    // acknowledge agreement without claiming a previous block was correct.
    let request_id = Sha256::digest(serde_json::to_vec(&(
        &current.id,
        &witness.id,
        method,
        &params,
    ))?);
    let scope = query.at(&mut params, &pin)?;
    let (result, mode, height, delta) = match scope {
        Scope::Checkpoint(value) => (value, "paired_checkpoint", Some(pin.height), None),
        _ => {
            let live = matches!(scope, Scope::Live);
            ensure!(
                !live || witness_tip == pin.height,
                "This query requires both nodes at the same height. Retry after synchronization"
            );
            let rpc = scoped_rpc(Duration::from_secs(8), live_route, |_| true, |_, _| {});
            let left = rpc(current, method, params.clone())?;
            let right = rpc(witness, method, params.clone())?;
            let agree = left == right;
            if agree {
                compare::validate_agreement(method, &params, &left, &pin)?;
            }
            if agree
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
            // Normalizing hashes can reconcile initially different replies.
            let delta = if agree || a == b {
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
        live_route,
    )?;
    if let Some(field) = delta {
        anyhow::bail!("Route {} response mismatch for {method} at {field} (checkpoint {}). Result withheld. Compare both clients and retry.",prior.name,pin.height);
    }
    Ok((pin, mode, height, result))
}
