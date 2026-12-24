//! The remote federation probe the Settings page configures: rate-limited by
//! its own policy interval and journalling only on a change of status, so a
//! healthy server does not fill the journal with "still healthy".
//!
//! This node's own RPC endpoint used to be probed here too, one node per tick.
//! That probe now lives in [`super::observation`], which samples the fleet on
//! its own thread and writes the same `rpc_health_checks` rows from a richer
//! round. What stays here is the per-node retention the two share.

use std::time::{Duration, Instant};

use log::warn;

use crate::federation::{RemoteFederationClient, RemoteServerProfile};

use super::state::EngineState;
use std::collections::BTreeMap;

const FEDERATION_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const RPC_HEALTH_RETAIN_PER_NODE: usize = 24;

#[derive(Default)]
pub(super) struct Federation {
    last: BTreeMap<String, (Instant, String)>,
}
impl Federation {
    fn next_profile(&mut self, state: &EngineState) -> Option<RemoteServerProfile> {
        let (policy, profiles) = state.repository.federation_monitor_snapshot().ok()?;
        if !policy.enabled {
            return None;
        }
        let interval = policy.interval_duration();
        let now = Instant::now();
        let active: std::collections::HashSet<_> = profiles
            .iter()
            .filter(|p| p.enabled)
            .map(|p| p.id.as_str())
            .collect();
        self.last.retain(|id, _| active.contains(id.as_str()));
        // Oldest due first. A slow first endpoint must not indefinitely
        // starve the tail of a fleet whose scan takes longer than an interval.
        let (_, profile) = profiles
            .into_iter()
            .filter(|p| p.enabled)
            .filter_map(|p| {
                let last = self
                    .last
                    .get(&p.id)
                    .filter(|(_, url)| p.base_url == *url)
                    .map(|(t, _)| *t);
                last.is_none_or(|t| now.duration_since(t) >= interval)
                    .then_some((last, p))
            })
            .min_by_key(|(last, _)| *last)?;
        self.last
            .insert(profile.id.clone(), (now, profile.base_url.clone()));
        Some(profile)
    }

    pub(super) fn probe(&mut self, state: &EngineState) {
        let Some(profile) = self.next_profile(state) else {
            return;
        };
        let report = match RemoteFederationClient::probe(&profile, FEDERATION_TIMEOUT) {
            Ok(report) => report,
            Err(error) => {
                warn!(
                    "neo-nexus: federation probe for {} failed: {error}",
                    profile.name
                );
                return;
            }
        };
        if let Err(e) = state.repository.finish_remote_probe(&profile, &report) {
            warn!("Cannot save remote status: {e}");
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/supervision/probes.rs"]
mod tests;
