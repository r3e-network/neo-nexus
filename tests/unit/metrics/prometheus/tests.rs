//! Node adapter implementations belong to the supervisor model.
//!
//! The metrics exposition module once carried a second, never-registered set of
//! exporter and log-parser adapters with hardcoded endpoints and invented sync
//! progress. They were removed; this guard keeps a new, unwired set from
//! growing there without anyone noticing.

use std::{fs, path::Path};

fn rust_files(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

#[test]
fn the_metrics_module_does_not_define_node_adapters() {
    let mut files = Vec::new();
    rust_files(Path::new("src/metrics"), &mut files);
    let mut offenders = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path).expect("metrics source is readable");
        if text.contains("impl LogParserAdapter")
            || text.contains("impl MetricsExporterAdapter")
            || text.contains("MetricsExporterAdapter for ")
            || text.contains("LogParserAdapter for ")
        {
            offenders.push(path.display().to_string());
        }
    }
    assert!(
        offenders.is_empty(),
        "node adapter implementations belong to src/supervisor/model; found in: {}",
        offenders.join(", ")
    );
}
