//! Bounded secondary evidence. A state-root verdict stands even if transaction
//! outputs are unavailable. No raw VM values or log payloads leave this module.
use super::{hash, quantity, Call, ChainFamily, NodeConfig};
use serde::Serialize;
use serde_json::{json, Value};

const PAGE: usize = 8;
const TRACE: usize = 64;
mod detail;
mod progress;
use super::Comparison;
pub use detail::{Location, OutputSummary};
pub(crate) use progress::Progress;
pub(super) use progress::Scan;

#[derive(Debug, Serialize, PartialEq, Eq, Copy, Clone)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    PageAgrees,
    OutputMismatch,
    ListMismatch,
    Incomplete,
    BlockChanged,
    InvalidOffset,
}

#[derive(Debug, Serialize)]
pub struct ExecutionCheck {
    #[serde(skip)]
    pub(super) scan_key: Option<String>,
    #[serde(skip)]
    list_hash: Option<String>,
    pub height: u64,
    pub block_hash: String,
    pub transactions: Option<usize>,
    pub compared: usize,
    pub offset: usize,
    pub next_offset: Option<usize>,
    pub transaction_id: Option<String>,
    pub transaction_index: Option<usize>,
    pub differences: Vec<&'static str>,
    pub finding: &'static str,
    pub outcome: Outcome,
    pub left: Option<OutputSummary>,
    pub right: Option<OutputSummary>,
    pub locations: Vec<Location>,
    pub left_issue: Option<&'static str>,
    pub right_issue: Option<&'static str>,
}

impl ExecutionCheck {
    pub(crate) fn page_agrees(&self) -> bool {
        self.outcome == Outcome::PageAgrees
    }

    pub fn summary(&self) -> String {
        let total = self
            .transactions
            .map_or_else(|| "未知".to_owned(), |n| n.to_string());
        let mut text = format!(
            "区块 {} · 交易总数 {total} · 起始索引 {} · 已比较 {} 笔。",
            self.height, self.offset, self.compared
        );
        if let Some(index) = self.transaction_index {
            text.push_str(&format!("\n交易索引 {index}"));
            if let Some(tx) = &self.transaction_id {
                text.push_str(&format!(" · {tx}"));
            }
        }
        for (side, s, problem) in [
            ("左侧", &self.left, self.left_issue),
            ("右侧", &self.right, self.right_issue),
        ] {
            if let Some(info) = s {
                text.push_str(&format!("\n{side} · {}", info.summary()));
            }
            if let Some(issue) = problem {
                text.push_str(&format!("\n{side} · {issue}"));
            }
        }
        for location in &self.locations {
            text.push_str(&format!(
                "\n差异位置 {} · {}",
                location.path, location.reason
            ));
        }
        text.push_str(&format!("\n{}", self.finding));
        text
    }
}

type Issue = &'static str;
fn transactions(
    node: &NodeConfig,
    height: u64,
    pinned: &str,
    rpc: &Call<'_>,
) -> Result<Vec<String>, Issue> {
    let invalid = "区块格式或交易列表无效";
    let unavailable = "未取得区块，请检查 RPC 和历史数据";
    let (block, index, key) = match node.node_type.family() {
        ChainFamily::NeoN3 => {
            let v = rpc(node, "getblock", json!([height, 1])).map_err(|_| unavailable)?;
            let index = v["index"].as_u64().ok_or(invalid)?;
            (v, index, "tx")
        }
        ChainFamily::NeoX => {
            let v = rpc(
                node,
                "eth_getBlockByNumber",
                json!([format!("0x{height:x}"), false]),
            )
            .map_err(|_| unavailable)?;
            let index = quantity(&v["number"]).map_err(|_| invalid)?;
            (v, index, "transactions")
        }
    };
    if index != height || hash(&block["hash"]).map_err(|_| invalid)? != pinned {
        return Err("区块高度或哈希已变化");
    }
    let items = block[key].as_array().ok_or(invalid)?;
    if items.len() > 10_000 {
        return Err("区块交易数超过单次核验上限");
    }
    let ids = items
        .iter()
        .map(|v| hash(v.get("hash").unwrap_or(v)).map_err(|_| invalid))
        .collect::<Result<Vec<_>, _>>()?;
    let mut seen = std::collections::HashSet::new();
    if !ids.iter().all(|id| seen.insert(id)) {
        return Err("区块包含重复交易编号");
    }
    Ok(ids)
}

