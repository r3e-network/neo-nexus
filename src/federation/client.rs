use std::{
    io::Read,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde_json::Value;

use super::{
    parsing::{
        format_remote_probe_message, parse_recognized_status, remote_probe_status,
        ParsedRemoteStatus,
    },
    RemoteProbeStatus, RemoteServerProbeReport, RemoteServerProfile,
};

const MAX_REMOTE_STATUS_BYTES: usize = 64 * 1024;

pub struct RemoteFederationClient;

impl RemoteFederationClient {
    pub fn probe(
        profile: &RemoteServerProfile,
        timeout: Duration,
    ) -> Result<RemoteServerProbeReport> {
        let checked_at_unix = current_unix_time()?;
        if !profile.enabled {
            return Ok(RemoteServerProbeReport {
                profile_id: profile.id.clone(),
                profile_name: profile.name.clone(),
                base_url: profile.base_url.clone(),
                checked_at_unix,
                status: RemoteProbeStatus::Disabled,
                total_nodes: None,
                running_nodes: None,
                syncing_nodes: None,
                error_nodes: None,
                total_blocks: None,
                total_peers: None,
                public_node_count: None,
                message: "remote profile is disabled".to_string(),
            });
        }

        match fetch_public_status(&profile.public_status_url(), timeout) {
            Ok(status) => {
                // The aggregate status document is the intentionally small public
                // federation surface. Do not fetch node inventory merely to count it:
                // names, versions and host/process metrics belong behind operator auth.
                let public_node_count = status.total_nodes;
                let probe_status = remote_probe_status(&status);
                let message = format_remote_probe_message(&profile.name, probe_status, &status);

                Ok(RemoteServerProbeReport {
                    profile_id: profile.id.clone(),
                    profile_name: profile.name.clone(),
                    base_url: profile.base_url.clone(),
                    checked_at_unix,
                    status: probe_status,
                    total_nodes: status.total_nodes,
                    running_nodes: status.running_nodes,
                    syncing_nodes: status.syncing_nodes,
                    error_nodes: status.error_nodes,
                    total_blocks: status.total_blocks,
                    total_peers: status.total_peers,
                    public_node_count,
                    message,
                })
            }
            Err(error) => Ok(RemoteServerProbeReport {
                profile_id: profile.id.clone(),
                profile_name: profile.name.clone(),
                base_url: profile.base_url.clone(),
                checked_at_unix,
                status: RemoteProbeStatus::Unreachable,
                total_nodes: None,
                running_nodes: None,
                syncing_nodes: None,
                error_nodes: None,
                total_blocks: None,
                total_peers: None,
                public_node_count: None,
                message: format!(
                    "{} federation probe {}: {error:#}",
                    profile.name,
                    RemoteProbeStatus::Unreachable.label()
                ),
            }),
        }
    }
}

fn fetch_public_status(url: &str, timeout: Duration) -> Result<ParsedRemoteStatus> {
    let agent = ureq::AgentBuilder::new()
        .timeout(timeout)
        .redirects(0)
        .build();
    let response = match agent.get(url).call() {
        Ok(response) if response.status() == 200 => response,
        Ok(response) => {
            anyhow::bail!("remote status endpoint returned HTTP {}", response.status())
        }
        Err(ureq::Error::Status(status, _)) => {
            anyhow::bail!("remote status endpoint returned HTTP {status}")
        }
        Err(error) => return Err(error).with_context(|| format!("failed to reach {url}")),
    };

    anyhow::ensure!(
        crate::utils::data_headers_allow_parsing(&response),
        "remote status endpoint returned a ranged or HTML response"
    );
    let mut buffer = Vec::new();
    response
        .into_reader()
        .take((MAX_REMOTE_STATUS_BYTES + 1) as u64)
        .read_to_end(&mut buffer)
        .context("failed to read remote status response body")?;
    if buffer.len() > MAX_REMOTE_STATUS_BYTES {
        anyhow::bail!(
            "remote status response exceeded {} byte limit",
            MAX_REMOTE_STATUS_BYTES
        );
    }
    let body: Value =
        serde_json::from_slice(&buffer).context("remote status endpoint did not return JSON")?;
    parse_recognized_status(&body)
}

fn current_unix_time() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before Unix epoch")?
        .as_secs())
}
