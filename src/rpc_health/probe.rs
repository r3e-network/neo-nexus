mod call;
mod endpoint;
mod methods;
mod summary;

use std::time::{Duration, Instant};

use anyhow::Context;

use crate::types::{ChainFamily, NodeConfig};

use super::{RpcHealthReport, RpcHealthStatus};
use call::call_method;
use endpoint::normalize_endpoint;
use methods::probe_methods;
use summary::{method_health, summarize_version};

pub fn node_rpc_endpoint(node: &NodeConfig) -> String {
    endpoint::node_rpc_endpoint(node)
}

/// Probes a managed node, asking the methods its own chain family answers.
pub fn probe_node_rpc(node: &NodeConfig, timeout: Duration) -> RpcHealthReport {
    probe_rpc_endpoint_for(node.node_type.family(), &node_rpc_endpoint(node), timeout)
}

/// Probes a bare endpoint with no node behind it — a remote federation peer,
/// or an address typed at the CLI. Those are Neo N3 by default; a Neo X
/// endpoint has to say so, because no probe can tell from a URL alone.
pub fn probe_rpc_endpoint(endpoint: &str, timeout: Duration) -> RpcHealthReport {
    probe_rpc_endpoint_for(ChainFamily::NeoN3, endpoint, timeout)
}

/// Probes an endpoint known to belong to `family`.
pub fn probe_rpc_endpoint_for(
    family: ChainFamily,
    endpoint: &str,
    timeout: Duration,
) -> RpcHealthReport {
    probe_while(family, endpoint, timeout, &|| true)
}

/// The two independent methods share a single wall-clock budget. A fast
/// failure still leaves the other method a chance to give a useful answer.
pub(crate) fn probe_while(
    family: ChainFamily,
    endpoint: &str,
    timeout: Duration,
    current: &dyn Fn() -> bool,
) -> RpcHealthReport {
    let start = Instant::now();
    let methods = probe_methods(family);
    let normalized_endpoint = normalize_endpoint(endpoint);
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(timeout)
        .timeout(timeout)
        .build();

    let mut limited = false;
    let mut call = |method| {
        anyhow::ensure!(!limited, "skipped after HTTP backpressure");
        let remaining = timeout.saturating_sub(start.elapsed());
        anyhow::ensure!(!remaining.is_zero(), "probe deadline reached");
        let reply = call_method(
            &agent,
            &normalized_endpoint,
            method,
            remaining,
            &mut limited,
        )?;
        anyhow::ensure!(start.elapsed() < timeout, "probe deadline reached");
        Ok(reply)
    };
    let version = call(methods.version).and_then(|value| summarize_version(family, &value));
    let block_count = if current() {
        call(methods.height)
            .and_then(|value| methods.block_count(&value).context("invalid block count"))
    } else {
        Err(anyhow::anyhow!("probe cancelled"))
    };

    let methods = vec![
        method_health(methods.version, &version, |label| {
            label
                .as_deref()
                .unwrap_or("version response received")
                .to_owned()
        }),
        method_health(methods.height, &block_count, |count| {
            format!("block count {count}")
        }),
    ];
    let ok_count = methods.iter().filter(|method| method.ok).count();
    let status = match ok_count {
        2 => RpcHealthStatus::Healthy,
        1 => RpcHealthStatus::Degraded,
        _ => RpcHealthStatus::Unreachable,
    };

    RpcHealthReport {
        endpoint: normalized_endpoint,
        status,
        version: version.ok().flatten(),
        block_count: block_count.ok(),
        methods,
    }
}
