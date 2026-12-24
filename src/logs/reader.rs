use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{Context, Result};

use super::{
    diagnosis::diagnose_snapshot,
    model::{LogDiagnosis, LogLine, LogSnapshot},
};

pub struct LogReader;

/// How much of the part of a log before the window may be read to learn where
/// the window starts. Past this the reader does not guess: it reports positions
/// inside the window and leaves the surface to say so.
const PREFIX_SCAN_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// Bounded context for credentials begun just before the visible window.
/// It never increases the number of lines shown, searched or downloaded.
const MASK_CONTEXT_BYTES: u64 = 4 * 1024;

impl LogReader {
    /// The tail window, without reading anything before it. A number taken
    /// from this snapshot is a position in the file only when the window
    /// starts at the beginning of the file.
    pub fn snapshot(path: impl AsRef<Path>, max_bytes: usize) -> Result<LogSnapshot> {
        Self::read_window(path, max_bytes, false, false)
    }

    /// The same window, plus the position of its first line in the file, found
    /// by counting the newlines before it. That costs one sequential read of
    /// the part of the file before the window, so only the surfaces that print
    /// numbers ask for it.
    pub fn snapshot_with_file_positions(
        path: impl AsRef<Path>,
        max_bytes: usize,
    ) -> Result<LogSnapshot> {
        Self::read_window(path, max_bytes, true, false)
    }

    pub(crate) fn redacted_snapshot(
        path: impl AsRef<Path>,
        max_bytes: usize,
    ) -> Result<LogSnapshot> {
        Self::read_window(path, max_bytes, false, true)
    }

    pub(crate) fn redacted_snapshot_with_file_positions(
        path: impl AsRef<Path>,
        max_bytes: usize,
    ) -> Result<LogSnapshot> {
        Self::read_window(path, max_bytes, true, true)
    }

    fn read_window(
        path: impl AsRef<Path>,
        max_bytes: usize,
        resolve_positions: bool,
        redact: bool,
    ) -> Result<LogSnapshot> {
        let path = path.as_ref().to_path_buf();
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(LogSnapshot {
                    path,
                    exists: false,
                    bytes: 0,
                    truncated: false,
                    first_line_number: None,
                    lines: Vec::new(),
                });
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("failed to open log {}", path.display()));
            }
        };

        let bytes = file
            .metadata()
            .with_context(|| format!("failed to inspect log {}", path.display()))?
            .len();
        let max_bytes = max_bytes.max(1) as u64;
        let start = bytes.saturating_sub(max_bytes);
        // Include the preceding byte so a complete first line exactly on
        // the window boundary is retained. Drop only genuinely partial lines.
        let offset = start.saturating_sub(1);
        // Counting the newlines before the window is what turns a position
        // inside the window into a position in the file.
        let prefix_newlines = if resolve_positions && start > 0 && offset <= PREFIX_SCAN_MAX_BYTES {
            Some(count_newlines(&mut file, offset)?)
        } else {
            None
        };

        let read_from = if redact {
            offset.saturating_sub(MASK_CONTEXT_BYTES)
        } else {
            offset
        };
        file.seek(SeekFrom::Start(read_from))
            .with_context(|| format!("failed to seek log {}", path.display()))?;

        let mut buffer = Vec::new();
        file.take(bytes - read_from)
            .read_to_end(&mut buffer)
            .with_context(|| format!("failed to read log {}", path.display()))?;

        // Locate the first complete line using byte offsets, even if the
        // read begins inside a UTF-8 character or the file shrank mid-read.
        let skipped = (offset - read_from) as usize;
        let first = if start == 0 {
            Some(0)
        } else {
            buffer.get(skipped..).and_then(|window| {
                window
                    .iter()
                    .position(|b| *b == b'\n')
                    .map(|i| skipped + i + 1)
            })
        };
        let (lines, first_line_number) = if let Some(first) = first {
            let text = String::from_utf8_lossy(&buffer[first..]);
            let lines = if redact {
                let prefix = String::from_utf8_lossy(&buffer[..first]);
                crate::redaction::redacted_log_lines(&text, &prefix)
            } else {
                collect_lines(&text)
            };
            let number = if start == 0 {
                Some(1)
            } else {
                prefix_newlines.map(|count| count + 2)
            };
            (lines, number)
        } else {
            (Vec::new(), None)
        };

        Ok(LogSnapshot {
            path,
            exists: true,
            bytes,
            truncated: start > 0,
            first_line_number,
            lines,
        })
    }

    pub fn clear(path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create log directory {}", parent.display()))?;
        }

        OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .with_context(|| format!("failed to clear log {}", path.display()))?;
        Ok(())
    }

    pub fn filtered_lines(snapshot: &LogSnapshot, query: &str) -> Vec<LogLine> {
        let query = query.trim().to_ascii_lowercase();
        snapshot
            .lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| {
                if query.is_empty() || line.to_ascii_lowercase().contains(&query) {
                    Some(LogLine {
                        number: snapshot.line_number(index),
                        text: line.clone(),
                    })
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn diagnose(snapshot: &LogSnapshot) -> LogDiagnosis {
        diagnose_snapshot(snapshot)
    }
}

/// Newlines in the first `len` bytes of an open log, read in bounded chunks.
fn count_newlines(file: &mut File, len: u64) -> Result<usize> {
    file.seek(SeekFrom::Start(0))
        .context("failed to seek the start of a log")?;
    let mut buffer = vec![0_u8; 64 * 1024];
    let mut remaining = len;
    let mut count = 0_usize;
    while remaining > 0 {
        let want = usize::try_from(remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
        let read = file.read(&mut buffer[..want])?;
        if read == 0 {
            break;
        }
        count += buffer[..read].iter().filter(|byte| **byte == b'\n').count();
        remaining = remaining.saturating_sub(read as u64);
    }
    Ok(count)
}

fn collect_lines(text: &str) -> Vec<String> {
    text.lines().map(ToString::to_string).collect()
}
