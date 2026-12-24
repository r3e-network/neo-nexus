use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc},
    thread::{self, JoinHandle},
    time::Duration,
};

use anyhow::Context;
use log::warn;

use crate::{
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    logs::{
        cursor::{CursorStore, FileIdentity, BASELINE_READ_WINDOW},
        observations::LogObservations,
    },
    repository::Repository,
};

const LOG_COLLECTION_INTERVAL: Duration = Duration::from_secs(30);

use super::model::{self, DEFAULT_STOP_GRACE_PERIOD};

mod child;
mod lifecycle;
mod reap;
mod spawn;

pub use lifecycle::LAUNCH_SETTLE_WINDOW;

use child::ManagedChild;

pub struct ProcessSupervisor {
    pub(crate) neofs: HashMap<String, crate::neofs::Slot>,
    children: HashMap<String, ManagedChild>,
    stop_grace_period: Duration,
    adapters: model::NodeAdapters,
    log_observations: Arc<LogObservations>,
}

impl Default for ProcessSupervisor {
    fn default() -> Self {
        Self {
            children: HashMap::new(),
            neofs: HashMap::new(),
            stop_grace_period: DEFAULT_STOP_GRACE_PERIOD,
            adapters: model::NodeAdapters::initialized(),
            log_observations: Arc::new(LogObservations::default()),
        }
    }
}

impl ProcessSupervisor {
    pub fn with_stop_grace_period(stop_grace_period: Duration) -> Self {
        Self {
            children: HashMap::new(),
            neofs: HashMap::new(),
            stop_grace_period,
            adapters: model::NodeAdapters::initialized(),
            log_observations: Arc::new(LogObservations::default()),
        }
    }

    /// Forget every child **without terminating it**.
    ///
    /// [`Drop`] kills what is still registered, which is what a desktop shell
    /// wants and what a one-shot `--node-start` must not do: without this, the
    /// CLI reports a node as started and then kills it on the way out of the
    /// process. Dropping the stored handle is not itself a signal — `ManagedChild`
    /// has no `Drop`, and dropping a `std::process::Child` leaves the OS process
    /// running.
    pub fn disown_all(&mut self) {
        self.children.clear();
    }

    /// Forget one child without terminating it, for the case where a single
    /// process is handed over to someone else to supervise.
    pub fn disown(&mut self, process_id: &str) -> bool {
        self.children.remove(process_id).is_some()
    }

    /// Whether this supervisor can actually control `node_id` — i.e. holds the
    /// handle it was started with. A node can be alive in the database and
    /// unmanaged here, and reporting the two as the same thing is how a
    /// "stopped" node keeps running.
    pub fn is_managing(&self, node_id: &str) -> bool {
        self.children.contains_key(node_id)
    }

    /// Both node and NeoFS processes enter this map through start_process_inner.
    /// The separate NeoFS slot may remain while a retry is pending.
    pub(crate) fn has_managed_children(&self) -> bool {
        !self.children.is_empty()
    }

    /// Every node this supervisor can control.
    pub fn managed_node_ids(&self) -> Vec<String> {
        self.children.keys().cloned().collect()
    }

    /// When this supervisor spawned `node_id`, in unix seconds.
    ///
    /// `None` for a node it does not hold the handle for — one adopted from a
    /// previous run, or started outside the workbench. The health layer reads
    /// that as "uptime unknown" rather than assuming a value, because a guessed
    /// uptime either excuses a genuinely silent node or denies a slow-starting
    /// one the grace its client needs.
    pub fn started_at_unix(&self, node_id: &str) -> Option<u64> {
        self.children
            .get(node_id)
            .map(ManagedChild::started_at_unix)
    }

    /// Get reference to adapter registry.
    pub fn adapters(&self) -> &model::NodeAdapters {
        &self.adapters
    }

    /// The shared log observations store, so the web layer can read the same sync
    /// snapshots the collection worker publishes instead of re-reading log files.
    pub(crate) fn observations(&self) -> &Arc<LogObservations> {
        &self.log_observations
    }
}

impl Drop for ProcessSupervisor {
    fn drop(&mut self) {
        for (_id, mut managed) in self.children.drain() {
            managed.terminate_on_drop();
        }
    }
}

