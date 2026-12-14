use crate::*;

#[test]
fn log_reader_returns_empty_snapshot_for_missing_file() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("missing.log");

    let snapshot = LogReader::snapshot(&path, 64).unwrap();

    assert_eq!(snapshot.path, path);
    assert!(!snapshot.exists);
    assert_eq!(snapshot.bytes, 0);
    assert!(snapshot.lines.is_empty());
    assert!(!snapshot.truncated);
}

#[test]
fn log_reader_keeps_tail_window_without_partial_first_line() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("node.log");
    std::fs::write(&path, "line-01\nline-02\nline-03\nline-04\n").unwrap();

    let snapshot = LogReader::snapshot(&path, 17).unwrap();

    assert!(snapshot.exists);
    assert!(snapshot.truncated);
    assert_eq!(snapshot.lines, ["line-03", "line-04"]);
}

#[test]
fn log_reader_clear_truncates_or_creates_log_file() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("nested").join("node.log");
    LogReader::clear(&path).unwrap();
    std::fs::write(&path, "old output").unwrap();

    LogReader::clear(&path).unwrap();

    let snapshot = LogReader::snapshot(&path, 64).unwrap();
    assert!(snapshot.exists);
    assert_eq!(snapshot.bytes, 0);
    assert!(snapshot.lines.is_empty());
}

#[test]
fn log_reader_filters_lines_case_insensitively_and_keeps_line_numbers() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("node.log");
    std::fs::write(
        &path,
        "INFO node started\nwarning peer timeout\nERROR storage failure\n",
    )
    .unwrap();
    let snapshot = LogReader::snapshot(&path, 512).unwrap();

    let matches = LogReader::filtered_lines(&snapshot, "error");
    let all = LogReader::filtered_lines(&snapshot, "  ");

    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].number, 3);
    assert_eq!(matches[0].text, "ERROR storage failure");
    assert_eq!(all.len(), 3);
}

#[test]
fn a_truncated_window_reports_file_positions_only_when_asked() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("node.log");
    std::fs::write(&path, "line-01\nline-02\nline-03\nline-04\n").unwrap();

    let plain = LogReader::snapshot(&path, 17).unwrap();
    let numbered = LogReader::snapshot_with_file_positions(&path, 17).unwrap();

    assert_eq!(plain.lines, ["line-03", "line-04"]);
    assert!(plain.truncated);
    assert!(!plain.numbers_are_file_positions());
    assert_eq!(plain.line_number(0), 1);

    assert_eq!(numbered.lines, ["line-03", "line-04"]);
    assert_eq!(numbered.first_line_number, Some(3));
    assert!(numbered.numbers_are_file_positions());
    assert_eq!(numbered.line_number(0), 3);
    assert_eq!(numbered.line_number(1), 4);
    assert_eq!(LogReader::filtered_lines(&numbered, "line-04")[0].number, 4);
}

#[test]
fn a_prefix_too_large_to_count_is_not_reported_as_a_file_position() {
    let temp_dir = tempfile::tempdir().unwrap();
    let path = temp_dir.path().join("node.log");
    // Nine megabytes of complete lines before the window: past what the reader
    // is willing to scan to learn where the window starts.
    let filler = "0123456789abcdef".repeat(64);
    let mut text = String::new();
    for _ in 0..9_000 {
        text.push_str(&filler);
        text.push('\n');
    }
    text.push_str("tail-line\n");
    std::fs::write(&path, &text).unwrap();

    let snapshot = LogReader::snapshot_with_file_positions(&path, 64).unwrap();

    assert!(snapshot.truncated);
    assert_eq!(snapshot.lines, ["tail-line"]);
    assert!(!snapshot.numbers_are_file_positions());
    assert_eq!(snapshot.line_number(0), 1);
}
