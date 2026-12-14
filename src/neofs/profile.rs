//! Only the host can provision a service. The assistant selects an existing
//! monitor by name and never supplies an executable, argument or secret.
use super::Endpoint;
use crate::{
    supervision::EngineState,
    supervisor::{ManagedProcessKind, ManagedProcessSpec},
};
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    service: String,
    binary: PathBuf,
    sha256: String,
    #[serde(default)]
    auto_restart: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Deployment {
    pub ep: Endpoint,
    dir: PathBuf,
    binary: PathBuf,
    binary_hash: String,
    config_hash: String,
    wallet_hash: String,
    addresses: Vec<String>,
    network: String,
    pub auto_restart: bool,
}

fn regular(path: &Path) -> Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            anyhow::bail!("NeoFS 配置、钱包或程序缺失：{}。", path.display());
        }
        Err(error) => {
            anyhow::bail!(
                "NeoFS 配置、钱包或程序无法检查（{error}）：{}。",
                path.display()
            );
        }
    };
    ensure!(
        metadata.is_file(),
        "NeoFS 配置、钱包或程序不是常规文件：{}。",
        path.display()
    );
    Ok(())
}

fn read(path: &Path, limit: u64) -> Result<Zeroizing<Vec<u8>>> {
    regular(path)?;
    let mut bytes = Zeroizing::new(Vec::new());
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "NeoFS 配置或钱包过大。");
    Ok(bytes)
}

impl Deployment {
    pub fn load(engine: &EngineState, ep: &Endpoint) -> Result<Self> {
        let root = engine
            .data_dir
            .join("neofs")
            .canonicalize()
            .context("请先在工作区 neofs 目录配置本机服务。")?;
        let dir = root
            .join(&ep.name)
            .canonicalize()
            .context("找不到同名 NeoFS 服务目录。")?;
        ensure!(
            dir.parent() == Some(root.as_path())
                && dir.file_name() == Some(std::ffi::OsStr::new(&ep.name)),
            "NeoFS 服务目录不匹配。"
        );
        let data =
            read(&dir.join("service.toml"), 16384).context("请核对服务目录中的 service.toml。")?;
        let profile: Manifest = toml::from_str(std::str::from_utf8(&data)?).map_err(|_| {
            anyhow::anyhow!(
                "service.toml 无法解析，请检查 service、binary、sha256 和 auto_restart。"
            )
        })?;
        ensure!(
            profile.service == ep.service && profile.binary.is_absolute(),
            "清单角色必须匹配，程序需使用绝对路径。"
        );
        regular(&profile.binary)?;
        let binary = profile.binary.canonicalize()?;
        let expected = if ep.service == "ir" {
            "neofs-ir"
        } else {
            "neofs-node"
        };
        ensure!(
            binary.file_stem().and_then(|v| v.to_str()) == Some(expected),
            "请选择 {expected} 的原生程序。"
        );
        #[cfg(windows)]
        ensure!(
            binary
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe")),
            "请选择原生 exe 程序。"
        );
        let config = read(&dir.join("config.yaml"), 2 * 1024 * 1024)
            .context("请核对服务目录中的 config.yaml。")?;
        let yaml: serde_yaml::Value = serde_yaml::from_slice(&config)
            .map_err(|_| anyhow::anyhow!("config.yaml 格式错误。"))?;
        let metrics = &yaml["prometheus"];
        let addr = metrics["address"].as_str().and_then(|s| s.rsplit_once(':'));
        ensure!(
            metrics["enabled"].as_bool() == Some(true)
                && addr.is_some_and(|(host, port)| matches!(host, "127.0.0.1" | "localhost")
                    && port.parse::<u16>() == Ok(ep.port)),
            "prometheus 必须启用并使用与监控登记一致的本机地址和端口。"
        );
        let wallet = if ep.service == "ir" {
            &yaml["wallet"]
        } else {
            &yaml["node"]["wallet"]
        };
        ensure!(
            yaml["node"]["key"].is_null(),
            "请使用加密钱包，不在配置中嵌入节点私钥。"
        );
        let path = wallet["path"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("请为服务配置 NEP-6 钱包路径。")?;
        let bytes = read(&dir.join(path), 4 * 1024 * 1024).context("无法读取服务钱包。")?;
        let document: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("钱包 JSON 格式无效。"))?;
        let accounts = document["accounts"]
            .as_array()
            .context("钱包缺少 accounts。")?;
        let mut addresses = Vec::new();
        for account in accounts {
            if account["key"].is_null() || account["key"] == "" {
                continue;
            }
            ensure!(
                account["key"]
                    .as_str()
                    .is_some_and(crate::wallet::crypto::valid_nep2_key),
                "钱包包含未加密或无效的密钥。请使用 NEP-2 加密账户。"
            );
            let address = account["address"]
                .as_str()
                .context("钱包缺少账户地址。")?
                .trim();
            crate::wallet::crypto::neo_address_payload(address).context("钱包地址无效。")?;
            addresses.push(address.to_owned());
        }
        ensure!(
            !addresses.is_empty()
                && wallet["address"]
                    .as_str()
                    .is_none_or(|a| a.is_empty() || addresses.iter().any(|s| s == a)),
            "未找到指定的加密钱包账户。"
        );
        let network = if ep.service == "ir" {
            ir_network(&yaml, accounts)?
        } else if yaml["node"]["relay"].as_bool() == Some(true) {
            "Storage 中继模式 · 不自动加入网络映射".into()
        } else {
            "Storage 存储节点模式".into()
        };
        let (binary_hash, _) = crate::snapshots::sha256_file(&binary)?;
        ensure!(
            binary_hash.eq_ignore_ascii_case(&profile.sha256),
            "NeoFS 程序 SHA-256 不匹配，请核对安装来源和清单。"
        );
        Ok(Self {
            ep: ep.clone(),
            dir,
            binary,
            binary_hash,
            config_hash: crate::wallet::crypto::sha256_hex(&config),
            wallet_hash: crate::wallet::crypto::sha256_hex(&bytes),
            addresses,
            network,
            auto_restart: profile.auto_restart,
        })
    }

