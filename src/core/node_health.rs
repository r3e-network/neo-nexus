//! High-level node-health reads for frontends. Frontends (the browser console,
//! a headless CLI) read a node's health through these operations rather than
//! reaching into the repository's row API, so the persistence layer stays behind
//! the core facade and a view does not query SQLite during paint.
//!
//! The split between what is read and what is recomputed here is deliberate.
//! The **verdict** — what state a node is in — is read, never re-derived: it is
//! decided in one place by the observation loop, and a page that decided it
//! again would eventually disagree with the list row next to it. The **numbers**
//! beside it are recomputed from the same stored rounds, because they are
//! presentation rather than judgement and because re-running a pure function
//! over an indexed query is cheaper than another table.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;

use crate::{
    observe::{
        derive_with_rollback_window, reference_heads, stale_sample_seconds, Derived, NodeSample,
        NotSampled, Observation, SampleClass,
    },
    repository::Repository,
    rpc_health::{RpcHealthMonitorPolicy, RpcHealthRecord},
    types::{ChainFamily, Network, NodeConfig},
};

/// The health vocabulary, re-exported so frontends reach it through the facade
/// rather than through `crate::observe` — the same boundary every other shared
/// domain service is behind.
pub use crate::observe::{
    HealthState, HealthTransition, NextStep, NodeHealth, ReferenceHead, StallScope,
};

/// How many rounds a surface looks back over.
///
/// The same window the observation loop derives across, so a page's "blocks per
/// minute" and the verdict beside it were computed from the same evidence.
pub const CHAIN_VIEW_WINDOW: usize = 64;

/// How many changes of state a node's timeline shows by default.
pub const TIMELINE_LENGTH: usize = 12;

