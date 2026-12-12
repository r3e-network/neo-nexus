//! Persist holes separately from disagreements. A node returning no root
//! cannot establish agreement, but it has not provided evidence of a fork.
use super::{audit::LIMIT, execution::Progress, DisputedRange};
use serde::{Deserialize, Serialize};

const MAX_RANGES: usize = 128;

#[derive(Default)]
pub(crate) struct AuditCursor {
    pub last: Option<u64>,
    pub disputed: Option<DisputedRange>,
    pub coverage: Coverage,
    pub revision: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Coverage {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub execution_reviews: Vec<Progress>,
    pub high_water: u64,
    pub pending: Vec<DisputedRange>,
    pub resume_at: u64,
    pub retried: usize,
    pub missing: usize,
}

impl Coverage {
    pub fn review_at(&self, height: u64) -> Option<&Progress> {
        self.execution_reviews.iter().find(|p| p.height == height)
    }

    pub fn first_difference(&self) -> Option<&Progress> {
        self.execution_reviews
            .iter()
            .find(|p| p.difference_at.is_some())
    }

    // Cache admission can discover a second incident before the monitor
    // has cleared the first. Keep all observed differences in height order.
    pub fn save_review(&mut self, next: Progress, from_cache: bool) -> bool {
        if self.execution_reviews.iter().any(|p| {
            p.height == next.height
                && ((next.difference_at.is_none() && (from_cache || p.difference_at.is_some()))
                    || (p.difference_at.is_some()
                        && p.block_hash == next.block_hash
                        && p.difference_at == next.difference_at))
        }) {
            return false;
        }
        self.execution_reviews
            .retain(|p| p.height != next.height || p.difference_at.is_some());
        self.execution_reviews.push(next);
        self.execution_reviews
            .sort_by_key(|p| (p.height, p.difference_at));
        true
    }

    pub fn remaining(&self) -> u64 {
        self.pending.iter().fold(0u64, |sum, span| {
            sum.saturating_add(span.through.saturating_sub(span.from).saturating_add(1))
        })
    }

    fn enqueue(&mut self, from: u64, through: u64) {
        if from > through {
            return;
        }
        self.pending.push(DisputedRange { from, through });
        self.pending.sort_unstable_by_key(|s| s.from);
        self.pending.dedup_by(|b, a| {
            if b.from <= a.through.saturating_add(1) {
                a.through = a.through.max(b.through);
                true
            } else {
                false
            }
        });
    }

    // Reserve room for new blocks each pass. Round-robin across old gaps so
    // pruned data at a single height cannot permanently starve newer evidence.
    pub fn plan(&mut self, previous: Option<u64>, from: &mut u64, tip: u64) -> Vec<u64> {
        self.high_water = self.high_water.max(previous.unwrap_or_default()).max(tip);
        if !self.pending.is_empty() {
            *from = (*from).max(tip.saturating_sub(LIMIT / 2 - 1));
        }
        if let Some(last) = previous {
            if let (Some(start), Some(end)) = (last.checked_add(1), from.checked_sub(1)) {
                self.enqueue(start, end);
            }
        }
        if tip < self.high_water {
            self.enqueue(tip + 1, self.high_water);
        }
        let spare = (LIMIT - (tip - *from + 1)).min(56) as usize;
        let mut retry = Vec::with_capacity(spare);
        if let Some(end) = from.checked_sub(1) {
            for (lo, hi) in [
                (self.resume_at, end),
                (0, self.resume_at.saturating_sub(1).min(end)),
            ] {
                for span in &self.pending {
                    if retry.len() == spare {
                        break;
                    }
                    let start = span.from.max(lo);
                    let stop = span.through.min(hi);
                    if start <= stop {
                        retry.extend((start..=stop).take(spare - retry.len()));
                    }
                }
                if self.resume_at == 0 {
                    break;
                }
            }
        }
        if let Some(last) = retry.last() {
            self.resume_at = last.saturating_add(1);
        }
        self.retried = retry.len();
        retry
    }

    pub fn finish(&mut self, sampled: &[u64], missing: &[u64]) {
        self.missing = missing.len();
        // A mismatch is now tracked by the separate dispute record. Only a
        // height with usable evidence can leave the pending queue.
        for &h in sampled {
            if missing.contains(&h) {
                self.enqueue(h, h);
                continue;
            }
            let Some(i) = self
                .pending
                .iter()
                .position(|s| s.from <= h && h <= s.through)
            else {
                continue;
            };
            let span = self.pending.remove(i);
            if h < span.through {
                self.pending.insert(
                    i,
                    DisputedRange {
                        from: h + 1,
                        ..span
                    },
                );
            }
            if h > span.from {
                self.pending.insert(
                    i,
                    DisputedRange {
                        through: h - 1,
                        ..span
                    },
                );
            }
        }
        // Bound persistent state under highly fragmented RPC failures. Merge
        // the closest two spans conservatively, never dropping a pending block.
        while self.pending.len() > MAX_RANGES {
            let Some((i, _)) = self
                .pending
                .windows(2)
                .enumerate()
                .min_by_key(|(_, s)| s[1].from.saturating_sub(s[0].through))
            else {
                break;
            };
            self.pending[i].through = self.pending.remove(i + 1).through;
        }
        if self.pending.is_empty() {
            self.resume_at = 0;
        }
    }
}
