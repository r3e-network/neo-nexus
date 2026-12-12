mod attempt;
mod binary;
mod evaluation;
mod identity;
mod model;
mod preflight;
mod probes;
mod rocksdb;
mod text;

#[cfg(test)]
#[path = "../tests/unit/runtime_smoke/tests.rs"]
mod tests;

use std::{path::Path, time::Duration};

use crate::types::{NodeConfig, NodeType};

use self::{
    attempt::run_attempt,
    binary::runtime_binary_evidence,
    evaluation::{ProbeEvaluation, ProbeOutcome},
    preflight::{inspect_smoke_preflight, resolved_command_path},
    probes::runtime_probe_args,
};

pub use model::{
    RuntimeSmokeAttempt, RuntimeSmokeBinaryEvidence, RuntimeSmokeBinaryEvidenceStatus,
    RuntimeSmokeReport, RuntimeSmokeStatus,
};

/// Require the supported release and RocksDB before preparing a signer wallet.
/// Help output and fallback subcommands cannot establish this identity.
pub(crate) fn check_neo_rs_signer(binary: &Path) -> anyhow::Result<()> {
    let expected = rocksdb::VERSION;
    let probe = run_attempt(binary, &["--version".into()], Duration::from_secs(5))?;
    anyhow::ensure!(
        !probe.timed_out && probe.exit_code == Some(0) && probe.stdout == expected,
        "无法确认运行包的实际版本为 {expected}。"
    );
    let a = rocksdb::probe(binary, Duration::from_secs(5))?;
    let (status, message) = rocksdb::evaluate(&a);
    anyhow::ensure!(status == RuntimeSmokeStatus::Passed, "{message}");
    Ok(())
}

/// Fixed text only. Node output must stay out of assistant history.
pub(crate) fn rocksdb_description(report: &RuntimeSmokeReport) -> Option<&'static str> {
    let [version, probe] = report.attempts.as_slice() else {
        return None;
    };
    (report.node_type == NodeType::NeoRs
        && version.stdout == rocksdb::VERSION
        && probe.command_line.contains("--db-stat"))
    .then(|| rocksdb::evaluate(probe).1)
}

pub fn smoke_node_binary(node: &NodeConfig, timeout: Duration) -> RuntimeSmokeReport {
    smoke_runtime_command(node.node_type, &node.binary_path, &node.args, timeout)
}

pub fn smoke_runtime_command(
    node_type: NodeType,
    binary_path: &Path,
    node_args: &[String],
    timeout: Duration,
) -> RuntimeSmokeReport {
    let preflight = inspect_smoke_preflight(node_type, binary_path, node_args);
    let command_path = resolved_command_path(&preflight, binary_path);
    let binary_evidence = runtime_binary_evidence(command_path, node_args);

    if let Some(blocker) = preflight.launch_blocker() {
        return RuntimeSmokeReport {
            node_type,
            binary_path: binary_path.to_path_buf(),
            preflight,
            binary_evidence,
            status: RuntimeSmokeStatus::Blocked,
            message: blocker,
            attempts: Vec::new(),
        };
    }

    let probes = runtime_probe_args(node_type, binary_path, node_args);
    let mut attempts = Vec::new();
    let mut evaluation = ProbeEvaluation::default();

    for args in probes {
        match run_attempt(command_path, &args, timeout) {
            Ok(attempt) => {
                let outcome = evaluation.record_attempt(node_type, &attempt);
                attempts.push(attempt);
                if let ProbeOutcome::Passed(mut message) = outcome {
                    let mut status = RuntimeSmokeStatus::Passed;
                    if node_type == NodeType::NeoRs
                        && args == ["--version"]
                        && attempts
                            .last()
                            .is_some_and(|a| a.stdout == rocksdb::VERSION)
                    {
                        match rocksdb::probe(command_path, timeout) {
                            Ok(probe) => {
                                let (result, description) = rocksdb::evaluate(&probe);
                                status = result;
                                message = description.into();
                                attempts.push(probe);
                            }
                            Err(_) => {
                                status = RuntimeSmokeStatus::Failed;
                                message = "无法启动隔离的 RocksDB 能力检测。".into();
                            }
                        }
                    }
                    return RuntimeSmokeReport {
                        node_type,
                        binary_path: binary_path.to_path_buf(),
                        preflight,
                        binary_evidence,
                        status,
                        message,
                        attempts,
                    };
                }
            }
            Err(error) => {
                evaluation.record_error(error.to_string());
            }
        }
    }

    let (status, message) = evaluation.finish(timeout);

    RuntimeSmokeReport {
        node_type,
        binary_path: binary_path.to_path_buf(),
        preflight,
        binary_evidence,
        status,
        message,
        attempts,
    }
}
