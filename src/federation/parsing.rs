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
pub(super) fn remote_probe_status(parsed: &ParsedRemoteStatus) -> RemoteProbeStatus {
    let errors = parsed.error_nodes.unwrap_or_default();
    let syncing = parsed.syncing_nodes.unwrap_or_default();
    match (parsed.total_nodes, parsed.running_nodes) {
        // A workspace with no nodes has nothing that can be wrong with it.
        (Some(0), _) if errors == 0 && syncing == 0 => RemoteProbeStatus::Healthy,
        (Some(total), Some(running)) if errors == 0 && syncing == 0 && running >= total => {
            RemoteProbeStatus::Healthy
        }
        // A node down, a node catching up, or counts that were not published
        // at all: none of those is a pass.
        _ => RemoteProbeStatus::Degraded,
    }
}

pub(super) fn format_remote_probe_message(
    name: &str,
    status: RemoteProbeStatus,
    parsed: &ParsedRemoteStatus,
    public_node_count: Option<u64>,
) -> String {
    let total = parsed.total_nodes.or(public_node_count).unwrap_or_default();
    let running = parsed.running_nodes.unwrap_or_default();
    let errors = parsed.error_nodes.unwrap_or_default();
    let blocks = parsed.total_blocks.unwrap_or_default();
    let syncing = parsed.syncing_nodes.unwrap_or_default();
    let syncing_note = if syncing > 0 {
        format!(", {syncing} syncing")
    } else {
        String::new()
    };
    format!(
        "{name} federation probe {}: {running}/{total} running, {errors} errors, {blocks} blocks{syncing_note}",
        status.label()
    )
}

fn json_u64(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(|value| {
        value
            .as_u64()
            .or_else(|| value.as_i64().and_then(|number| u64::try_from(number).ok()))
            .or_else(|| value.as_str()?.parse().ok())
    })
}
