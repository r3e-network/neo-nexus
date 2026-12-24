mod finding;
mod patterns;
mod rules;

use std::collections::BTreeSet;

use super::super::model::LogFinding;

/// State belongs to a single window. Reuse the ASCII scratch space across
/// lines and retain only the first piece of evidence for each rule label.
#[derive(Default)]
pub(super) struct Classifier {
    lower: String,
    seen_labels: BTreeSet<&'static str>,
    pub(super) matched: usize,
}

impl Classifier {
    pub(super) fn classify_log_line(
        &mut self,
        line_number: usize,
        line: &str,
    ) -> Option<LogFinding> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Keep surrounding spaces for patterns such as " warn ".
        self.lower.clear();
        self.lower.push_str(line);
        self.lower.make_ascii_lowercase();
        let mut finding = self.classify_known_failure(line_number, trimmed)?;
        if finding.label == "Block replay failed" {
            if let Some((height, tx)) = replay_evidence(trimmed) {
                let transaction =
                    tx.map_or_else(String::new, |id| format!(" · transaction 0x{id}"));
                finding.recommendation =
                    format!("Block {height}{transaction}. {}", finding.recommendation);
            }
        }
        Some(finding)
    }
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
