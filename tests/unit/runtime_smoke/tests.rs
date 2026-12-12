mod behavior;
mod fake;
mod probes;

#[test]
fn storage_probe_requires_specific_evidence_and_rejects_timeouts() {
    use super::{rocksdb::evaluate, RuntimeSmokeAttempt, RuntimeSmokeStatus::*};
    let mut a = RuntimeSmokeAttempt {
        command_line: String::new(),
        exit_code: Some(1),
        timed_out: false,
        elapsed_ms: 1,
        stdout: String::new(),
        stderr: "Error: --db-stat needs a build with the RocksDB provider ('full' feature)".into(),
    };
    assert_eq!(evaluate(&a).0, Blocked);
    a.stderr="Error: cannot open the store at ./scratch read-only: I/O error: failed to open RocksDB store at ./scratch".into();
    assert_eq!(evaluate(&a).0, Passed);
    a.timed_out = true;
    assert_eq!(evaluate(&a).0, TimedOut);
    a.timed_out = false;
    a.stderr = "storage backend validated".into();
    a.exit_code = Some(0);
    assert_eq!(evaluate(&a).0, Failed);
}
