//! Bounded, typed evidence from neo-go console logs. Never pass an untrusted
//! log string to the UI or a model as a validator identity or instruction.
use super::LogSnapshot;

#[derive(Debug, serde::Serialize, Default)]
pub(crate) struct Round {
    pub height: u64,
    pub view: u64,
    pub validator_index: i64,
    pub role: &'static str,
    pub last_commit_sent: Option<u64>,
    pub last_approved: Option<u64>,
    pub skipped_view_changes: u32,
}

impl Round {
    pub fn summary(&self) -> String {
        let value = |n: Option<u64>| n.map_or_else(|| "unobserved".to_owned(), |h| h.to_string());
        format!("Latest dBFT log evidence · {} #{} · height {} · view {} · last commit sent {} · last locally approved block {} · skipped view changes {}.",
            self.role,self.validator_index,self.height,self.view,value(self.last_commit_sent),value(self.last_approved),self.skipped_view_changes)
    }
    pub fn struggling(&self) -> bool {
        self.watch_only() || self.view >= 2 || self.skipped_view_changes >= 2
    }
    pub fn watch_only(&self) -> bool {
        self.role == "Watch only"
    }
}

pub(crate) fn latest(snapshot: &LogSnapshot) -> Option<Round> {
    let mut round = None::<Round>;
    let mut commit = None;
    let mut approved = None;
    for line in &snapshot.lines {
        if line.starts_with("== NeoNexus launch ") || line.starts_with("== NeoNexus stop ") {
            round = None;
            commit = None;
            approved = None;
            continue;
        }
        let Some((_, tail)) = line.split_once("INFO\t") else {
            continue;
        };
        let (msg, data) = tail.split_once('\t').unwrap_or((tail, ""));
        if msg == "starting consensus service" || msg == "stopping consensus service" {
            round = None;
            commit = None;
            approved = None;
            continue;
        }
        if msg == "skip change view" {
            if let Some(r) = round.as_mut() {
                r.skipped_view_changes += 1;
            }
            continue;
        }
        if !matches!(
            msg,
            "initializing dbft" | "changing dbft view" | "sending Commit" | "approving block"
        ) {
            continue;
        }
        let Ok(obj) = serde_json::from_str::<serde_json::Value>(data) else {
            continue;
        };
        let Some(height) = obj["height"].as_u64() else {
            continue;
        };
        match msg {
            "initializing dbft" | "changing dbft view" => {
                let (Some(view), Some(index)) = (obj["view"].as_u64(), obj["index"].as_i64())
                else {
                    continue;
                };
                let role = match obj["role"].as_str() {
                    Some("Primary") => "Primary",
                    Some("Backup") => "Backup",
                    Some("WatchOnly") => "Watch only",
                    _ => "Unknown",
                };
                let skipped_view_changes = round
                    .as_ref()
                    .filter(|r| r.height == height && msg == "changing dbft view")
                    .map_or(0, |r| r.skipped_view_changes);
                round = Some(Round {
                    height,
                    view,
                    role,
                    validator_index: index,
                    last_approved: approved,
                    last_commit_sent: commit,
                    skipped_view_changes,
                });
            }
            "sending Commit" => {
                commit = Some(height);
                if let Some(r) = round.as_mut() {
                    r.last_commit_sent = commit;
                }
            }
            "approving block" => {
                approved = Some(height);
                if let Some(r) = round.as_mut() {
                    r.last_approved = approved;
                }
            }
            _ => {}
        }
    }
    round
}

#[cfg(test)]
#[path = "../../tests/unit/logs/consensus.rs"]
mod tests;
