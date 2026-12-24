//! Membership evidence is independent of local launch configuration. No
//! signer calls beyond public metadata and no authority is granted by a watch.
use crate::{
    chain_state::{
        designation_keys, designation_params, ChainQueryError, ReadOnlyRpc, TelemetryProbe,
    },
    core::chain_comparison::{chain_identity_while, RouteRequest},
    events::{EventKind, EventSeverity, NewRuntimeEvent},
    repository::Repository,
    roles::{ChainRole, NodeRole},
    rpc_health::node_rpc_endpoint,
    signer_client::Outcome,
    signing::{SignerKeyRef, SignerRegistry},
    types::{ChainFamily, NodeConfig},
    wallet::crypto::{hex_bytes, sha256_hex, valid_compressed_public_key},
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

mod attempt;
mod history;
mod pair;
use attempt::Reason;
pub(crate) use attempt::{Check, Failure, Snapshot};
mod monitor;
mod watch;
pub(crate) use monitor::{run, Report};
pub(crate) use watch::{status, status_at, Change, Watch};

pub(crate) fn bound_key(
    registry: &SignerRegistry,
    lab: Option<String>,
    signer: Option<&SignerKeyRef>,
    magic: Option<u32>,
) -> Option<String> {
    lab.or_else(|| {
        let binding = signer?;
        let backend = registry.backend(&binding.backend_id).ok()?;
        if let Some(cfg) = backend.local_signer_config() {
            return (cfg.public_key() == binding.key_id && magic == Some(cfg.network_magic()))
                .then(|| cfg.public_key().to_owned());
        }
        match registry.key_info(binding) {
            Ok(Outcome::Allowed(info))
                if magic.is_some()
                    && info.network_magic == magic
                    && info.chain_family.as_deref().is_none_or(|f| f == "neo-n3") =>
            {
                Some(info.public_key)
            }
            _ => None,
        }
    })
    .filter(|key| valid_compressed_public_key(key))
    .map(|key| key.to_ascii_lowercase())
}

fn fingerprint(key: &str) -> Option<String> {
    Some(sha256_hex(&hex_bytes(key)?)[..32].to_string())
}

type Members = BTreeSet<String>;
pub(crate) fn election_keys(value: &Value) -> Option<Members> {
    Some(
        crate::chain_state::public_key_list(value, "election")
            .ok()?
            .into_iter()
            .collect(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Duty {
    Committee,
    Validator,
    Oracle,
    StateValidator,
    Notary,
    #[serde(rename = "neofs-alphabet")]
    NeoFsAlphabet,
}

impl Duty {
    const ALL: [Self; 6] = [
        Self::Committee,
        Self::Validator,
        Self::Oracle,
        Self::StateValidator,
        Self::Notary,
        Self::NeoFsAlphabet,
    ];
    pub fn slug(self) -> &'static str {
        match self {
            Self::Committee => "committee",
            Self::Validator => "validator",
            Self::Oracle => "oracle",
            Self::StateValidator => "state-validator",
            Self::Notary => "notary",
            Self::NeoFsAlphabet => "neofs-alphabet",
        }
    }
    pub fn parse(s: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|d| d.slug().eq_ignore_ascii_case(s))
            .context("支持 committee、validator、oracle、state-validator、notary、neofs-alphabet。")
    }
    fn chain_role(self) -> Option<ChainRole> {
        Some(match self {
            Self::Committee | Self::Validator => return None,
            Self::Oracle => ChainRole::Oracle,
            Self::StateValidator => ChainRole::StateValidator,
            Self::Notary => ChainRole::P2PNotary,
            Self::NeoFsAlphabet => ChainRole::NeoFSAlphabet,
        })
    }
}

struct Sample {
    height: u64,
    hash: String,
    members: BTreeMap<Duty, Members>,
    state_root: Option<String>,
}

fn sample(
    node: &NodeConfig,
    magic: u64,
    tip: u64,
    genesis: &str,
    focus: Option<&[Watch]>,
    snapshot: &Snapshot,
    active: Option<&dyn Fn() -> bool>,
) -> Result<Sample> {
    let prior = snapshot.report.as_ref();
    let paired = snapshot.witness.is_some();
    let deadline = Instant::now() + Duration::from_secs(9);
    let endpoint = node_rpc_endpoint(node);
    let rpc = ReadOnlyRpc::new(Duration::from_secs(2));
    let probe = active.map(|check| TelemetryProbe::new(&endpoint, ChainFamily::NeoN3, check));
    let read = |method: &str, params: Value| -> Option<Value> {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        if remaining.as_millis() < 50 {
            return None;
        }
        rpc.read_scoped(
            &endpoint,
            ChainFamily::NeoN3,
            method,
            params,
            remaining.min(Duration::from_secs(2)),
            probe.as_ref(),
        )
        .ok()
    };
    let count = || {
        let raw = read("getblockcount", json!([]))?.as_u64();
        crate::observe::neo_n3::exact_index(node.node_type, raw.as_ref()).map(u64::from)
    };
    let block = |height: u64| -> Option<String> {
        let value = read("getblockhash", json!([height]))?;
        let text = value.as_str()?;
        let s = text.strip_prefix("0x").unwrap_or(text);
        (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| format!("0x{}", s.to_ascii_lowercase()))
    };
    let mut height = tip;
    for _ in 0..2 {
        ensure!(height < u64::from(u32::MAX), "Invalid N3 height");
        let hash = block(height).context("无法确认链头哈希。")?;
        if let Some(old) = prior {
            old.check_anchor(height, &hash, &block)?;
        }
        let mut members = BTreeMap::new();
        for duty in Duty::ALL {
            if focus.is_some_and(|items| !items.iter().any(|w| w.duty == duty)) {
                continue;
            }
            let set = if let Some(role) = duty.chain_role() {
                read("invokefunction", designation_params(role, height + 1))
                    .and_then(|v| designation_keys(&v).ok())
                    .map(|keys| keys.into_iter().collect())
            } else {
                let method = if duty == Duty::Validator {
                    "getnextblockvalidators"
                } else {
                    "getcommittee"
                };
                read(method, json!([])).and_then(|v| election_keys(&v))
            };
            if let Some(keys) = set {
                if let Some(tags) = keys
                    .iter()
                    .map(|k| fingerprint(k))
                    .collect::<Option<Members>>()
                {
                    members.insert(duty, tags);
                }
            }
        }
        if let (Some(committee), Some(validators)) =
            (members.get(&Duty::Committee), members.get(&Duty::Validator))
        {
            // Neither election list can establish membership if they contradict
            // one another. Other roles have independent on-chain evidence.
            if !validators.is_subset(committee) {
                members.remove(&Duty::Committee);
                members.remove(&Duty::Validator);
            }
        }
        let state_root = if paired {
            read("getstateroot", json!([height]))
                .filter(|v| !v.is_null())
                .map(|v| {
                    crate::core::chain_comparison::n3_state_root(&v, height)
                        .map_err(|_| anyhow::Error::msg(Reason::InvalidRoot))
                })
                .transpose()?
        } else {
            None
        };
        let end_magic = read("getversion", json!([]))
            .and_then(|v| v["protocol"]["network"].as_u64())
            .context("身份采样期间无法复核网络编号。")?;
        super::chain_comparison::require_chain(
            end_magic == magic && block(0).context("身份采样期间无法复核创世块。")? == genesis,
            "身份采样期间网络或创世块已变化。",
        )?;
        let last = block(height);
        let end = count().context("无法复核区块高度。")?;
        if height == end && last.as_ref() == Some(&hash) {
            return Ok(Sample {
                height,
                hash,
                members,
                state_root,
            });
        }
        height = end;
    }
    Err(anyhow::Error::msg(Reason::MovingHead))
}

struct Evidence {
    source: Option<crate::core::inspection::Source>,
    public: Value,
    observation: Option<Sample>,
    bound: Option<String>,
    bound_expected: bool,
    role: Option<NodeRole>,
    magic: u64,
    genesis: String,
}

#[derive(Clone, Copy)]
struct Inspection<'a> {
    repo: &'a Repository,
    active: Option<&'a dyn Fn() -> bool>,
}

fn collect(
    inspection: Inspection<'_>,
    registry: &SignerRegistry,
    node: &NodeConfig,
    snapshot: &Snapshot,
    focused: bool,
    observed_height: &mut Option<u64>,
) -> Result<Evidence> {
    let repo = inspection.repo;
    let source = snapshot.source.clone();
    if source.as_ref().is_some_and(|s| !s.running) {
        return Err(anyhow::Error::msg(Reason::SourceStopped));
    }
    if source.is_none() && node.rpc_port == 0 && node.node_type.family() == ChainFamily::NeoN3 {
        return Err(anyhow::Error::msg(Reason::RpcDisabled));
    }
    let (reader, magic, tip, genesis) =
        crate::core::inspection::reader_while(repo, node, source.as_ref(), inspection.active)?;
    ensure!(inspection.active.is_none_or(|valid| valid()), Changed);
    if let Some(old) = &snapshot.report {
        old.check_network(magic, &genesis)?;
    }
    *observed_height = Some(tip);
    let role = repo.load_node_role(&node.id)?;
    let mut public = json!({"client":node.node_type.to_string(),"network":node.network.to_string(),"network_id":magic,
        "initial_height":tip,"genesis":genesis,"configured_role":role.map(|r|r.slug())});
    if node.node_type.family() == ChainFamily::NeoX {
        public["validator_membership"] = Value::Null;
        public["note"]=json!("Neo X chain identity verified. N3 committee and RoleManagement queries do not establish Neo X validator membership.");
        return Ok(Evidence {
            source,
            public,
            observation: None,
            bound: None,
            bound_expected: false,
            role,
            magic,
            genesis,
        });
    }
    let signer = repo.load_node_signer_key(&node.id)?;
    let validator = repo.lab_validator_key(&node.id)?;
    let bound_expected =
        signer.is_some() || validator.is_some() || role.is_some_and(NodeRole::requires_signer);
    let bound = bound_key(
        registry,
        validator,
        signer.as_ref(),
        u32::try_from(magic).ok(),
    )
    .and_then(|k| fingerprint(&k));
    let focus = (focused && !bound_expected).then_some(snapshot.watches.as_slice());
    let mut observation = sample(
        &reader,
        magic,
        tip,
        &genesis,
        focus,
        snapshot,
        inspection.active,
    )?;
    *observed_height = Some(observation.height);
    public["paired"] = json!(snapshot.witness.is_some());
    let state_checked = pair::verify(
        inspection,
        node,
        snapshot,
        &reader,
        &observation,
        focus,
        (magic, &genesis),
    )?;
    if !state_checked {
        observation.state_root = None;
    }
    public["state_root_verified"] = json!(state_checked);
    public["public_key_available"] = json!(bound.is_some());
    if let Some(s) = &source {
        public["source"] = json!(s);
    }
    public["height"] = json!(observation.height);
    public["block_hash"] = json!(observation.hash);
    public["designation_index"] = json!(observation.height + 1);
    for duty in Duty::ALL {
        let keys = observation.members.get(&duty);
        let value = json!({"count":keys.map(Members::len),"includes_bound_key":keys.zip(bound.as_ref()).map(|(list,k)|list.contains(k))});
        if let Some(r) = duty.chain_role() {
            public["designations"][r.label()] = value;
        } else {
            public[if duty == Duty::Committee {
                "committee"
            } else {
                "validators"
            }] = value;
        }
    }
    public["note"]=json!("The chain head was checked before and after sampling. Null means unavailable. Membership does not establish signing, Oracle delivery or storage availability.");
    Ok(Evidence {
        source,
        public,
        observation: Some(observation),
        bound,
        bound_expected,
        role,
        magic,
        genesis,
    })
}

pub(crate) fn inspect(
    repo: &Repository,
    registry: &SignerRegistry,
    node: &NodeConfig,
) -> Result<Value> {
    let before = repo.identity_snapshot(node)?;
    let data = collect(
        Inspection { repo, active: None },
        registry,
        node,
        &before,
        false,
        &mut None,
    )?;
    ensure!(
        repo.identity_binding(node)? == before.binding
            && repo.inspection_source(&node.id)? == data.source
            && repo.identity_witness(&node.id)? == before.witness,
        "采样期间节点已变化。"
    );
    Ok(data.public)
}

/// A cancelled inspection cannot be treated as ordinary missing membership.
#[derive(Debug)]
pub(crate) struct Changed;

impl std::fmt::Display for Changed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("节点、巡检来源、见证或会话已变化，请重新查询。")
    }
}

