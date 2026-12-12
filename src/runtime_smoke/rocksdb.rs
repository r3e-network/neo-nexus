//! neo-node 0.24.0 --check-storage checks path permissions even when the
//! provider is absent. --db-stat dispatches to the compiled provider without
//! starting a node. A deliberately absent store never touches chain data.
use super::{attempt::run_in, RuntimeSmokeAttempt, RuntimeSmokeStatus};
use std::{path::Path, time::Duration};

pub(super) const VERSION: &str = "neo-node 0.24.0";
pub(super) fn probe(binary: &Path, timeout: Duration) -> anyhow::Result<RuntimeSmokeAttempt> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("probe.toml"), "")?;
    let args = [
        "--config",
        "probe.toml",
        "--db-stat",
        "--backend",
        "rocksdb",
        "--storage",
        "./scratch",
    ]
    .map(String::from);
    run_in(&binary.canonicalize()?, &args, timeout, Some(dir.path()))
}

pub(super) fn evaluate(a: &RuntimeSmokeAttempt) -> (RuntimeSmokeStatus, &'static str) {
    use RuntimeSmokeStatus::*;
    if a.timed_out {
        return (TimedOut, "neo-rs 存储能力检测超时，尚未确认 RocksDB 支持。");
    }
    let output = a.output_text();
    if a.exit_code == Some(1) {
        if output.contains("--db-stat needs a build with the RocksDB provider") {
            return (
                Blocked,
                "当前 neo-rs 缺少 RocksDB 支持。请绑定启用 full 特性的 0.24.0 运行包。",
            );
        }
        if output.contains("cannot open the store at ./scratch read-only:")
            && output.contains("failed to open RocksDB store")
        {
            return (
                Passed,
                "neo-rs 0.24.0 已调用 RocksDB 驱动。临时探测库按预期不存在，未检查实际节点数据库。",
            );
        }
    }
    (
        Failed,
        "无法确认 neo-rs 0.24.0 的 RocksDB 支持，请核对运行包构建选项。",
    )
}
