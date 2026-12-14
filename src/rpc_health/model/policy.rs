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

/// How much of one observation pass the sampling loop may spend.
///
/// A sampling pass is blocking I/O on its own thread, so both numbers bound
/// how long a pass can hold that thread: at most this many nodes are contacted
/// per pass, and one call is abandoned after this many seconds. Until now both
/// were fixed at the defaults, which left an operator with an unreachable fleet
/// no way to shorten the worst pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObservationBudget {
    pub max_nodes_per_tick: usize,
    pub probe_timeout_seconds: u64,
}

impl Default for ObservationBudget {
    fn default() -> Self {
        Self {
            max_nodes_per_tick: Self::DEFAULT_MAX_NODES_PER_TICK,
            probe_timeout_seconds: Self::DEFAULT_PROBE_TIMEOUT_SECONDS,
        }
    }
}

impl ObservationBudget {
    pub const MIN_NODES_PER_TICK: usize = 1;
    pub const MAX_NODES_PER_TICK: usize = 32;
    pub const DEFAULT_MAX_NODES_PER_TICK: usize = 4;
    pub const MIN_PROBE_TIMEOUT_SECONDS: u64 = 1;
    pub const MAX_PROBE_TIMEOUT_SECONDS: u64 = 30;
    pub const DEFAULT_PROBE_TIMEOUT_SECONDS: u64 = 3;

    pub fn probe_timeout_duration(self) -> Duration {
        Duration::from_secs(self.probe_timeout_seconds)
    }

    pub fn normalized(self) -> Self {
        Self {
            max_nodes_per_tick: self
                .max_nodes_per_tick
                .clamp(Self::MIN_NODES_PER_TICK, Self::MAX_NODES_PER_TICK),
            probe_timeout_seconds: self.probe_timeout_seconds.clamp(
                Self::MIN_PROBE_TIMEOUT_SECONDS,
                Self::MAX_PROBE_TIMEOUT_SECONDS,
            ),
        }
    }

    pub fn validation_message(self) -> Option<&'static str> {
        if self.max_nodes_per_tick < Self::MIN_NODES_PER_TICK {
            return Some("Observation batch size must be at least 1 node per pass");
        }
        if self.max_nodes_per_tick > Self::MAX_NODES_PER_TICK {
            return Some("Observation batch size must be at most 32 nodes per pass");
        }
        if self.probe_timeout_seconds < Self::MIN_PROBE_TIMEOUT_SECONDS {
            return Some("Observation probe timeout must be at least 1 second");
        }
        if self.probe_timeout_seconds > Self::MAX_PROBE_TIMEOUT_SECONDS {
            return Some("Observation probe timeout must be at most 30 seconds");
        }
        None
    }

    pub fn describe(self) -> String {
        format!(
            "up to {} nodes per pass, {}s per probe",
            self.max_nodes_per_tick, self.probe_timeout_seconds
        )
    }
}