/// Seconds as a person would say them.
///
/// Rounded to one unit: an operator scanning a column wants "12m", not
/// "12m 41s", and the precise figure is in the reason sentence beside it.
/// Shared by the console and the CLI so a duration does not read two ways.
pub fn duration_label(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s"),
        60..=3_599 => format!("{}m", seconds / 60),
        3_600..=86_399 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// Everything a surface needs to render one node's chain state.
#[derive(Clone, Debug)]
pub struct NodeChainView {
    pub node_id: String,
    /// The stored verdict. `None` before the first evaluation — which a surface
    /// must render as "not judged yet" rather than as anything reassuring.
    pub health: Option<NodeHealth>,
    pub latest: Option<NodeSample>,
    pub derived: Derived,
    pub reference: ReferenceHead,
}

impl NodeChainView {
    /// How stale the verdict is, in seconds, when there is one.
    pub fn evaluated_seconds_ago(&self, now_unix: u64) -> Option<u64> {
        self.health
            .as_ref()
            .map(|health| health.evaluated_seconds_ago(now_unix))
    }
}

/// Resolve references across the fleet, but only derive measurements for
/// the views the caller will actually render.
struct ChainWindow {
    histories: BTreeMap<String, Vec<NodeSample>>,
    references: BTreeMap<String, ReferenceHead>,
    boundaries: BTreeMap<String, u64>,
    lab_groups: HashMap<String, u32>,
    monitor: Option<RpcHealthMonitorPolicy>,
    lifetime: u64,
    now: u64,
}

impl ChainWindow {
    fn load(
        repository: &Repository,
        nodes: &[NodeConfig],
        now: u64,
        verdicts: impl FnOnce(
            &crate::repository::HealthReader<'_>,
            &mut BTreeMap<String, Vec<NodeSample>>,
        ) -> Result<Vec<NodeHealth>>,
    ) -> Result<(Self, Vec<NodeHealth>)> {
        let (mut histories, monitor, lifetime, boundaries, health, lab_groups) = repository
            .with_health_snapshot(|view| {
                let mut histories = view.fleet_sample_histories(nodes, CHAIN_VIEW_WINDOW)?;
                let monitor = view.monitor().ok();
                // Preserve the fleet fallback without claiming the monitor is on.
                let interval = monitor
                    .unwrap_or_else(RpcHealthMonitorPolicy::enabled_default)
                    .interval_seconds;
                let lifetime = stale_sample_seconds(interval);
                // Process verdicts can exist without any successful RPC sample.
                let boundaries = view.retain_current_process_samples(
                    &mut histories,
                    now.saturating_sub(lifetime.max(crate::metrics::PROCESS_MAX_AGE)),
                )?;
                let health = verdicts(&view, &mut histories)?;
                let lab_groups = if nodes.iter().any(|n| {
                    n.network == Network::Private && n.node_type.family() == ChainFamily::NeoN3
                }) {
                    view.lab_groups()?
                } else {
                    HashMap::new()
                };
                Ok((histories, monitor, lifetime, boundaries, health, lab_groups))
            })?;
        // Filter every potential reference, including sparse identity evidence,
        // before deriving a peer gap. A process state can outlive its event.
        for verdict in &health {
            let Some(at) = process_verdict_boundary(verdict) else {
                continue;
            };
            if let Some(rows) = histories.get_mut(&verdict.node_id) {
                rows.truncate(rows.partition_point(|s| s.sampled_at_unix > at));
            }
        }
        let references = reference_heads(nodes, &histories, now, lifetime);
        Ok((
            Self {
                histories,
                boundaries,
                lab_groups,
                references,
                monitor,
                lifetime,
                now,
            },
            health,
        ))
    }

    fn take_detail(
        &mut self,
        node: &NodeConfig,
        health: Option<NodeHealth>,
        include_trend: bool,
    ) -> NodeChainDetail {
        let id = node.id.as_str();
        let mut history = self.histories.remove(id).unwrap_or_default();
        let network = SampleNetwork {
            lab_magic: if node.network == Network::Private
                && node.node_type.family() == ChainFamily::NeoN3
            {
                self.lab_groups.remove(id)
            } else {
                None
            },
            prior: prior_identity(&history),
        };
        if let Some(expected) = expected_magic(node, network.lab_magic) {
            let policy = self
                .monitor
                .unwrap_or_else(RpcHealthMonitorPolicy::enabled_default);
            let since = self.now.saturating_sub(identity_period(policy));
            trim_foreign_history(&mut history, expected, since);
        }
        let mut history = history.into_iter();
        let reference = self
            .references
            .remove(id)
            .unwrap_or(ReferenceHead::SelfOnly);
        let view = NodeChainView {
            node_id: id.to_owned(),
            health,
            derived: derive_with_rollback_window(
                &crate::observe::measurement_history(node.node_type, history.as_slice()),
                &reference,
                self.now,
                Some(self.lifetime),
            ),
            latest: history.next(),
            reference,
        };
        NodeChainDetail {
            view,
            monitor: self.monitor,
            network,
            last_process_change: self.boundaries.remove(id),
            earlier: if include_trend {
                history.collect()
            } else {
                Vec::new()
            },
        }
    }
}

pub(crate) fn expected_magic(node: &NodeConfig, lab_magic: Option<u32>) -> Option<u32> {
    if node.node_type.family() != ChainFamily::NeoN3 {
        None
    } else if node.network == Network::Private {
        lab_magic
    } else {
        Some(crate::config::network_magic(node.network))
    }
}

pub(crate) fn identity_period(policy: RpcHealthMonitorPolicy) -> u64 {
    SampleClass::Identity
        .default_period()
        .max(policy.interval_duration())
        .as_secs()
}

/// A later matching identity does not reassign intermediate sparse samples
/// from the previous chain. Keep the head itself for the mismatch warning.
fn trim_foreign_history(history: &mut Vec<NodeSample>, expected: u32, since: u64) {
    let mut sparse_start = 0;
    for (index, sample) in history.iter().enumerate() {
        match sample.observed_magic {
            Observation::Known(magic, _) if magic != u64::from(expected) => {
                let inherited = sample.sampled_at_unix >= since
                    && crate::observe::latest_identity(&history[sparse_start..=index]).is_some();
                let keep = if inherited { sparse_start } else { index };
                history.truncate(keep.max(1));
                break;
            }
            Observation::Unknown(NotSampled::NotRecorded | NotSampled::NeverSampled) => {}
            _ => sparse_start = index + 1,
        }
    }
}

/// Assemble the chain view for a whole fleet in one pass.
pub fn fleet_chain_view(
    repository: &Repository,
    nodes: &[NodeConfig],
    now_unix: u64,
) -> Result<Vec<NodeChainView>> {
    let (window, health) = ChainWindow::load(repository, nodes, now_unix, |view, _| {
        view.list_node_health()
    })?;
    Ok(fleet_details(window, nodes, health)
        .into_iter()
        .map(|row| row.view)
        .collect())
}

/// Reuse the same bounded history and policy as a single-node view, but
/// release each node's trend rows immediately when rendering a whole fleet.
pub(crate) fn fleet_chain_details(
    repository: &Repository,
    nodes: &[NodeConfig],
    now_unix: u64,
) -> Result<Vec<NodeChainDetail>> {
    let (window, health) = ChainWindow::load(repository, nodes, now_unix, |view, rows| {
        view.display_health(Some(rows))
    })?;
    Ok(fleet_details(window, nodes, health))
}

fn fleet_details(
    mut window: ChainWindow,
    nodes: &[NodeConfig],
    health: Vec<NodeHealth>,
) -> Vec<NodeChainDetail> {
    let mut health: BTreeMap<String, NodeHealth> = health
        .into_iter()
        .map(|health| (health.node_id.clone(), health))
        .collect();

    nodes
        .iter()
        .map(|node| window.take_detail(node, health.remove(&node.id), false))
        .collect()
}

/// One node's chain view, resolved against the fleet it belongs to.
pub fn node_chain_view(
    repository: &Repository,
    nodes: &[NodeConfig],
    node_id: &str,
    now_unix: u64,
) -> Result<Option<NodeChainView>> {
    Ok(node_chain_detail(repository, nodes, node_id, now_unix)?.map(|detail| detail.view))
}

/// A process record can outlive its event. With a clock rollback, both
/// timestamps must precede a reading before it can describe that process.
pub(crate) fn process_verdict_boundary(h: &NodeHealth) -> Option<u64> {
    matches!(h.state, HealthState::Starting | HealthState::Stopped)
        .then_some(h.evaluated_at_unix.max(h.since_unix))
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SampleNetwork {
    pub lab_magic: Option<u32>,
    pub prior: Option<(u64, u64)>,
}

/// Monitor and identity provenance come from the same bounded read as the
/// displayed head. A carried network magic alone has no observation time.
pub(crate) struct NodeChainDetail {
    pub view: NodeChainView,
    pub monitor: Option<RpcHealthMonitorPolicy>,
    pub network: SampleNetwork,
    pub last_process_change: Option<u64>,
    /// Trend for a single-node page only, newest first, excluding the head.
    pub earlier: Vec<NodeSample>,
}

/// Only a contiguous sequence of successful requests to the same endpoint
/// can carry an infrequently sampled identity forward.
pub(crate) fn prior_identity(history: &[NodeSample]) -> Option<(u64, u64)> {
    if history.first()?.observed_magic.value().is_some() {
        return None;
    }
    crate::observe::latest_identity(history)
}

pub(crate) fn node_chain_detail(
    repository: &Repository,
    nodes: &[NodeConfig],
    id: &str,
    now: u64,
) -> Result<Option<NodeChainDetail>> {
    let Some(node) = nodes.iter().find(|node| node.id == id) else {
        return Ok(None);
    };
    let (mut window, health) = ChainWindow::load(repository, nodes, now, |view, histories| {
        view.detail_health(id, histories)
    })?;
    let current = health.into_iter().find(|row| row.node_id == id);
    Ok(Some(window.take_detail(node, current, true)))
}

/// A node's recent changes of state, newest first.
pub fn node_health_timeline(
    repository: &Repository,
    node_id: &str,
    limit: usize,
) -> Result<Vec<HealthTransition>> {
    repository.recent_health_transitions(node_id, limit)
}

/// The most recent rounds recorded for a node, newest first.
pub fn node_sample_history(
    repository: &Repository,
    node_id: &str,
    limit: usize,
) -> Result<Vec<NodeSample>> {
    repository.recent_node_samples(node_id, limit)
}

/// The most recent RPC health probe recorded for a node, if any.
pub fn latest_node_rpc_health(
    repository: &Repository,
    node_id: &str,
) -> Result<Option<RpcHealthRecord>> {
    repository.latest_rpc_health(node_id)
}

/// The most recent `limit` RPC health probes for a node, newest first — the
/// trend a detail panel shows beneath the current status.
pub fn node_rpc_health_history(
    repository: &Repository,
    node_id: &str,
    limit: usize,
) -> Result<Vec<RpcHealthRecord>> {
    repository.list_rpc_health(node_id, limit)
}