fn read(
    node: &NodeConfig,
    id: &str,
    index: usize,
    height: u64,
    pinned: &str,
    rpc: &Call<'_>,
) -> Result<Execution, Issue> {
    match node.node_type.family() {
        ChainFamily::NeoN3 => {
            let v = rpc(node, "getapplicationlog", json!([id]))
                .ok()
                .filter(|v| !v.is_null())
                .ok_or("缺少应用日志，请检查 ApplicationLogs、历史保留范围和 RPC 时限")?;
            n3(v, id).ok_or("应用日志的交易编号或执行字段无效")
        }
        ChainFamily::NeoX => {
            let v = rpc(node, "eth_getTransactionReceipt", json!([id]))
                .ok()
                .filter(|v| !v.is_null())
                .ok_or("缺少交易回执，请检查历史保留范围和 RPC 时限")?;
            receipt(v, id, height, pinned, index).ok_or("回执的交易编号、区块、索引或执行字段无效")
        }
    }
}

// Exists only during an audit. Neither raw output nor a digest of private
// values belongs in the serialized report, event journal or assistant input.
pub(super) struct Conflict {
    ids: Vec<String>,
    index: usize,
    left: Execution,
    right: Execution,
}

impl Conflict {
    pub(super) fn corroborate(
        &self,
        node: &NodeConfig,
        height: u64,
        pinned: &str,
        rpc: &Call<'_>,
    ) -> Result<(bool, bool), Issue> {
        let verify = || {
            if transactions(node, height, pinned, rpc)? != self.ids {
                return Err("交易列表与原区块不一致");
            }
            Ok(())
        };
        verify()?;
        let output = read(node, &self.ids[self.index], self.index, height, pinned, rpc)?;
        verify()?;
        Ok((output == self.left, output == self.right))
    }
}

pub(super) fn inspect(
    left: &NodeConfig,
    right: &NodeConfig,
    height: u64,
    pinned: &str,
    rpc: &Call<'_>,
) -> ExecutionCheck {
    inspect_page(left, right, height, pinned, Scan::Page(0), rpc).0
}