    pub fn conflicts(&self, other: &Self) -> bool {
        self.wallet_hash == other.wallet_hash
            || self.addresses.iter().any(|a| other.addresses.contains(a))
            || self.ep.port == other.ep.port
            || self.dir == other.dir
    }

    pub fn description(&self) -> String {
        format!(
            "{}\n程序 SHA-256 {}\n配置 SHA-256 {}\n加密钱包账户 {} 个 · 异常退出自动恢复 {}",
            self.network,
            self.binary_hash,
            self.config_hash,
            self.addresses.len(),
            if self.auto_restart {
                "跟随工作区策略"
            } else {
                "关闭"
            }
        )
    }

    pub fn spec(&self) -> ManagedProcessSpec {
        ManagedProcessSpec {
            id: super::process_id(&self.ep),
            kind: ManagedProcessKind::Sidecar,
            label: format!("NeoFS {}", self.ep.name),
            binary_path: self.binary.clone(),
            args: vec!["--config".into(), "config.yaml".into()],
            working_dir: self.dir.clone(),
            display_command: format!(
                "{} --config config.yaml",
                if self.ep.service == "ir" {
                    "neofs-ir"
                } else {
                    "neofs-node"
                }
            ),
        }
    }

    // Never relay native stderr (YAML diagnostics can contain credentials).
    fn inspect(&self, args: &[&str]) -> Result<String> {
        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.dir)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            // Only --version produces a report we consume. A verbose
            // configuration check must never block on a full stdout pipe.
            .stdout(if args == ["--version"] {
                Stdio::piped()
            } else {
                Stdio::null()
            });
        crate::child_environment::scrub_control_plane_environment(&mut cmd);
        scrub_overrides(&mut cmd);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().context("无法启动 NeoFS 客户端检查。")?;
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    ensure!(
                        status.success(),
                        "NeoFS 客户端拒绝配置或不支持检查。请在主机上核对配置。"
                    );
                    let mut output = String::new();
                    if let Some(stdout) = child.stdout.take() {
                        stdout.take(2048).read_to_string(&mut output)?;
                    }
                    return Ok(output);
                }
                Ok(None) if start.elapsed() < Duration::from_secs(10) => {
                    std::thread::sleep(Duration::from_millis(25))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    anyhow::bail!("NeoFS 客户端检查超时或失败。")
                }
            }
        }
    }

    pub fn verify(&self) -> Result<String> {
        let version = self.inspect(&["--version"])?;
        let ir = self.ep.service == "ir";
        let expected = if ir {
            "NeoFS Inner Ring node"
        } else {
            "NeoFS Storage node"
        };
        ensure!(
            version.lines().next() == Some(expected),
            "NeoFS 程序报告的角色不匹配。"
        );
        let number = version
            .lines()
            .find_map(|line| line.strip_prefix("Version: "))
            .and_then(|v| v.split_whitespace().next())
            .filter(|s| {
                s.len() <= 64
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
            })
            .unwrap_or("unknown");
        let check = if ir {
            "已检查清单和钱包结构。IR 无独立配置检查，仍需启动验证。"
        } else {
            self.inspect(&["--check", "--config", "config.yaml"])?;
            "存储节点原生配置检查通过。"
        };
        Ok(format!("{expected} {number} · {check}"))
    }
}

