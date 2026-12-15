use std::time::Duration;

use super::{probe::RemoteServerProbeRecord, profile::RemoteServerProfile};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoteFederationMonitorPolicy {
    pub enabled: bool,
    pub interval_seconds: u64,
}

impl RemoteFederationMonitorPolicy {
    pub const MIN_INTERVAL_SECONDS: u64 = 30;
    pub const DEFAULT_INTERVAL_SECONDS: u64 = 120;
    pub const MAX_INTERVAL_SECONDS: u64 = 7_200;

    pub fn enabled_default() -> Self {
        Self {
            enabled: true,
            interval_seconds: Self::DEFAULT_INTERVAL_SECONDS,
        }
    }

    pub fn interval_duration(self) -> Duration {
        Duration::from_secs(self.interval_seconds)
    }

    pub fn normalized(self) -> Self {
        Self {
            enabled: self.enabled,
            interval_seconds: self
                .interval_seconds
                .clamp(Self::MIN_INTERVAL_SECONDS, Self::MAX_INTERVAL_SECONDS),
        }
    }

    pub fn validation_message(self) -> Option<&'static str> {
        if self.interval_seconds < Self::MIN_INTERVAL_SECONDS {
            return Some("Federation probe interval is too short");
        }
        if self.interval_seconds > Self::MAX_INTERVAL_SECONDS {
            return Some("Federation probe interval is too long");
        }
        None
    }

    /// Why a stored probe cannot stand in for the peer state now, or None
    /// when it still describes the configured peer.
    pub fn probe_freshness_reason(
        &self,
        profile: &RemoteServerProfile,
        record: &RemoteServerProbeRecord,
        now_unix: u64,
    ) -> Option<&'static str> {
        let stale_after = self.interval_seconds.saturating_mul(3);
        if !profile.enabled {
            Some("Disabled")
        } else if !self.enabled {
            Some("Monitor off")
        } else if record.base_url != profile.base_url {
            Some("Old URL")
        } else if now_unix.saturating_sub(record.checked_at_unix) > stale_after {
            Some("Stale")
        } else {
            None
        }
    }

    pub fn describe(self) -> String {
        if self.enabled {
            format!("enabled every {}s", self.interval_seconds)
        } else {
            format!("disabled; interval {}s", self.interval_seconds)
        }
    }
}