pub(super) fn inspect_page(
    left: &NodeConfig,
    right: &NodeConfig,
    height: u64,
    pinned: &str,
    scan: Scan<'_>,
    rpc: &Call<'_>,
) -> (ExecutionCheck, Option<Conflict>) {
    let mut out = ExecutionCheck {
        scan_key: None,
        list_hash: None,
        height,
        block_hash: pinned.to_owned(),
        transactions: None,
        compared: 0,
        offset: match scan {
            Scan::Monitor(..) => 0,
            Scan::Page(n) | Scan::Extended(n) => n,
        },
        next_offset: None,
        transaction_id: None,
        transaction_index: None,
        differences: Vec::new(),
        finding: "未能确认两侧的交易列表。请检查区块来源并重试。",
        outcome: Outcome::Incomplete,
        left: None,
        right: None,
        locations: Vec::new(),
        left_issue: None,
        right_issue: None,
    };
    let lists = || {
        (
            transactions(left, height, pinned, rpc),
            transactions(right, height, pinned, rpc),
        )
    };
    let (a, b) = lists();
    out.left_issue = a.as_ref().err().copied();
    out.right_issue = b.as_ref().err().copied();
    let (Ok(ids), Ok(other)) = (a, b) else {
        return (out, None);
    };
    if ids != other {
        out.transaction_index = Some(
            ids.iter()
                .zip(&other)
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| ids.len().min(other.len())),
        );
        out.outcome = Outcome::ListMismatch;
        out.finding = "区块哈希相同，交易列表或顺序不同。请先核对区块来源，暂不判断执行结果。";
        return (out, None);
    }
    out.list_hash = matches!(scan, Scan::Monitor(..)).then(|| progress::list_hash(&ids));
    let (offset, scan_key) = scan.start(&ids, out.list_hash.as_deref());
    out.offset = offset;
    out.scan_key = scan_key;
    out.transactions = Some(ids.len());
    if offset != 0 && offset >= ids.len() {
        out.outcome = Outcome::InvalidOffset;
        out.finding = "交易索引超出区块范围，未检查执行结果。";
        return (out, None);
    }
    let mut mismatch = None;
    let limit = if matches!(scan, Scan::Page(_)) {
        PAGE
    } else {
        TRACE
    };
    for (index, id) in ids.iter().enumerate().skip(offset).take(limit) {
        let a = read(left, id, index, height, pinned, rpc);
        let b = read(right, id, index, height, pinned, rpc);
        if a.is_err() || b.is_err() {
            out.left_issue = a.err();
            out.right_issue = b.err();
            out.transaction_id = Some(id.clone());
            out.transaction_index = Some(index);
            out.finding = "本笔执行证据不完整，不能据此认定执行分歧或一致。";
            return (out, None);
        }
        if let (Ok(a), Ok(b)) = (a, b) {
            out.compared += 1;
            if a != b {
                mismatch = Some((index, a, b));
                break;
            }
        }
    }
    // Application logs are indexed by txid, not block. Re-pin both lists
    // before publishing any attribution or claiming a successful page.
    let (a, b) = lists();
    let changed = |list: Result<Vec<String>, Issue>| match list {
        Ok(v) if v == ids => None,
        Ok(_) => Some("复核时交易顺序或内容已变化"),
        Err(issue) => Some(issue),
    };
    out.left_issue = changed(a);
    out.right_issue = changed(b);
    if out.left_issue.is_some() || out.right_issue.is_some() {
        out.outcome = Outcome::BlockChanged;
        out.finding = "读取执行结果后无法复核原区块，已丢弃本次执行判断。请重新核对同一高度。";
        return (out, None);
    }
    if let Some((index, a, b)) = mismatch {
        out.transaction_index = Some(index);
        out.transaction_id = Some(ids[index].clone());
        out.outcome = Outcome::OutputMismatch;
        out.finding="这是本次检查范围内首个输出差异。请核对协议激活高度、原始区块和独立节点结果，暂不判断责任方。";
        detail::describe(&mut out, &a, &b);
        return (
            out,
            Some(Conflict {
                ids,
                index,
                left: a,
                right: b,
            }),
        );
    }
    out.outcome = Outcome::PageAgrees;
    out.finding = if ids.is_empty() {
        "空块没有交易输出，请核对父块状态、原生合约及区块持久化逻辑。"
    } else if offset + out.compared < ids.len() {
        out.next_offset = Some(offset + out.compared);
        "本段交易输出一致，后续交易尚未检查。"
    } else if offset != 0 {
        "本段交易输出一致，未复查更早的交易。"
    } else {
        "本块交易输出一致，仍需核对状态写入、原生合约和协议激活高度。"
    };
    (out, None)
}

#[derive(PartialEq, Eq)]
pub(super) struct Execution {
    pub(super) success: bool,
    pub(super) gas: u64,
    pub(super) stack: Value,
    pub(super) events: Value,
}

