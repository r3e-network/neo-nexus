use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RpcHealthMonitorPolicy {
    pub enabled: bool,
    pub interval_seconds: u64,
}

impl RpcHealthMonitorPolicy {
    pub const MIN_INTERVAL_SECONDS: u64 = 10;
    pub const DEFAULT_INTERVAL_SECONDS: u64 = 30;
    pub const MAX_INTERVAL_SECONDS: u64 = 3_600;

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
            return Some("RPC health interval is too short");
        }
        if self.interval_seconds > Self::MAX_INTERVAL_SECONDS {
            return Some("RPC health interval is too long");
        }
        None
    }

    /// One line for the Settings page and the save confirmation.
    ///
    /// The disabled case has to say what stops: with the loop off, nothing
    /// re-evaluates a node, so every chain-state verdict — on the console and in
    /// the public status — keeps the value it held when monitoring was switched
    /// off.
    pub fn describe(self) -> String {
        if self.enabled {
            format!("enabled every {}s", self.interval_seconds)
        } else {
            format!(
                "disabled; interval {}s — chain-state verdicts keep their last value and are not refreshed until monitoring is switched on again",
                self.interval_seconds
            )
        }
    }
}