impl std::error::Error for Changed {}

pub(crate) fn inspect_while(
    repo: &Repository,
    registry: &SignerRegistry,
    node: &NodeConfig,
    request: RouteRequest<'_>,
) -> Result<Value> {
    ensure!((request.active)(), Changed);
    let before = repo.identity_snapshot(node)?;
    let current = request.guarding(repo.identity_verifier(node, &before)?);
    let data = collect(
        Inspection {
            repo,
            active: Some(&current),
        },
        registry,
        node,
        &before,
        false,
        &mut None,
    );
    ensure!(current(), Changed);
    Ok(data?.public)
}

pub(crate) fn governance(
    repo: &Repository,
    node: &NodeConfig,
    active: &dyn Fn() -> bool,
) -> Result<String> {
    ensure!(
        node.node_type.family() == ChainFamily::NeoN3,
        "治理概览仅适用于 N3。"
    );
    let labs = repo.lab_groups()?;
    let members = std::cell::RefCell::new(vec![node]);
    let verify = repo.chain_verifier(&members, &labs)?;
    let current = RouteRequest::session(active).guarding(verify);
    let identity = || chain_identity_while(node, labs.get(&node.id).copied(), Some(&current));
    let (magic, _, genesis) = identity()?;
    let endpoint = node_rpc_endpoint(node);
    let probe = TelemetryProbe::for_node(&endpoint, node.node_type, &current);
    let (height, hash, report) =
        probe
            .governance_at(Duration::from_secs(6))
            .map_err(|err| match err {
                ChainQueryError::RateLimited { .. } => {
                    anyhow::anyhow!("节点已限流，请稍后再查询治理概览。")
                }
                _ => anyhow::anyhow!("治理数据不可用或不一致，请稍后重新查询。"),
            })?;
    let (end_magic, _, end_genesis) = identity()?;
    ensure!(
        magic == end_magic && genesis == end_genesis && current(),
        "采样期间节点、网络或会话已变化。"
    );
    Ok(format!(
        "N3 治理概览 · 网络 {magic} · 高度 {height}\n{hash}\n{}",
        governance_summary(&report)
    ))
}

pub(crate) fn governance_summary(report: &crate::chain_state::GovernanceSnapshot) -> String {
    let mut lines = vec![format!(
        "委员会 {} 人 · 下一轮验证人 {} 人 · 候选人 {} 人",
        report.committee.len(),
        report.next_validators.len(),
        report.candidates.len()
    )];
    if report.candidates.is_empty() {
        lines.push("当前未查询到注册候选人。".into());
    }
    for (i, c) in report.candidates.iter().take(30).enumerate() {
        lines.push(format!(
            "{}. {} · {} 票{}{}",
            i + 1,
            c.public_key,
            c.votes,
            if report.is_committee_member(&c.public_key) {
                " · 委员会"
            } else {
                ""
            },
            if report.is_validator(&c.public_key) {
                " · 下一轮验证人"
            } else {
                ""
            }
        ));
    }
    if report.candidates.len() > 30 {
        lines.push("按票数列出前 30 位，完整名单可用「RPC getcandidates」查询。".into());
    }
    lines.push("票数排名不代表已当选。输入「链上身份」核对绑定公钥。".into());
    lines.join("\n")
}
