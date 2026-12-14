use serde_json::Value;

use super::RemoteProbeStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedRemoteStatus {
    pub total_nodes: Option<u64>,
    pub running_nodes: Option<u64>,
    pub syncing_nodes: Option<u64>,
    pub error_nodes: Option<u64>,
    pub total_blocks: Option<u64>,
    pub total_peers: Option<u64>,
}

pub fn parse_public_status(body: &Value) -> ParsedRemoteStatus {
    let status = body.get("status").unwrap_or(body);
    ParsedRemoteStatus {
        total_nodes: json_u64(status, "totalNodes"),
        running_nodes: json_u64(status, "runningNodes"),
        syncing_nodes: json_u64(status, "syncingNodes"),
        error_nodes: json_u64(status, "errorNodes"),
        total_blocks: json_u64(status, "totalBlocks"),
        total_peers: json_u64(status, "totalPeers"),
    }
}

pub(super) fn parse_recognized_status(body: &Value) -> anyhow::Result<ParsedRemoteStatus> {
    let target = body.get("status").unwrap_or(body);
    if !target.is_object() {
        anyhow::bail!("remote status endpoint must return a JSON object");
    }
    let parsed = parse_public_status(body);
    if parsed.total_nodes.is_none()
        && parsed.running_nodes.is_none()
        && parsed.syncing_nodes.is_none()
        && parsed.error_nodes.is_none()
    {
        anyhow::bail!("remote status response is missing recognized node status fields");
    }
    Ok(parsed)
}

/// What a peer's published counts say about its fleet.
///
/// `Healthy` means every node it has is running, none is catching up and none
/// is in error. The rule this replaces asked only whether *one* node was
/// running, so a peer with 1 of 20 nodes up was badged healthy and journalled
/// at Info while its own history page showed the other nineteen.
///
/// A count the peer did not publish is not a count of zero. Reading a missing
/// `errorNodes` as "no errors" badged a peer healthy on the strength of a
/// field it never sent, which is the same mistake as reading one running node
/// as a healthy fleet.
pub(super) fn remote_probe_status(parsed: &ParsedRemoteStatus) -> RemoteProbeStatus {
    match (
        parsed.total_nodes,
        parsed.running_nodes,
        parsed.error_nodes,
        parsed.syncing_nodes,
    ) {
        // A workspace with no nodes has nothing that can be wrong with it, and
        // a count it did not publish cannot describe a node that does not exist.
        (Some(0), _, errors, syncing)
            if errors.is_none_or(|count| count == 0) && syncing.is_none_or(|count| count == 0) =>
        {
            RemoteProbeStatus::Healthy
        }
        // Every published node is running, and the peer said that none is
        // catching up and none is in error.
        (Some(total), Some(running), Some(0), Some(0)) if running >= total => {
            RemoteProbeStatus::Healthy
        }
        // A node down, a node catching up, a node in error, or a count that was
        // not published at all: none of those is a pass.
        _ => RemoteProbeStatus::Degraded,
    }
}

/// The line a probe is journalled and shown with.
///
/// A count the peer did not publish is written as `unknown`. Rendering it as
/// zero told an operator a peer had no errors and no blocks on the strength of
/// fields it never sent.
pub(super) fn format_remote_probe_message(
    name: &str,
    status: RemoteProbeStatus,
    parsed: &ParsedRemoteStatus,
) -> String {
    let syncing_note = match parsed.syncing_nodes {
        Some(syncing) if syncing > 0 => format!(", {syncing} syncing"),
        Some(_) => String::new(),
        None => ", syncing unknown".to_string(),
    };
    format!(
        "{name} federation probe {}: {}/{} running, {} errors, {} blocks{syncing_note}",
        status.label(),
        count_label(parsed.running_nodes),
        count_label(parsed.total_nodes),
        count_label(parsed.error_nodes),
        count_label(parsed.total_blocks),
    )
}

fn count_label(value: Option<u64>) -> String {
    value.map_or_else(|| "unknown".to_string(), |value| value.to_string())
}

fn json_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(|value| {
        value
            .as_u64()
            .or_else(|| value.as_i64().and_then(|number| u64::try_from(number).ok()))
            .or_else(|| value.as_str()?.parse().ok())
    })
}

#[cfg(test)]
#[path = "../../tests/unit/federation/parsing/tests.rs"]
mod tests;
