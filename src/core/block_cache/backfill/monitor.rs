use super::*;
use std::thread::JoinHandle;

type Outcome = (Job, NodeConfig, Result<u32>);
#[derive(Default)]
pub(crate) struct Monitor {
    worker: Option<JoinHandle<Outcome>>,
    cursor: usize,
    /// Whether the last due round could not read the job list.
    ///
    /// The read happens once per monitoring interval, so the entry saying
    /// no step ran is written once per failure rather than once a wake.
    jobs_read_failing: bool,
}

impl Monitor {
    pub(crate) fn tick(
        &mut self,
        repo: &Repository,
        nodes: &[NodeConfig],
        due: bool,
        mut assess: impl FnMut(&NodeConfig, Value),
    ) {
        if self.worker.as_ref().is_some_and(|w| !w.is_finished()) {
            return;
        }
        if let Some(task) = self.worker.take() {
            match task.join() {
                Ok((job, node, result)) => {
                    if let Err(e) = finish(repo, &job, &node, result, &mut assess) {
                        log::warn!("Cannot record cache backfill outcome: {e}");
                    }
                }
                Err(_) => log::warn!("Cache backfill worker failed"),
            }
        }
        if !due {
            return;
        }
        let jobs = match repo.backfill_jobs() {
            Ok(jobs) => {
                if self.jobs_read_failing {
                    self.jobs_read_failing = false;
                    log::info!(
                        "neo-nexus: the cache backfill jobs could be read again; the recheck resumes"
                    );
                    if let Err(write_error) = repo.record_read_recovered(
                        EventKind::BackfillJobsUnreadable,
                        "The historical recheck jobs could be read again, so the recheck resumes: \
                         steps start again and the page shows progress recorded after this entry.",
                    ) {
                        log::error!(
                            "neo-nexus: could not journal that the cache backfill jobs are readable again: {write_error}"
                        );
                    }
                }
                jobs
            }
            Err(error) => {
                // A job whose progress has stopped looks exactly like one
                // that is waiting, and the recheck page keeps showing the
                // last progress either way. The sibling that follows the
                // cache already says so when its source list cannot be read;
                // this one said nothing at all.
                if !self.jobs_read_failing {
                    self.jobs_read_failing = true;
                    log::warn!(
                        "neo-nexus: could not read the cache backfill jobs, starting no step this round: {error}"
                    );
                    let message = crate::redaction::redact_multiline(&format!(
                        "The historical recheck jobs could not be read, so this round started no step and checked no block. The recheck page keeps showing the last progress, which is no longer current. {error}"
                    ));
                    if let Err(write_error) = repo.record_event(NewRuntimeEvent {
                        node_id: None,
                        node_name: None,
                        kind: EventKind::BackfillJobsUnreadable,
                        severity: EventSeverity::Warning,
                        message,
                    }) {
                        log::error!(
                            "neo-nexus: could not journal that the cache backfill jobs are unreadable: {write_error}"
                        );
                    }
                }
                return;
            }
        };
        for _ in 0..jobs.len() {
            let job = jobs[self.cursor % jobs.len()].clone();
            self.cursor = self.cursor.wrapping_add(1);
            let Some(node) = nodes.iter().find(|n| n.id == job.source_id).cloned() else {
                continue;
            };
            let repo = repo.clone();
            self.worker = std::thread::Builder::new()
                .name("neonexus-n3-backfill".into())
                .spawn(move || {
                    let result = step(&repo, &node, &job, true, None);
                    (job, node, result)
                })
                .map_err(|e| log::warn!("Cannot start cache backfill: {e}"))
                .ok();
            break;
        }
    }
}

fn finish(
    repo: &Repository,
    job: &Job,
    node: &NodeConfig,
    result: Result<u32>,
    assess: &mut impl FnMut(&NodeConfig, Value),
) -> Result<()> {
    let (message, severity) = match result {
        Ok(end) if end == job.target && repo.finish_backfill(job)? => {
            let text = format!("历史补验已完成至高度 {end}，任务已停止。");
            if let Some(pin) = repo.cache_conflict(job.magic)? {
                (format!("{text}\n{}", pin.summary()), EventSeverity::Warning)
            } else {
                (text, EventSeverity::Info)
            }
        }
        Ok(end) if repo.mark_backfill(job, None)? => (
            format!("历史补验已恢复，进度 {end}/{}。", job.target),
            EventSeverity::Info,
        ),
        Ok(_) => return Ok(()),
        Err(err) => {
            let reason = crate::redaction::redact_multiline(&err.to_string())
                .chars()
                .take(1200)
                .collect::<String>();
            if !repo.mark_backfill(job, Some(&reason))? {
                return Ok(());
            }
            let mut severity = EventSeverity::Warning;
            if let Some(issue) = err.downcast_ref::<admission::Refusal>() {
                assess(node, issue.evidence.clone());
                if issue.evidence["live_pair_agrees"] == true {
                    severity = EventSeverity::Critical;
                }
            }
            // Retrying cannot clear an unrecoverable failure, so promising a
            // retry left the operator waiting for progress that never came —
            // and the only way out, stopping the job, was never named.
            let text = if err.downcast_ref::<Unrecoverable>().is_some() {
                format!(
                    "历史补验无法继续：目标高度已不在本地区块库，本任务不会再前进。请先停止补验（保留证据），再重新选择目标。{reason}"
                )
            } else {
                format!("历史补验暂停，保留进度，等待重试。{reason}")
            };
            (text, severity)
        }
    };
    repo.record_event(NewRuntimeEvent {
        node_id: Some(node.id.clone()),
        node_name: Some(node.name.clone()),
        kind: EventKind::BlockCacheReviewed,
        severity,
        message,
    })?;
    Ok(())
}

#[cfg(test)]
#[path = "../../../../tests/unit/core/block_cache_backfill_monitor.rs"]
mod tests;
