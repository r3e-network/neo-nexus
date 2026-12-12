use chrono::{DateTime, NaiveDateTime};

use super::{LogEntry, SyncProgress};

pub(super) fn contains_any_case(haystack: &str, needles: &[&str]) -> bool {
    let lower = haystack.to_lowercase();
    needles.iter().any(|needle| lower.contains(needle))
}

pub(super) fn extract_bracket_number(line: &str, keyword: &str) -> Option<u64> {
    // Use ASCII case-folding so byte indices always align 1:1 with `line`,
    // avoiding UTF-8 boundary panics on characters like `İ` whose Unicode
    // lowercase changes byte length.
    let lower = line.to_ascii_lowercase();
    let needle = keyword.to_ascii_lowercase();
    let idx = lower.find(&needle)?;
    let from_idx = idx + needle.len();
    let rest = line.get(from_idx..)?.trim_start();
    let number_str: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    number_str.parse::<u64>().ok()
}

pub(super) fn ts_parse_timestamp(ts_str: &str) -> Option<u64> {
    let trimmed = ts_str.trim();
    if let Some(epoch) = parse_iso_timestamp_str(trimmed) {
        return Some(epoch);
    }

    trimmed
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse::<u64>()
        .ok()
        .filter(|&seconds| seconds > 1_000_000_000)
}

pub(super) fn parse_iso_timestamp_str(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return u64::try_from(dt.timestamp()).ok();
    }
    let normalized = trimmed.replace('/', "-").replace(' ', "T");
    // Support `+0000` / `-0500` timezone offsets without colon (e.g. Geth logs)
    if let Some(colon_fixed) = normalize_compact_offset(&normalized) {
        if let Ok(dt) = DateTime::parse_from_rfc3339(&colon_fixed) {
            return u64::try_from(dt.timestamp()).ok();
        }
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%m-%d|%H:%M:%S%.f",
        "%m-%d|%H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(&normalized, fmt) {
            return u64::try_from(naive.and_utc().timestamp()).ok();
        }
    }
    None
}

fn normalize_compact_offset(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    if bytes.len() < 6 {
        return None;
    }
    let sign_pos = bytes.len() - 5;
    if (bytes[sign_pos] == b'+' || bytes[sign_pos] == b'-')
        && bytes[sign_pos + 1..].iter().all(u8::is_ascii_digit)
    {
        let mut out = String::with_capacity(s.len() + 1);
        out.push_str(&s[..sign_pos + 3]);
        out.push(':');
        out.push_str(&s[sign_pos + 3..]);
        return Some(out);
    }
    None
}

pub(super) fn extract_neogo_height(line: &str) -> Option<u64> {
    if let Some(start) = line.find("blockHeight=") {
        let rest = &line[start + 12..];
        let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return num.parse().ok();
    }
    if let Some(start) = line.find("Block #") {
        let rest = &line[start + 7..];
        let num: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return num.parse().ok();
    }
    None
}

pub(super) fn extract_geth_block_height(line: &str) -> Option<SyncProgress> {
    if line.contains("Chain imported") || line.contains("importing blocks") {
        let current = extract_bracket_number(line, "block=")?;
        let target =
            extract_bracket_number(line, "of").or_else(|| extract_bracket_number(line, "total"))?;
        measured_sync_progress(current, target, extract_peer_count(line))
    } else if line.contains("Imported new chain segment") {
        let current = extract_bracket_number(line, "number=")?;
        let target = extract_bracket_number(line, "target=")
            .or_else(|| extract_bracket_number(line, "head="))?;
        measured_sync_progress(current, target, extract_peer_count(line))
    } else {
        None
    }
}

pub(super) fn extract_peer_count(line: &str) -> u32 {
    if let Some(start) = line.find("peers=") {
        let rest = &line[start + 6..];
        rest.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u32>()
            .unwrap_or(0)
    } else {
        0
    }
}

pub(super) fn measured_sync_progress(
    current: u64,
    target: u64,
    peers: u32,
) -> Option<SyncProgress> {
    if target == 0 || current > target {
        return None;
    }
    Some(SyncProgress {
        current_height: current,
        target_height: target,
        sync_percentage: (current as f64 / target as f64 * 100.0) as f32,
        peers_connected: peers,
    })
}

pub(super) fn parse_reth_json_entry(entry: &serde_json::Value) -> Option<LogEntry> {
    let ts = entry
        .get("timestamp")
        .and_then(|t| t.as_str())
        .and_then(parse_iso_timestamp_str)
        .or_else(|| {
            entry
                .get("time")
                .and_then(|t| t.as_i64())
                .and_then(|v| u64::try_from(v).ok())
        })
        .unwrap_or(0);
    let level = entry
        .get("level")
        .and_then(|l| l.as_str())
        .or_else(|| {
            entry
                .get("target")
                .and_then(|l| l.as_str())
                .and_then(|t| t.split(':').next())
        })
        .unwrap_or("info")
        .to_uppercase();
    let msg = entry
        .get("fields")
        .and_then(|f| f.get("message"))
        .and_then(|m| m.as_str())
        .or_else(|| entry.get("message").and_then(|m| m.as_str()))
        .unwrap_or("");
    let source = entry
        .get("target")
        .and_then(|t| t.as_str())
        .map(str::to_string);

    Some(LogEntry {
        timestamp: ts.max(1),
        level,
        message: msg.to_string(),
        source,
        metadata: entry.clone(),
    })
}

pub(super) fn find_log_level(line: &str) -> String {
    for token in line.split(|c: char| !c.is_ascii_alphanumeric()) {
        match token.to_ascii_uppercase().as_str() {
            "FATAL" | "CRIT" | "CRITICAL" => return "FATAL".to_string(),
            "ERROR" | "ERR" | "EROR" => return "ERROR".to_string(),
            "WARN" | "WARNING" | "WRN" => return "WARN".to_string(),
            "DEBUG" | "DBG" => return "DEBUG".to_string(),
            "TRACE" | "TRC" => return "TRACE".to_string(),
            "INFO" | "INF" => return "INFO".to_string(),
            _ => {}
        }
    }
    "INFO".to_string()
}

pub(super) fn extract_iso_timestamp(line: &str) -> Option<u64> {
    let first_token = line.split_whitespace().next()?;
    if let Some(ts) = parse_iso_timestamp_str(first_token) {
        return Some(ts);
    }
    for token in line.split_whitespace() {
        let clean = token.trim_matches(|c| matches!(c, '[' | ']' | '"'));
        if clean.contains('T') || clean.contains('-') {
            if let Some(ts) = parse_iso_timestamp_str(clean) {
                return Some(ts);
            }
        }
    }
    None
}

pub(super) fn extract_kv_value<'a>(haystack: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=");
    let start = haystack.find(&needle)?;
    let rest = &haystack[start + needle.len()..];
    if let Some(after_quote) = rest.strip_prefix('"') {
        let end = after_quote.find('"').unwrap_or(after_quote.len());
        Some(&after_quote[..end])
    } else {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

pub(super) fn extract_reth_height(line: &str) -> Option<u64> {
    if let Some(start) = line.find('#') {
        let rest = &line[start + 1..];
        rest.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u64>()
            .ok()
    } else {
        None
    }
}