pub(super) fn n3(mut log: Value, id: &str) -> Option<Execution> {
    if hash(&log["txid"]).ok()? != id {
        return None;
    }
    let [exec] = log.get_mut("executions")?.as_array_mut()?.as_mut_slice() else {
        return None;
    };
    if exec["trigger"] != "Application"
        || !exec["stack"].is_array()
        || !exec["notifications"].is_array()
    {
        return None;
    }
    let success = match exec["vmstate"].as_str()? {
        "HALT" if exec["exception"].is_null() => true,
        "FAULT" => false,
        _ => return None,
    };
    let gas = &exec["gasconsumed"];
    let gas = gas.as_u64().or_else(|| gas.as_str()?.parse().ok())?;
    Some(Execution {
        success,
        gas,
        stack: exec["stack"].take(),
        events: exec["notifications"].take(),
    })
}

fn hex_data(value: &Value, bytes: Option<usize>) -> bool {
    value
        .as_str()
        .and_then(|s| s.strip_prefix("0x"))
        .is_some_and(|s| {
            s.len().is_multiple_of(2)
                && bytes.is_none_or(|n| s.len() / 2 == n)
                && s.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

// Check any supplied provenance before stripping client-specific log metadata.
// A pair returning identical stale or removed logs is not valid evidence.
pub(super) fn receipt_fields(
    value: &Value,
    id: &str,
    height: u64,
    block: &str,
    index: usize,
) -> Option<(bool, u64, usize)> {
    let index = u64::try_from(index).ok()?;
    if hash(&value["transactionHash"]).ok()? != id
        || hash(&value["blockHash"]).ok()? != block
        || quantity(&value["blockNumber"]).ok()? != height
        || value
            .get("transactionIndex")
            .is_some_and(|v| quantity(v).ok() != Some(index))
    {
        return None;
    }
    let success = match quantity(&value["status"]).ok()? {
        0 => false,
        1 => true,
        _ => return None,
    };
    let gas = quantity(&value["gasUsed"]).ok()?;
    let logs = value.get("logs")?.as_array()?;
    if !success && !logs.is_empty() {
        return None;
    }
    let mut prior = None;
    for entry in logs {
        let obj = entry.as_object()?;
        let topics = obj.get("topics")?.as_array()?;
        if !hex_data(obj.get("address")?, Some(20))
            || topics.len() > 4
            || !topics.iter().all(|v| hex_data(v, Some(32)))
            || !hex_data(obj.get("data")?, None)
            || obj.get("removed").is_some_and(|v| v != false)
            || obj
                .get("transactionIndex")
                .is_some_and(|v| quantity(v).ok() != Some(index))
            || obj
                .get("transactionHash")
                .is_some_and(|v| hash(v).ok().as_deref() != Some(id))
            || obj
                .get("blockNumber")
                .is_some_and(|v| quantity(v).ok() != Some(height))
            || obj
                .get("blockHash")
                .is_some_and(|v| hash(v).ok().as_deref() != Some(block))
        {
            return None;
        }
        if let Some(v) = obj.get("logIndex") {
            let current = quantity(v).ok()?;
            if prior.is_some_and(|last| current <= last) {
                return None;
            }
            prior = Some(current);
        }
    }
    Some((success, gas, logs.len()))
}

pub(super) fn receipt(
    mut value: Value,
    id: &str,
    height: u64,
    block: &str,
    index: usize,
) -> Option<Execution> {
    let (success, gas, _) = receipt_fields(&value, id, height, block, index)?;
    for entry in value.get_mut("logs")?.as_array_mut()? {
        entry
            .as_object_mut()?
            .retain(|k, _| matches!(k.as_str(), "address" | "topics" | "data"));
        // Already validated as hex. Different address checksums or hex
        // letter case represent identical bytes.
        fn lowercase(v: &mut Value) {
            if let Value::String(s) = v {
                s.make_ascii_lowercase();
            }
        }
        lowercase(&mut entry["address"]);
        lowercase(&mut entry["data"]);
        for topic in entry.get_mut("topics")?.as_array_mut()? {
            lowercase(topic);
        }
    }
    Some(Execution {
        success,
        gas,
        stack: Value::Null,
        events: value["logs"].take(),
    })
}
