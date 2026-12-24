use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind,
    System,
};

use crate::types::{NodeConfig, NodeStatus};

/// How long a one-shot caller waits between its two readings.
///
/// Comfortably above `sysinfo`'s 200 ms `MINIMUM_CPU_UPDATE_INTERVAL`, below
/// which a refresh is discarded and the CPU delta is never recomputed.
pub(super) const CPU_SETTLE: Duration = Duration::from_millis(250);

use super::{
    formatter::{clean_usage_percent, percent},
    types::{MetricsSnapshot, MissingProcessMetric, NodeProcessMetrics, SystemMetrics},
};

pub struct MetricsCollector {
    system: System,
    refresh_interval: Duration,
    last_refresh: Option<Instant>,
    /// How many host readings have been taken, for tests that need to tell
    /// a settled first sample from a single baseline refresh.
    #[cfg(test)]
    readings: usize,
}

impl MetricsCollector {
    /// The first refresh establishes the CPU baseline; a long-lived store
    /// settles its cold reading separately with `refresh_settled`.
    pub fn new(refresh_interval: Duration) -> Self {
        Self {
            system: System::new(),
            refresh_interval,
            last_refresh: None,
            #[cfg(test)]
            readings: 0,
        }
    }

    fn read_host(&mut self, _nodes: &[NodeConfig]) -> usize {
        #[cfg(test)]
        {
            self.readings += 1;
        }
        // Keep the host process count, but skip per-thread records, command
        // lines, environments, owners and paths on unrelated processes.
        self.system.refresh_specifics(
            RefreshKind::nothing()
                .with_cpu(CpuRefreshKind::nothing().with_cpu_usage())
                .with_memory(MemoryRefreshKind::nothing().with_ram()),
        );
        let fields = ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cpu()
            .with_memory();
        #[cfg(windows)]
        if let Some(count) = windows_process_count() {
            // Also refresh previous PIDs so that sysinfo retires exited processes.
            let mut pids = self.system.processes().keys().copied().collect::<Vec<_>>();
            pids.extend(
                _nodes
                    .iter()
                    .filter(|n| n.status == NodeStatus::Running)
                    .filter_map(|n| n.pid.map(Pid::from_u32)),
            );
            if !pids.is_empty() {
                pids.sort_unstable();
                pids.dedup();
                self.system.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&pids),
                    true,
                    fields,
                );
            }
            return count;
        }
        self.system
            .refresh_processes_specifics(ProcessesToUpdate::All, true, fields);
        self.system.processes().len()
    }

    pub fn refresh(&mut self, nodes: &[NodeConfig], now: Instant) -> MetricsSnapshot {
        let count = self.read_host(nodes);
        self.last_refresh = Some(now);
        snapshot_from_system(&self.system, nodes, unix_now(), count)
    }

    /// Two readings, a real interval apart, for a caller with nowhere to keep a
    /// collector.
    ///
    /// `sysinfo` computes CPU as a delta between refreshes and discards any
    /// refresh inside its 200 ms minimum, so a single reading is not a CPU
    /// measurement at all — it is the since-boot average on Linux and zero on
    /// macOS. A one-shot CLI command or a support bundle pays a quarter of a
    /// second here and gets a figure that means something; a long-running
    /// server uses `MetricsStore` instead and pays nothing.
    pub fn sample_settled(nodes: &[NodeConfig]) -> MetricsSnapshot {
        Self::new(Duration::ZERO).refresh_settled(nodes)
    }

    /// Take a baseline reading, wait for the minimum interval and read again,
    /// so the returned CPU figure is a delta between two real samples. Used by
    /// the shared store for its first reading: a cold monitor page used to
    /// show the constructor baseline as a percentage.
    pub fn refresh_settled(&mut self, nodes: &[NodeConfig]) -> MetricsSnapshot {
        self.settle_from(nodes, None)
    }

    pub(super) fn prime(&mut self, nodes: &[NodeConfig]) -> Instant {
        self.read_host(nodes);
        Instant::now()
    }

    /// A supervision tick may already have established the CPU baseline.
    pub(super) fn settle_from(
        &mut self,
        nodes: &[NodeConfig],
        baseline: Option<Instant>,
    ) -> MetricsSnapshot {
        let baseline = baseline.unwrap_or_else(|| self.prime(nodes));
        if let Some(wait) = CPU_SETTLE.checked_sub(baseline.elapsed()) {
            std::thread::sleep(wait);
        }
        self.refresh(nodes, Instant::now())
    }

    /// Host readings taken so far; lets a test tell a settled sample, built
    /// from two readings, from a single baseline refresh.
    #[cfg(test)]
    pub(crate) fn readings(&self) -> usize {
        self.readings
    }

    pub(super) fn refresh_due(&self, now: Instant) -> bool {
        self.last_refresh
            .is_none_or(|last_refresh| now.duration_since(last_refresh) >= self.refresh_interval)
    }

    pub fn refresh_if_due(
        &mut self,
        nodes: &[NodeConfig],
        now: Instant,
    ) -> Option<MetricsSnapshot> {
        if self.refresh_due(now) {
            Some(self.refresh(nodes, now))
        } else {
            None
        }
    }
}

/// Windows can report the host total without opening every process handle.
/// If the counter is unavailable, fall back to sysinfo's full process table.
#[cfg(windows)]
fn windows_process_count() -> Option<usize> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetPerformanceInfo, PERFORMANCE_INFORMATION,
    };
    let mut info = PERFORMANCE_INFORMATION::default();
    let size = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    // SAFETY: The API writes into one aligned, writable struct of the supplied size.
    let success = unsafe { K32GetPerformanceInfo(&mut info, size) };
    (success != 0 && info.ProcessCount > 0).then_some(info.ProcessCount as usize)
}

fn snapshot_from_system(
    system: &System,
    nodes: &[NodeConfig],
    captured_at_unix: u64,
    process_count: usize,
) -> MetricsSnapshot {
    let total_memory_bytes = system.total_memory();
    let used_memory_bytes = system.used_memory();
    let system_metrics = SystemMetrics {
        cpu_usage_percent: clean_usage_percent(system.global_cpu_usage()),
        total_memory_bytes,
        used_memory_bytes,
        available_memory_bytes: system.available_memory(),
        memory_usage_percent: percent(used_memory_bytes, total_memory_bytes),
        process_count,
    };

    let mut node_processes = Vec::new();
    let mut missing_processes = Vec::new();

    for node in nodes
        .iter()
        .filter(|node| node.status == NodeStatus::Running)
    {
        let Some(pid) = node.pid else {
            continue;
        };
        if let Some(process) = system.process(Pid::from_u32(pid)) {
            node_processes.push(NodeProcessMetrics {
                node_id: node.id.clone(),
                node_name: node.name.clone(),
                pid,
                cpu_usage_percent: clean_usage_percent(process.cpu_usage()),
                memory_bytes: process.memory(),
                virtual_memory_bytes: process.virtual_memory(),
                run_time_seconds: process.run_time(),
                status: format!("{:?}", process.status()).to_ascii_lowercase(),
            });
        } else {
            missing_processes.push(MissingProcessMetric {
                node_id: node.id.clone(),
                node_name: node.name.clone(),
                pid,
            });
        }
    }

    MetricsSnapshot {
        captured_at_unix,
        system: system_metrics,
        node_processes,
        missing_processes,
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}
