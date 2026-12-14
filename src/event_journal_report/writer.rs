use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};

use crate::{
    events::{RuntimeEvent, RuntimeEventFilter},
    utils::artifact::publish_file_set,
};

use super::{EventJournalReport, EventJournalReportExport, EventJournalReporter};

impl EventJournalReporter {
    pub fn write(
        output_dir: impl AsRef<Path>,
        database: impl AsRef<Path>,
        events: Vec<RuntimeEvent>,
        matched_event_count: usize,
        filter: &RuntimeEventFilter,
        application_version: impl Into<String>,
    ) -> Result<EventJournalReportExport> {
        Self::write_at(
            output_dir,
            database,
            events,
            matched_event_count,
            filter,
            application_version,
            current_unix_time()?,
        )
    }

    pub fn write_at(
        output_dir: impl AsRef<Path>,
        database: impl AsRef<Path>,
        events: Vec<RuntimeEvent>,
        matched_event_count: usize,
        filter: &RuntimeEventFilter,
        application_version: impl Into<String>,
        generated_at_unix: u64,
    ) -> Result<EventJournalReportExport> {
        let output_dir = output_dir.as_ref();
        fs::create_dir_all(output_dir).with_context(|| {
            format!(
                "failed to create event journal report directory {}",
                output_dir.display()
            )
        })?;

        let report = EventJournalReport::from_events(
            database,
            events,
            matched_event_count,
            filter,
            application_version,
            generated_at_unix,
        );
        let (text_path, json_path) = write_report_files(output_dir, generated_at_unix, &report)?;

        Ok(EventJournalReportExport {
            output_dir: output_dir.to_path_buf(),
            text_path,
            json_path,
            report,
        })
    }
}

fn write_report_files(
    output_dir: &Path,
    generated_at_unix: u64,
    report: &EventJournalReport,
) -> Result<(PathBuf, PathBuf)> {
    // An export an operator hands to someone else is one artifact, not two
    // files that happen to sit together.
    let stem = format!("event-journal-{generated_at_unix}");
    let text_name = format!("{stem}.txt");
    let json_name = format!("{stem}.json");
    let text = report.to_text();
    let json = report.to_json_text()?;
    let [text_path, json_path] = publish_file_set(
        output_dir,
        &[(&text_name, text.as_bytes()), (&json_name, json.as_bytes())],
    )?;

    Ok((text_path, json_path))
}

fn current_unix_time() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before UNIX_EPOCH")?
        .as_secs())
}
