use super::*;

#[test]
fn ci_policy_accepts_cross_platform_native_workflow() -> anyhow::Result<()> {
    let workflow = r#"
name: Rust CI

jobs:
  verify:
    strategy:
      matrix:
        os: [ubuntu-latest, macos-latest, windows-latest]
    steps:
      - run: cargo fmt --all --check
      - run: cargo check
      - run: cargo clippy --all-targets -- -D warnings
      - run: cargo test --lib
      - run: cargo test --test ci_policy
      - run: cargo test --test domain
      - run: cargo test --test repository
      - run: cargo run -- --self-check
      - run: cargo run -- --ci-policy .github/workflows/ci.yml
      - run: cargo run -- --ci-policy-json .github/workflows/ci.yml
      - run: cargo run -- --source-purity .
      - run: cargo run -- --source-purity-json .
      - run: cargo run -- --source-quality src
      - run: cargo run -- --source-quality-json src
      - run: cargo run -- --source-quality tests
      - run: cargo run -- --source-quality-json tests
      - run: cargo run -- --source-quality .
      - run: cargo run -- --source-quality-json .
      - run: cargo run -- --alert-preview datadog https://event-management-intake.datadoghq.com/api/v2/events?api_key=dd123 critical "RPC health unreachable"
      - run: cargo run -- --alert-preview-json datadog https://event-management-intake.datadoghq.com/api/v2/events?api_key=dd123 critical "RPC health unreachable"
      - run: |
          grep 'alert-preview: ready' /tmp/alert.txt
          grep 'DD-API-KEY=<redacted>' /tmp/alert.txt
          grep '"provider": "datadog"' /tmp/alert.json
      - run: cargo run -- --runtime-smoke neo-rs /definitely/missing/neo-node
      - run: cargo run -- --runtime-smoke-json neo-rs /tmp/neo-node
      - run: |
          grep 'runtime-smoke: passed' /tmp/runtime-smoke.txt
          grep 'runtime-binary-sha256:' /tmp/runtime-smoke.txt
          grep '"status": "passed"' /tmp/runtime-smoke.json
          grep '"binary_evidence"' /tmp/runtime-smoke.json
          grep '"status": "verified"' /tmp/runtime-smoke.json
          grep '"sha256":' /tmp/runtime-smoke.json
      - run: cargo run -- --rpc-health 127.0.0.1:1
      - run: cargo run -- --rpc-health-json 127.0.0.1:1
      - run: cargo run -- --workspace-readiness /tmp/neonexus.db
      - run: cargo run -- --workspace-metrics /tmp/neonexus.db
      - run: cargo run -- --workspace-metrics-json /tmp/neonexus.db
      - run: cargo run -- --workspace-metrics-prometheus /tmp/neonexus.db
      - run: cargo run -- --workspace-integrity /tmp/neonexus.db
      - run: cargo run -- --export-readiness-report /tmp/neonexus.db /tmp/reports
      - run: cargo run -- --export-support-bundle /tmp/neonexus.db /tmp/support
      - run: cargo run -- --export-support-bundle-json /tmp/neonexus.db /tmp/support-json
      - run: cargo run -- --export-event-journal /tmp/neonexus.db /tmp/events
      - run: cargo run -- --export-node-configs /tmp/neonexus.db /tmp/configs
      - run: cargo run -- --export-node-configs-json /tmp/neonexus.db /tmp/configs-json
      - run: cargo run -- --generate-node-config neo-rs testnet rocksdb 20332 20333 /tmp/generated-neo-rs.toml
      - run: cargo run -- --generate-node-config-json neo-rs testnet rocksdb 20342 20343 /tmp/generated-neo-rs-json.toml
      - run: cargo run -- --validate-node-config neo-rs testnet rocksdb 20332 20333 /tmp/generated-neo-rs.toml
      - run: cargo run -- --validate-node-config-json neo-rs testnet rocksdb 20342 20343 /tmp/generated-neo-rs-json.toml
      - run: cargo run -- --export-backup /tmp/neonexus.db /tmp/backups
      - run: cargo run -- --export-backup-json /tmp/neonexus.db /tmp/backups-json
      - run: cargo run -- --validate-backup /tmp/neonexus-backup.json
      - run: cargo run -- --validate-backup-json /tmp/neonexus-backup.json
      - run: cargo run -- --import-backup /tmp/import.db /tmp/neonexus-backup.json
      - run: cargo run -- --import-backup-json /tmp/import-json.db /tmp/neonexus-backup.json
      - run: cargo run -- --validate-wallet /tmp/validator.wallet.json
      - run: cargo run -- --validate-wallet-json /tmp/validator.wallet.json
      - run: cargo run -- --import-wallet-profile /tmp/neonexus.db /tmp/validator.wallet.json validator-wallet-1 "Validator wallet 1"
      - run: cargo build --release
      - run: ./target/release/neo-nexus --self-check
      - run: .\target\release\neo-nexus.exe --self-check
      - run: ./target/release/neo-nexus --package-release dist
      - run: ./target/release/neo-nexus --verify-release-package-integrity dist
      - run: ./target/release/neo-nexus --verify-release-package-integrity-json dist
      - uses: actions/attest@v4
"#;

    let report =
        CiPolicyChecker::check_text_at(".github/workflows/ci.yml", workflow, 1_800_000_000)?;

    assert!(report.is_success(), "{}", report.to_cli_text());
    assert_eq!(report.status, "native-ci");
    assert_eq!(report.missing_os, Vec::<String>::new());
    assert_eq!(report.missing_commands, Vec::<String>::new());
    assert_eq!(report.finding_count, 0);

    Ok(())
}

/// A workflow path that cannot be inspected is not reported as absent, a
/// directory is not called missing, and absence keeps its own wording.
#[test]
fn an_uninspectable_workflow_path_is_not_called_missing() {
    let error = CiPolicyChecker::check_at(std::path::Path::new("ci\0.yml"), 1_800_000_000)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("could not be inspected"), "{error}");
    assert!(!error.contains("does not exist"), "{error}");

    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("ci.yml");
    std::fs::create_dir_all(&directory).unwrap();
    let error = CiPolicyChecker::check_at(&directory, 1_800_000_000)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("is not a regular file"), "{error}");
    assert!(!error.contains("does not exist"), "{error}");

    let error = CiPolicyChecker::check_at(temp.path().join("missing.yml"), 1_800_000_000)
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(error.contains("does not exist"), "{error}");
    assert!(!error.contains("could not be inspected"), "{error}");
}
