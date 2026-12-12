mod finding;
mod patterns;
mod rules;

use super::super::model::LogFinding;

pub(super) fn classify_log_line(line_number: usize, line: &str) -> Option<LogFinding> {
    let lower = line.to_ascii_lowercase();
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut finding = rules::classify_known_failure(line_number, trimmed, &lower)?;
    if finding.label == "Block replay failed" {
        if let Some((height, tx)) = replay_evidence(trimmed) {
            let transaction = tx.map_or_else(String::new, |id| format!(" · transaction 0x{id}"));
            finding.recommendation =
                format!("Block {height}{transaction}. {}", finding.recommendation);
        }
    }
    Some(finding)
}

/// Copy only a typed height and validated transaction ID into Agent advice.
fn replay_evidence(line: &str) -> Option<(u32, Option<String>)> {
    let value: serde_json::Value = serde_json::from_str(line.get(line.find('{')?..)?).ok()?;
    let height = u32::try_from(value["index"].as_u64()?).ok()?;
    let tx = value["error"]
        .as_str()
        .and_then(|s| s.strip_prefix("transaction "))
        .and_then(|s| s.split_once(" failed to verify"))
        .map(|(id, _)| id.strip_prefix("0x").unwrap_or(id))
        .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_owned);
    Some((height, tx))
}
