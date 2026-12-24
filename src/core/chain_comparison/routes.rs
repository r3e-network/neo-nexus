//! A named read target never transfers signer duties, process ownership or
//! database files. Different clients retain their native, independent stores.
use super::*;
use crate::repository::Repository;

#[derive(Debug, Clone, serde::Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct ReadRoute {
    pub name: String,
    pub node_id: String,
    pub network_id: u64,
    pub genesis: String,
    pub height: u64,
    pub block_hash: String,
    pub state_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<RouteGuard>,
}

impl ReadRoute {
    /// Reject an impossible public checkpoint before contacting either peer.
    /// Private chains retain the existing lab and live identity checks.
    pub(crate) fn check_presets(&self, members: [&NodeConfig; 2]) -> Result<()> {
        for node in members {
            if let Some(genesis) = public_genesis(node) {
                ensure!(
                    self.network_id == preset_network_id(node) && self.genesis == genesis,
                    "路由检查点与节点网络不一致，请核对路由和节点的网络配置。"
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, serde::Deserialize, Serialize, PartialEq, Eq)]
pub(crate) struct RouteGuard {
    pub witness_id: String,
    pub standby_id: Option<String>,
}

/// Revision of the monitor record whose historical gaps and disputes
/// were checked against live RPC. Never persisted inside the route.
pub(crate) struct RouteAudit {
    pub first: String,
    pub second: String,
    pub revision: i64,
}

mod guard;
mod handoff;
mod query;
pub(crate) use guard::{configure_guard, recover_automatically};
pub(crate) use handoff::ProtectedPlan;
pub(crate) use query::{
    protected_view, routed_read, routed_read_while, RouteIncident, RouteRequest, RouteView,
};

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        (1..=48).contains(&name.len())
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
        "Use 1–48 letters, digits, underscores or hyphens for a route"
    );
    Ok(())
}

pub(crate) fn switch_route(
    repo: &Repository,
    name: &str,
    source: &NodeConfig,
    target: &NodeConfig,
) -> Result<ReadRoute> {
    validate_name(name)?;
    let prior = repo.read_route(name)?;
    if let Some(route) = &prior {
        ensure!(
            route.node_id == source.id,
            "Choose the current read target as the first node"
        );
        ensure!(
            route.guard.is_none(),
            "Use --handoff-read-route-json to switch a protected route with its guard intact"
        );
    }
    verify_and_save(repo, name, prior.as_ref(), source, target, None)
}

pub(crate) fn recover_route(
    repo: &Repository,
    name: &str,
    current: &NodeConfig,
    witness: &NodeConfig,
    target: &NodeConfig,
) -> Result<ReadRoute> {
    let prior = repo.read_route(name)?.context("Unknown read route")?;
    ensure!(
        prior.guard.is_none(),
        "Use --handoff-read-route-json for protected recovery with the configured witness"
    );
    ensure!(
        prior.node_id == current.id,
        "The route has a different current target"
    );
    ensure!(
        !current.status.is_active() && current.pid.is_none(),
        "Recovery requires a stopped or failed target with no recorded process. Use a normal switch for a running node"
    );
    for node in [witness, target] {
        ensure!(
            node.id != current.id
                && node.rpc_port != current.rpc_port
                && node.network == current.network
                && node.node_type.family() == current.node_type.family(),
            "Select two other replicas of the original network on separate RPC ports"
        );
    }
    verify_and_save(repo, name, Some(&prior), witness, target, Some(current))
}

fn verify_and_save(
    repo: &Repository,
    name: &str,
    prior: Option<&ReadRoute>,
    reference: &NodeConfig,
    target: &NodeConfig,
    offline: Option<&NodeConfig>,
) -> Result<ReadRoute> {
    crate::core::block_cache::replica::require_consistent(repo, &[reference, target])?;
    let rpc = bounded_rpc(Duration::from_secs(12));
    let mut audits = Vec::new();
    let report = verified_pair(repo, prior, reference, target, &rpc, &mut audits)?;
    let mut nodes = vec![reference, target];
    if let Some(node) = offline {
        verify_lab_magic(repo.lab_groups()?.get(&node.id).copied(), report.network_id)?;
        nodes.push(node);
    }
    if let Some(pin) = prior {
        require_caught_up(repo, pin, &report, &nodes, &audits)?;
    }
    let route = checkpoint(name, report)?;
    repo.save_route(&route, prior, &nodes, &audits)?;
    Ok(route)
}

fn verified_pair(
    repo: &Repository,
    prior: Option<&ReadRoute>,
    reference: &NodeConfig,
    target: &NodeConfig,
    rpc: &Call<'_>,
    audits: &mut Vec<RouteAudit>,
) -> Result<Comparison> {
    verified_pair_while(repo, prior, reference, target, rpc, audits, None)
}

fn verified_pair_while(
    repo: &Repository,
    prior: Option<&ReadRoute>,
    reference: &NodeConfig,
    target: &NodeConfig,
    rpc: &Call<'_>,
    audits: &mut Vec<RouteAudit>,
    active: Option<&dyn Fn() -> bool>,
) -> Result<Comparison> {
    let expected = expected_lab_magic(&repo.lab_groups()?, reference, target)?;
    let mut report = compare_with(reference, target, None, rpc)?;
    verify_lab_magic(expected, report.network_id)?;
    ensure!(report.verified(), "Cannot switch. {}", report.summary());
    let revision = verify_open_dispute_while(repo, reference, target, &report, active)?;
    let [mut first, mut second] = [reference.id.clone(), target.id.clone()];
    if first > second {
        std::mem::swap(&mut first, &mut second);
    }
    audits.push(RouteAudit {
        first,
        second,
        revision,
    });
    ensure!(
        report.height > 0 && report.right.tip >= report.left.tip,
        "Wait for the new node to catch up and verify a post-genesis block"
    );
    if let Some(pin) = prior {
        ensure!(
            report.network_id == pin.network_id
                && report.right.genesis == pin.genesis
                && report.height >= pin.height,
            "Replicas changed chain or fell behind the saved checkpoint"
        );
        // Even if clients agree now, an old execution discrepancy can be hidden
        // by later writes. Check both histories against the last accepted pin.
        if report.height == pin.height {
            check_evidence(pin, &report.right)?;
            return Ok(report);
        }
        for node in [reference, target] {
            let (block, root) = block_at(node, pin.height, rpc, true)?;
            ensure!(
                block == pin.block_hash && root.as_ref() == Some(&pin.state_root),
                "{} does not match the saved checkpoint at block {}",
                node.name,
                pin.height
            );
        }
        let through = pin.height.saturating_add(audit::LIMIT);
        if through < report.height {
            let a = evidence(reference, report.left.tip, through, rpc)?;
            let b = evidence(target, report.right.tip, through, rpc)?;
            report = classify(reference, report.network_id, through, a, b);
            ensure!(
                report.verified() && report.left.genesis == pin.genesis,
                "Could not verify the next checkpoint at block {through}"
            );
        }
        verify_intermediate(reference, target, pin.height, report.height, rpc)?;
    }
    Ok(report)
}

/// Persist only the consecutive, verified prefix on a long gap. The original
/// destination, approved replicas and guard stay in force until the full tip
/// is reached. No partial pass authorizes a routed read or failover.
fn require_caught_up(
    repo: &Repository,
    pin: &ReadRoute,
    report: &Comparison,
    nodes: &[&NodeConfig],
    audits: &[RouteAudit],
) -> Result<()> {
    require_caught_up_while(repo, pin, report, nodes, audits, None)
}

fn require_caught_up_while(
    repo: &Repository,
    pin: &ReadRoute,
    report: &Comparison,
    nodes: &[&NodeConfig],
    audits: &[RouteAudit],
    active: Option<&dyn Fn() -> bool>,
) -> Result<()> {
    if let Some(partial) = advance_prefix_while(repo, pin, report, nodes, audits, active)? {
        anyhow::bail!("Verified through block {} of {}. Target unchanged. Retry to continue checking the interval.", partial.height, report.left.tip)
    }
    Ok(())
}

fn advance_prefix(
    repo: &Repository,
    pin: &ReadRoute,
    report: &Comparison,
    nodes: &[&NodeConfig],
    audits: &[RouteAudit],
) -> Result<Option<ReadRoute>> {
    advance_prefix_while(repo, pin, report, nodes, audits, None)
}

fn advance_prefix_while(
    repo: &Repository,
    pin: &ReadRoute,
    report: &Comparison,
    nodes: &[&NodeConfig],
    audits: &[RouteAudit],
    active: Option<&dyn Fn() -> bool>,
) -> Result<Option<ReadRoute>> {
    if report.height == report.left.tip {
        return Ok(None);
    }
    let mut partial = pin.clone();
    partial.height = report.height;
    partial.block_hash = report.left.block_hash.clone();
    partial.state_root = report
        .left
        .state_root
        .clone()
        .context("Missing checkpoint root")?;
    repo.save_route_while(&partial, Some(pin), nodes, audits, active)?;
    Ok(Some(partial))
}

fn checkpoint(name: &str, report: Comparison) -> Result<ReadRoute> {
    Ok(ReadRoute {
        name: name.into(),
        node_id: report.right.node_id,
        network_id: report.network_id,
        genesis: report.right.genesis,
        height: report.height,
        block_hash: report.right.block_hash,
        state_root: report
            .right
            .state_root
            .context("Missing verified state root")?,
        guard: None,
    })
}

fn verify_target(
    repo: &Repository,
    route: &ReadRoute,
    node: &NodeConfig,
    active: Option<&dyn Fn() -> bool>,
) -> Result<()> {
    verify_lab_magic(repo.lab_groups()?.get(&node.id).copied(), route.network_id)?;
    ensure!(
        public_genesis(node).is_none_or(|expected| route.genesis == expected),
        "The route checkpoint does not belong to the configured public network"
    );
    ensure!(
        node.status.is_running() && node.rpc_port > 0,
        "Read target is offline or RPC is disabled. Check the route on the Compare nodes page"
    );
    let rpc = scoped_rpc(Duration::from_secs(6), active, |_| true, |_, _| {});
    let (id, tip) = identity(node, &rpc)?;
    ensure!(
        id == route.network_id && tip >= route.height,
        "The selected replica changed chain or fell behind its checkpoint"
    );
    check_evidence(route, &evidence(node, tip, route.height, &rpc)?)?;
    crate::core::block_cache::review::protect(repo, &[node], id, &route.genesis, tip)?;
    repo.confirm_route(route, &[node])
}

fn check_evidence(route: &ReadRoute, current: &Evidence) -> Result<()> {
    ensure!(
        current.genesis == route.genesis
            && current.block_hash == route.block_hash
            && current.state_root.as_ref() == Some(&route.state_root),
        "The selected replica no longer matches the verified checkpoint at block {}",
        route.height
    );
    Ok(())
}