fn ir_network(yaml: &serde_yaml::Value, accounts: &[serde_json::Value]) -> Result<String> {
    let chain = &yaml["fschain"];
    let member_count = |list: &serde_yaml::Value| -> Result<usize> {
        let keys = list
            .as_sequence()
            .context("请配置 IR 验证人或本地委员会公钥列表。")?;
        let mut distinct = std::collections::HashSet::new();
        for key in keys {
            let text = key
                .as_str()
                .filter(|s| s.len() == 66)
                .context("IR 成员需要 33 字节压缩公钥。")?;
            let bytes = crate::signing::decode_request_hex(text)?;
            ensure!(
                p256::PublicKey::from_sec1_bytes(&bytes).is_ok() && distinct.insert(bytes),
                "IR 成员公钥无效或重复。"
            );
        }
        ensure!(!distinct.is_empty(), "IR 成员列表不能为空。");
        Ok(distinct.len())
    };
    let mut detail = if chain["endpoints"].is_null() {
        let consensus = &chain["consensus"];
        let magic = consensus["magic"]
            .as_u64()
            .filter(|v| *v > 0 && *v <= u64::from(u32::MAX))
            .context("IR 需要 fschain.endpoints 或本地共识的非零 magic。")?;
        let count = member_count(&consensus["committee"])?;
        let storage = &consensus["storage"];
        ensure!(
            match storage["type"].as_str() {
                Some("inmemory") => true,
                Some("leveldb" | "boltdb") => storage["path"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty()),
                _ => false,
            },
            "请核对 IR 本地共识的数据库类型及路径。"
        );
        ensure!(
            accounts.iter().any(|a| a["label"] == "consensus"
                && a["key"]
                    .as_str()
                    .is_some_and(crate::wallet::crypto::valid_nep2_key)),
            "IR 本地共识需要标签为 consensus 的钱包账户。"
        );
        format!("IR 本地共识 · 网络 {magic} · 委员会 {count} 人")
    } else {
        let endpoints = chain["endpoints"]
            .as_sequence()
            .filter(|v| {
                !v.is_empty()
                    && v.iter()
                        .all(|s| s.as_str().is_some_and(|v| !v.trim().is_empty()))
            })
            .context("请检查 fschain.endpoints。")?;
        let count = member_count(&chain["validators"])
            .context("IR 连接外部 FS chain 时，请检查 fschain.validators 验证人公钥列表。")?;
        format!(
            "IR 外部 FS chain · {} 个端点 · {count} 个验证人",
            endpoints.len()
        )
    };
    if chain["disable_autodeploy"].as_bool() != Some(true) {
        detail.push_str(" · 注意，配置未明确关闭合约自动部署");
    }
    Ok(detail)
}

pub(crate) fn scrub_overrides(cmd: &mut Command) {
    for (key, _) in std::env::vars_os() {
        if key
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("NEOFS_")
        {
            cmd.env_remove(key);
        }
    }
}