impl ProcessSupervisor {
    /// Start a blocking worker that samples workspace logs immediately and every 30 seconds,
    /// using this supervisor's existing parser adapters. This method requires exclusive
    /// ownership: if another caller already claims the lease, we return an error rather
    /// than spawning a second collector for the same workspace. The returned lease moves
    /// into Engine so only the engine owns the collection loop for this data_dir/logs.
    ///
    /// The worker reads the latest bounded tail (64 KiB) per node and records new events
    /// through shared observations. It never locks the supervisor, and API consumers read
    /// the same snapshots via the observations store instead of holding a file lock.
    ///
    /// `log_dir` must be the workspace's `logs` directory, as used for launch. To shut down,
    /// drop the lease; the worker checks the `stop` flag and exits promptly.
    pub(crate) fn start_log_collection(
        &self,
        repository: &Repository,
        log_dir: PathBuf,
        stop: Arc<AtomicBool>,
    ) -> anyhow::Result<(Arc<LogObservations>, JoinHandle<()>)> {
        let store = Arc::clone(&self.log_observations);

        // Claim exclusive lease before spawning worker. Move the lease into the
        // worker so it remains held for the worker's full lifetime and is
        // released deterministically when Engine joins that worker.
        let lease = store.claim()?;

        let adapters = self.adapters.clone();
        let repository = repository.clone();
        let store_for_return = Arc::clone(&store);

        let worker = thread::Builder::new()
            .name("neonexus-log-collector".to_string())
            .spawn(move || {
                use std::sync::atomic::Ordering;

                // Keep the exclusive collection lease alive until this worker
                // exits; dropping it here clears the collecting flag for the
                // next Engine.
                let _lease = lease;
                // Each worker owns its own CursorStore for incremental tracking
                let mut cursors = CursorStore::new();

                while !stop.load(Ordering::Relaxed) {
                    match repository.list_nodes() {
                        Ok(nodes) => {
                            let node_ids: HashSet<_> =
                                nodes.iter().map(|node| node.id.as_str()).collect();
                            store.retain(&node_ids);
                            cursors.retain(&node_ids);
                            for node in &nodes {
                                if stop.load(Ordering::Relaxed) {
                                    break;
                                }
                                if let Some(parser) = adapters.get_log_parser(&node.node_type) {
                                    let log_path = super::log_path_for(&log_dir, node);
                                    if let Err(error) = Self::collect_single_node_logs(
                                        &repository,
                                        node,
                                        parser,
                                        &log_path,
                                        &store,
                                        &mut cursors,
                                    ) {
                                        warn!(
                                            "neo-nexus: log collection for {} failed: {error:#}",
                                            node.name
                                        );
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            warn!("neo-nexus: log collection unavailable: {error:#}");
                        }
                    }
                    thread::park_timeout(LOG_COLLECTION_INTERVAL);
                }
            })
            .context("failed to start the NeoNexus log collector")?;

        Ok((store_for_return, worker))
    }

    /// Incremental log collection using cursor-based byte offsets and file identity.
    ///
    /// Baseline: first read (or reset due to rotation/truncation) reads tail-64K but does NOT
    /// emit historical fatals - only new append-only content generates events. This matches the
    /// requirement that initial collection establishes a sync baseline without flooding with
    /// pre-existing errors.
    ///
    /// Append: subsequent reads only process new bytes beyond byte_offset, using partial-line
    /// handling to avoid splitting lines across rounds.
    ///
    /// Rotation/Truncation: detected via FileIdentity mismatch (generation/device_id change)
    /// or size decrease; triggers cursor reset and baseline behavior.
    ///
    /// Budget: enforces GLOBAL_BUFFER_LIMIT / NODE_BUFFER_LIMIT using acquire_budget/
    /// release_budget to make those constants live code.
    ///
    /// Sync progress deduplication compares against observations state and only publishes after
    /// DB success so failures don't advance offset.
    fn collect_single_node_logs(
        repository: &Repository,
        node: &crate::types::NodeConfig,
        parser: &dyn model::LogParserAdapter,
        log_path: &std::path::Path,
        observations: &Arc<LogObservations>,
        cursors: &mut CursorStore,
    ) -> anyhow::Result<()> {
        use std::fs;

        // Inspect once, and never invalidate a checkpoint on transient I/O errors.
        let identity = log_file_identity(log_path, fs::metadata(log_path))?;
        let changed = cursors.detect_file_change(&node.id, identity).is_some();
        let Some(identity) = identity else {
            return Ok(());
        };
        let file_size = identity.file_size;
        let cursor = cursors.get_cursor(&node.id);
        let byte_offset = cursor.map_or(0, |cursor| cursor.byte_offset);
        let is_baseline = changed || cursor.is_none() || file_size < byte_offset;
        if file_size == 0 && is_baseline {
            // An empty file is a valid baseline. Its first append is new evidence.
            cursors.get_or_create(node).reset(identity);
            return Ok(());
        }
        if !is_baseline && file_size == byte_offset {
            return Ok(());
        }

        let (remaining_bytes, remaining_lines) = cursors.remaining_budget();
        let max_chunk = crate::logs::cursor::NODE_BUFFER_LIMIT.min(remaining_bytes);
        if max_chunk == 0 || remaining_lines == 0 {
            return Ok(());
        }
        let read_start = if is_baseline {
            file_size.saturating_sub(BASELINE_READ_WINDOW.min(max_chunk) as u64)
        } else {
            byte_offset
        };
        let length = (file_size - read_start).min(max_chunk as u64) as usize;
        let read_result = optional_log_read(Self::read_range(
            log_path,
            read_start,
            length,
            file_size,
            remaining_lines,
            is_baseline,
        ))?;
        if let Some((raw_bytes_read, content)) = read_result {
            if raw_bytes_read == 0 {
                return Ok(());
            }
            // Check budget before processing
            let extra_bytes = raw_bytes_read;
            let extra_lines = content.lines().count();

            if !cursors.can_accept(extra_bytes, extra_lines) {
                // Skip this round if over budget - will retry next interval
                return Ok(());
            }

            // Acquire budget quota
            let (allowed_bytes, allowed_lines) = cursors.acquire_budget(extra_bytes, extra_lines);
            if allowed_bytes == 0 && allowed_lines == 0 {
                // No allowance granted
                return Ok(());
            }

            // Process the content
            let mut observations_to_record = Vec::new();

            // Baseline reads do NOT emit historical fatals - only append-only new content does
            // This prevents flooding when collection starts and avoids replaying pre-existing errors
            if !is_baseline {
                // Detect fatals with message de-sensitization - only for append content
                for error in parser.detect_fatal_errors(&content) {
                    observations_to_record.push(NewRuntimeEvent {
                        node_id: Some(node.id.clone()),
                        node_name: Some(node.name.clone()),
                        kind: EventKind::LogFatalErrorDetected,
                        severity: EventSeverity::Critical,
                        message: if error.occurrences == 1 {
                            format!(
                                "{}: log tail line {}: [{}] - {}",
                                node.name, error.line_number, error.pattern, error.suggestion
                            )
                        } else {
                            format!(
                                "{}: {} occurrences in log tail lines {}-{}: [{}] - {}",
                                node.name,
                                error.occurrences,
                                error.line_number,
                                error.last_line_number,
                                error.pattern,
                                error.suggestion
                            )
                        },
                    });
                }
            }

            // Extract and queue sync progress - always run for both baseline and append
            let mut lines: Vec<&str> = content.lines().rev().take(20).collect();
            lines.reverse();
            let pending_sync = parser.extract_sync_progress(&lines).and_then(|sync| {
                Self::queue_sync_if_changed(
                    observations,
                    node,
                    &mut observations_to_record,
                    sync.current_height,
                    sync.target_height,
                    sync.sync_percentage,
                    sync.peers_connected as i32,
                )
            });

            // Batch insert ensures all-or-nothing for retries. If the DB write fails we
            // return before advancing the cursor, so the same region is retried next round.
            if !observations_to_record.is_empty() {
                if let Err(error) = repository.record_event_batch(&observations_to_record) {
                    // Release the reserved budget and leave the offset untouched. The
                    // dedup state stayed untouched too, so the retrying round queues
                    // the same progress again instead of believing it was shown.
                    cursors.release_budget(allowed_bytes, allowed_lines);
                    return Err(error);
                }
            }
            // Only now, with the batch durably in the database, may the progress
            // count as published. Marking it earlier would let one failed write
            // suppress this progress forever.
            if let Some((progress, epoch)) = pending_sync {
                observations.publish(node, epoch, Some(Arc::new(progress)));
            }

            // Bind the inspected generation only after the whole batch commits.
            if is_baseline {
                let cursor = cursors.get_or_create(node);
                cursor.reset(identity);
                cursor.advance(read_start + raw_bytes_read as u64);
            } else if let Some(cursor) = cursors.get_cursor_mut(&node.id) {
                cursor.advance(raw_bytes_read as u64);
                cursor.bind_identity(identity);
            }
            cursors.release_budget(allowed_bytes, allowed_lines);
        }

        Ok(())
    }

    /// Helper to read a bounded byte range `[start, start+length)` from file,
    /// aligning partial multi-chunk reads to the last newline boundary when
    /// more unread bytes follow. Returns `(raw_bytes_consumed, utf8_lossy_text)`.
    fn read_range(
        path: &std::path::Path,
        start: u64,
        length: usize,
        file_size: u64,
        max_lines: usize,
        is_baseline: bool,
    ) -> anyhow::Result<(usize, String)> {
        use std::fs::File;
        use std::io::{Read, Seek, SeekFrom};

        let mut file =
            File::open(path).with_context(|| format!("failed to open log {}", path.display()))?;
        file.seek(SeekFrom::Start(start))
            .with_context(|| format!("failed to seek log {}", path.display()))?;

        let mut buffer = vec![0u8; length];
        let mut bytes_read = file
            .read(&mut buffer)
            .with_context(|| format!("failed to read log {}", path.display()))?;
        if bytes_read == 0 {
            return Ok((0, String::new()));
        }

        if is_baseline {
            // Only the newest lines can inform the initial sync status. Consume
            // the entire window so older fatals never replay as fresh appends.
            let end = bytes_read - usize::from(buffer[bytes_read - 1] == b'\n');
            let first = buffer[..end]
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, byte)| **byte == b'\n')
                .nth(max_lines - 1)
                .map_or(0, |(index, _)| index + 1);
            return Ok((
                bytes_read,
                String::from_utf8_lossy(&buffer[first..bytes_read]).into_owned(),
            ));
        }
        // Cap at `max_lines` newlines so dense short-line logs stay within the
        // line budget and advance cleanly instead of retrying the same offset.
        if max_lines > 0 {
            let mut seen_lines = 0usize;
            for (idx, &byte) in buffer[..bytes_read].iter().enumerate() {
                if byte == b'\n' {
                    seen_lines += 1;
                    if seen_lines >= max_lines {
                        bytes_read = idx + 1;
                        break;
                    }
                }
            }
        }

        // If more unread data follows in the file, stop at the last newline so
        // lines are not split mid-token across collection rounds.
        let has_more = start.saturating_add(bytes_read as u64) < file_size;
        if has_more {
            if let Some(last_nl) = buffer[..bytes_read].iter().rposition(|&b| b == b'\n') {
                bytes_read = last_nl + 1;
            }
        }

        Ok((
            bytes_read,
            String::from_utf8_lossy(&buffer[..bytes_read]).into_owned(),
        ))
    }

    /// Queue a sync-progress event when it differs from what was last committed.
    ///
    /// Returns the progress together with the epoch it was read under, so the
    /// caller can move the dedup state only once the batch it rode in reached
    /// the database. Marking the state at queue time would let a single failed
    /// write suppress this progress forever: the retrying round would compare
    /// against a sample the operator never saw and decide there is no news.
    fn queue_sync_if_changed(
        observations: &Arc<LogObservations>,
        node: &crate::types::NodeConfig,
        observations_to_record: &mut Vec<NewRuntimeEvent>,
        current_height: u64,
        target_height: u64,
        sync_percentage: f32,
        peers_connected: i32,
    ) -> Option<(crate::supervisor::model::SyncProgress, u64)> {
        let existing = observations.last_published(node);
        let new_progress = crate::supervisor::model::SyncProgress {
            current_height,
            target_height,
            sync_percentage,
            peers_connected: peers_connected as u32,
        };

        let needs_update = match existing {
            Some(ep) => {
                ep.current_height != current_height
                    || ep.target_height != target_height
                    || (ep.sync_percentage - sync_percentage).abs() > 0.01
                    || ep.peers_connected != peers_connected as u32
            }
            None => true,
        };

        if needs_update {
            let message = format!(
                "{}/{} blocks ({:.1}%)",
                current_height, target_height, sync_percentage
            );

            // Record event for the update
            observations_to_record.push(NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::SyncProgressRecorded,
                severity: EventSeverity::Info,
                message,
            });

            let epoch = observations.epoch(&node.id);
            Some((new_progress, epoch))
        } else {
            None
        }
    }
}

