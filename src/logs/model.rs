use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSnapshot {
    pub path: PathBuf,
    pub exists: bool,
    pub bytes: u64,
    pub truncated: bool,
    /// The line of the file that `lines[0]` is, when the reader could count
    /// the lines before the window. `None` when it could not: a number taken
    /// from this snapshot is then a position inside the window, and the
    /// surface that prints it has to say so.
    pub first_line_number: Option<usize>,
    pub lines: Vec<String>,
}

impl LogSnapshot {
    /// The number to print beside `lines[index]`: its position in the file
    /// when that is known, otherwise its position inside this window.
    pub fn line_number(&self, index: usize) -> usize {
        self.first_line_number
            .map_or(index + 1, |first| first + index)
    }

    /// Whether [`Self::line_number`] is a position in the file.
    pub fn numbers_are_file_positions(&self) -> bool {
        self.first_line_number.is_some()
    }

    /// Whether the file is larger than the window and the window holds no
    /// newline at all, so there is no complete line to show.
    ///
    /// This is not the same as an empty log, and the two must not share a
    /// sentence: a node writing one very long line, or a window smaller than
    /// the last line, produces a file with bytes in it and nothing readable.
    pub fn holds_no_complete_line(&self) -> bool {
        self.exists && self.truncated && self.lines.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub number: usize,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogDiagnosisStatus {
    NoLog,
    Quiet,
    Informational,
    Warning,
    Critical,
}

impl LogDiagnosisStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::NoLog => "no-log",
            Self::Quiet => "quiet",
            Self::Informational => "informational",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    pub(super) fn rank(self) -> u8 {
        match self {
            Self::NoLog => 0,
            Self::Quiet => 1,
            Self::Informational => 2,
            Self::Warning => 3,
            Self::Critical => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFinding {
    pub label: String,
    pub line_number: usize,
    pub excerpt: String,
    pub recommendation: String,
    pub status: LogDiagnosisStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogDiagnosis {
    pub status: LogDiagnosisStatus,
    pub summary: String,
    pub findings: Vec<LogFinding>,
    pub recommendations: Vec<String>,
}
