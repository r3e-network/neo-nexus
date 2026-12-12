//! A guard is operator-selected and applies only to reads through this route.
//! It never promotes a signer, restarts a node, or selects a winner in a fork.
use super::*;
use crate::types::NodeStatus;

pub(crate) fn configure_guard(
    repo: &Repository,
    prior: &ReadRoute,
    current: &NodeConfig,
    replicas: Option<(&NodeConfig, Option<&NodeConfig>)>,
) -> Result<()> {
    ensure!(prior.node_id == current.id, "Route target changed");
    let mut route = prior.clone();
    let mut nodes = vec![current];
    let mut audits = Vec::new();
    if let Some((witness, standby)) = replicas {
        nodes.push(witness);
        if let Some(other) = standby {
            ensure!(
                repo.load_rpc_health_monitor_policy()?.enabled,
                "Enable workspace RPC monitoring before selecting a standby"
            );
            ensure!(
                witness.id != other.id && witness.rpc_port != other.rpc_port,
                "Choose different witness and standby endpoints"
            );
            nodes.push(other);
        }
        crate::core::block_cache::replica::require_consistent(repo, &nodes)?;
        let rpc = bounded_rpc(Duration::from_secs(12));
        let pair = verified_pair(repo, Some(prior), current, witness, &rpc, &mut audits)?;
        if let Some(standby) = standby {
            let alternate = verified_pair(repo, Some(prior), current, standby, &rpc, &mut audits)?;
            ensure!(
                alternate.height == pair.height
                    && alternate.left.block_hash == pair.left.block_hash
                    && alternate.left.state_root == pair.left.state_root,
                "Guard members did not confirm one checkpoint. Retry after synchronization"
            );
        }
        require_caught_up(repo, prior, &pair, &nodes, &audits)?;
        route = checkpoint(&prior.name, pair)?;
        route.node_id = current.id.clone();
        route.guard = Some(RouteGuard {
            witness_id: witness.id.clone(),
            standby_id: standby.map(|n| n.id.clone()),
        });
    } else {
        ensure!(prior.guard.is_some(), "Route has no active guard");
        route.guard = None;
    }
    repo.save_route(&route, Some(prior), &nodes, &audits)
}

fn find<'a>(nodes: &'a [NodeConfig], id: &str) -> Result<&'a NodeConfig> {
    nodes
        .iter()
        .find(|n| n.id == id)
        .context("Route member missing. Review guard settings")
}

pub(crate) fn recover_automatically(repo: &Repository, route: &ReadRoute) -> Result<ReadRoute> {
    let policy = route.guard.as_ref().context("No verified guard")?;
    let nodes = repo.list_nodes()?;
    let current = find(&nodes, &route.node_id)?;
    ensure!(
        current.status == NodeStatus::Error && current.pid.is_none(),
        "Automatic failover is limited to failed targets without a process"
    );
    let witness = find(&nodes, &policy.witness_id)?;
    let standby = find(
        &nodes,
        policy
            .standby_id
            .as_deref()
            .context("No approved standby")?,
    )?;
    for other in [witness, standby] {
        ensure!(
            current.id != other.id
                && current.rpc_port != other.rpc_port
                && current.network == other.network
                && current.node_type.family() == other.node_type.family(),
            "Route members changed network or endpoint"
        );
    }
    crate::core::block_cache::replica::require_consistent(repo, &[witness, standby])?;
    let mut audits = Vec::new();
    let pair = verified_pair(
        repo,
        Some(route),
        witness,
        standby,
        &bounded_rpc(Duration::from_secs(8)),
        &mut audits,
    )?;
    ensure!(
        pair.left.tip == pair.right.tip,
        "Wait for both replicas to agree at the same tip"
    );
    verify_lab_magic(
        repo.lab_groups()?.get(&current.id).copied(),
        pair.network_id,
    )?;
    if let Some(progress) =
        advance_prefix(repo, route, &pair, &[current, witness, standby], &audits)?
    {
        return Ok(progress);
    }
    let mut new = checkpoint(&route.name, pair)?;
    new.guard = Some(RouteGuard {
        witness_id: witness.id.clone(),
        standby_id: None,
    });
    repo.save_route(&new, Some(route), &[current, witness, standby], &audits)?;
    Ok(new)
}