/// Read the log file identity and size, distinguishing absence from a failed inspection.
///
/// Only NotFound means there is no log to tail. Any other metadata failure is
/// returned so the collector warns instead of silently treating the log as
/// missing and stalling its observations.
fn log_file_identity(
    log_path: &std::path::Path,
    metadata: std::io::Result<std::fs::Metadata>,
) -> anyhow::Result<Option<FileIdentity>> {
    match metadata {
        Ok(metadata) => Ok(Some(crate::logs::cursor::file_identity(
            log_path, &metadata,
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => {
            Err(error).with_context(|| format!("failed to inspect log {}", log_path.display()))
        }
    }
}

/// Treat a read that lost the file as absence, and keep other read failures.
///
/// A log rotated or removed between the size read and opening the range is not
/// an error; a permission refusal or I/O failure is, and must reach the
/// collector warning rather than looking like an empty round.
fn optional_log_read(
    result: anyhow::Result<(usize, String)>,
) -> anyhow::Result<Option<(usize, String)>> {
    match result {
        Ok(read) => Ok(Some(read)),
        Err(error) if error_chain_is_not_found(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

fn error_chain_is_not_found(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    })
}

#[cfg(test)]
#[path = "../../tests/unit/supervisor/process/tests.rs"]
mod tests;
