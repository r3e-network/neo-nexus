mod catalog;
mod model;

use super::finding::finding;
use crate::logs::LogFinding;

use self::catalog::known_failure_rules;

impl super::Classifier {
    pub(super) fn classify_known_failure(
        &mut self,
        line_number: usize,
        trimmed: &str,
    ) -> Option<LogFinding> {
        let rule = known_failure_rules()
            .iter()
            .find(|rule| rule.matches(&self.lower))?;
        self.matched += 1;
        self.seen_labels.insert(rule.label).then(|| {
            finding(
                rule.label,
                line_number,
                trimmed,
                rule.recommendation,
                rule.status,
            )
        })
    }
}
