//! Fixed evidence only. Neither chat nor the model receives an untrusted
//! wallet path or a free-form error string from the client.
use crate::roles::NodeRole;

#[derive(Debug, Default, serde::Serialize)]
pub(crate) struct ServiceEvidence {
    local_wallet: bool,
    state_signer: bool,
    verification: bool,
    dbft: bool,
    pub(crate) failure: Option<&'static str>,
}

impl ServiceEvidence {
    pub(crate) fn read<'a>(lines: impl IntoIterator<Item = &'a str>) -> Self {
        let mut seen = Self::default();
        for line in lines {
            if line.starts_with("== NeoNexus launch ") {
                seen = Self::default();
                continue;
            }
            if line.starts_with("== NeoNexus stop ") {
                // Keep the last failure for post-mortem analysis. A stopped
                // service can no longer count as ready.
                seen = Self {
                    failure: seen.failure,
                    ..Self::default()
                };
                continue;
            }
            if line.starts_with("command: ")
                || line.starts_with("working-dir: ")
                || line.starts_with("node: ")
            {
                continue;
            }
            seen.local_wallet |= line.contains("wallet opened for local services");
            seen.verification |= line.contains("state service verification enabled");
            seen.state_signer |=
                line.contains("unified signer service initialized") && line.contains("local-nep6");
            seen.dbft |= line.contains("dBFT consensus enabled");
            if seen.failure.is_none() {
                seen.failure = FAILURES
                    .iter()
                    .find_map(|(marker, message)| line.contains(marker).then_some(*message));
            }
        }
        seen
    }

    pub(crate) fn ready(&self, role: NodeRole) -> bool {
        self.failure.is_none()
            && self.local_wallet
            && match role {
                NodeRole::Consensus => self.dbft,
                NodeRole::StateValidator => self.verification && self.state_signer,
                _ => false,
            }
    }
}

const FAILURES:&[(&str,&str)]=&[
    ("wallet opened for RPC signing","neo-rs 意外启用了 RPC 钱包，请停止节点并核对托管配置。"),
    ("validator mode has no validators","下一高度的验证人名单为空。请核对网络和创世配置。需要本地出块测试时，可使用「创建私链 1」。"),
    ("requires an unlocked validator key","绑定账户未通过下一高度的验证人资格检查，请先核对网络、同步高度和验证人名单。"),
    ("storage backend 'rocksdb' is unavailable","当前 neo-rs 缺少 RocksDB 支持。请绑定启用 full 特性的 0.24.0 运行包。"),
    ("failed to open wallet","neo-rs 无法打开本地钱包，请检查 NEP-6 格式、文件权限与口令文件。"),
];
