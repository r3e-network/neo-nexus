//! One long-lived collector, shared, with the recent past kept.
//!
//! Every consumer used to build its own `MetricsCollector::new(Duration::ZERO)`
//! and immediately call `refresh` — the Health page, the Metrics page, the
//! fleet overview, the JSON API and the support bundle. That is two `sysinfo`
//! refreshes back to back, and `sysinfo` refuses to recompute CPU inside its
//! 200 ms minimum interval, so **every CPU figure in the product was the
//! constructor's first sample**: the since-boot average on Linux and
//! effectively zero on macOS. The consequences were not subtle — the "High CPU"
//! filter compared against 50% and therefore never matched, the CPU sort was
//! inert, and `neonexus_system_cpu_usage_percent` could not track load at all.
//!
//! Here the collector is created once and refreshed on the supervision tick, so
//! consecutive samples are a real interval apart and the delta means something.
//!
//! Keeping the samples is what makes a chart possible. The Health page drew a
//! fixed SVG path — the same curve on every host at every moment — captioned
//! "1h Window · 1m Period", with only its right-hand endpoint bound to
//! anything. A ring of real readings replaces it, and the axis can say what it
//! actually covers.

use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard, OnceLock, TryLockError},
    time::{Duration, Instant},
};

use crate::types::NodeConfig;

use super::{
    collector::MetricsCollector,
    types::{MetricsSnapshot, NodeProcessMetrics},
};

/// How often the host is sampled.
///
/// Comfortably above `sysinfo`'s 200 ms minimum, and slow enough that watching
/// the fleet costs less than running it.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(10);

/// A detail page may reuse the last observation for at most three sample intervals.
pub(crate) const PROCESS_MAX_AGE: u64 = 3 * SAMPLE_INTERVAL.as_secs();

/// How many readings are kept.
///
/// At the sample interval above this is one hour, which is what the chart's
/// axis claims and now what it holds.
pub const HISTORY_SAMPLES: usize = 360;

/// One reading of the host, small enough to keep hundreds of.
///
/// Deliberately not a whole `MetricsSnapshot`: the per-process rows are large,
/// they churn as nodes come and go, and nothing plots them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostSample {
    pub at_unix: u64,
    pub cpu_usage_percent: f32,
    pub memory_usage_percent: f32,
}

/// The shared collector and the readings it has taken.
#[derive(Default)]
pub struct MetricsStore {
    inner: OnceLock<Mutex<Inner>>,
}

struct Inner {
    collector: MetricsCollector,
    baseline: Option<Instant>,
    latest: Option<MetricsSnapshot>,
    history: VecDeque<HostSample>,
}

impl MetricsStore {
    /// Reading a node detail must never start a host scan or wait behind one.
    /// Discard any sample belonging to a previous run of this node.
    pub(crate) fn latest_node_process(
        &self,
        node: &NodeConfig,
        now: u64,
        last_process_change: Option<u64>,
    ) -> Option<(u64, NodeProcessMetrics)> {
        let pid = node.pid.filter(|_| node.status.is_running())?;
        let inner = Self::try_lock(self.inner.get()?)?;
        let snapshot = inner.latest.as_ref()?;
        let captured = snapshot.captured_at_unix;
        if now.checked_sub(captured)? > PROCESS_MAX_AGE
            || last_process_change.is_some_and(|at| captured <= at)
        {
            return None;
        }
        snapshot
            .node_process(&node.id)
            .filter(|row| row.pid == pid)
            .map(|row| (captured, row.clone()))
    }

    /// Check before loading the fleet. Release the lock before SQLite access,
    /// then check again in refresh_if_due in case another reader sampled it.
    pub(crate) fn refresh_due(&self) -> bool {
        self.inner.get().is_none_or(|mutex| {
            Self::try_lock(mutex).is_some_and(|inner| inner.refresh_due(Instant::now()))
        })
    }

    /// Take a reading if one is due. Called from the supervision tick.
    pub fn refresh_if_due(&self, nodes: &[NodeConfig]) {
        let Some(mut inner) = Self::try_lock(self.initialized()) else {
            return;
        };
        let now = Instant::now();
        if !inner.refresh_due(now) {
            return;
        }
        // The tick must never wait for CPU deltas. Leave the first reading
        // unpublished until a later tick or an explicit snapshot settles it.
        if inner.latest.is_none() && inner.baseline.is_none() {
            inner.baseline = Some(inner.collector.prime(nodes));
            return;
        }
        let snapshot = inner.collector.refresh(nodes, now);
        inner.remember(snapshot);
    }

    /// The most recent reading, taking one if there is none.
    ///
    /// A page served before the engine's first tick — or in a CLI process with
    /// no engine at all — still gets a snapshot rather than nothing. That first
    /// reading is settled (two refreshes a minimum interval apart) instead of
    /// the constructor baseline, so the CPU percentage it carries was actually
    /// measured; the surfaces still render `captured_at_unix` beside it.
    pub fn snapshot(&self, nodes: &[NodeConfig]) -> MetricsSnapshot {
        let mut inner = self.lock();
        if let Some(latest) = inner.latest.clone() {
            return latest;
        }
        let baseline = inner.baseline;
        let snapshot = inner.collector.settle_from(nodes, baseline);
        inner.remember(snapshot.clone());
        snapshot
    }

    /// Every reading kept, oldest first.
    pub fn history(&self) -> Vec<HostSample> {
        if self.inner.get().is_none() {
            return Vec::new();
        }
        self.lock().history.iter().copied().collect()
    }

    fn initialized(&self) -> &Mutex<Inner> {
        self.inner.get_or_init(|| {
            Mutex::new(Inner {
                collector: MetricsCollector::new(SAMPLE_INTERVAL),
                baseline: None,
                latest: None,
                history: VecDeque::with_capacity(HISTORY_SAMPLES),
            })
        })
    }

    fn try_lock(mutex: &Mutex<Inner>) -> Option<MutexGuard<'_, Inner>> {
        match mutex.try_lock() {
            Ok(inner) => Some(inner),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// A poisoned lock is recovered rather than propagated: a panicked reader
    /// must not take host telemetry down with it for the life of the process.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.initialized()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Inner {
    fn refresh_due(&self, now: Instant) -> bool {
        match self.baseline {
            Some(at) => now.saturating_duration_since(at) >= super::collector::CPU_SETTLE,
            None => self.collector.refresh_due(now),
        }
    }

    fn remember(&mut self, snapshot: MetricsSnapshot) {
        if self.history.len() == HISTORY_SAMPLES {
            self.history.pop_front();
        }
        self.history.push_back(HostSample {
            at_unix: snapshot.captured_at_unix,
            cpu_usage_percent: snapshot.system.cpu_usage_percent,
            memory_usage_percent: snapshot.system.memory_usage_percent,
        });
        self.baseline = None;
        self.latest = Some(snapshot);
    }
}

#[cfg(test)]
#[path = "../../tests/unit/metrics/store/tests.rs"]
mod tests;
