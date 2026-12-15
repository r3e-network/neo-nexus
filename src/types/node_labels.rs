//! Operator-assigned grouping labels for a node.
//!
//! These are workspace metadata: environment, owner and free-form tags used to
//! group and filter the instance list. They do not change runtime configuration,
//! permissions or launch arguments.

use anyhow::{ensure, Result};

/// Longest accepted environment or owner value, in characters.
pub const MAX_NODE_LABEL_CHARS: usize = 64;
/// Most tags one node may carry.
pub const MAX_NODE_TAGS: usize = 16;
/// Longest accepted tag, in characters.
pub const MAX_NODE_TAG_CHARS: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NodeLabels {
    pub environment: String,
    pub owner: String,
    pub tags: Vec<String>,
}

impl NodeLabels {
    /// Parse the three fields an operator types on the node tags form.
    pub fn parse(environment: &str, owner: &str, tags: &str) -> Result<Self> {
        let mut parsed = Vec::new();
        for raw in tags.split(',') {
            let tag = normalize_tag(raw)?;
            if tag.is_empty() {
                continue;
            }
            ensure!(
                parsed.len() < MAX_NODE_TAGS,
                "a node can carry at most {MAX_NODE_TAGS} tags"
            );
            if !parsed
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&tag))
            {
                parsed.push(tag);
            }
        }
        Self::from_parts(environment, owner, &parsed)
    }

    /// Normalize and validate label parts already separated by the caller.
    pub fn from_parts(environment: &str, owner: &str, tags: &[String]) -> Result<Self> {
        let environment = normalize_text(environment, "environment")?;
        let owner = normalize_text(owner, "owner")?;
        ensure!(
            tags.len() <= MAX_NODE_TAGS,
            "a node can carry at most {MAX_NODE_TAGS} tags"
        );
        let mut normalized: Vec<String> = Vec::new();
        for tag in tags {
            let tag = normalize_tag(tag)?;
            if tag.is_empty() {
                continue;
            }
            if !normalized
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&tag))
            {
                normalized.push(tag);
            }
        }
        Ok(Self {
            environment,
            owner,
            tags: normalized,
        })
    }

    /// Read labels back from their comma-separated storage form.
    pub fn from_stored(environment: &str, owner: &str, tags: &str) -> Result<Self> {
        Self::parse(environment, owner, tags)
    }

    pub fn is_empty(&self) -> bool {
        self.environment.is_empty() && self.owner.is_empty() && self.tags.is_empty()
    }

    /// Comma-separated tags as shown in the form and stored in SQLite.
    pub fn tags_text(&self) -> String {
        self.tags.join(", ")
    }

    /// Whether these labels pass an instance-list filter.
    ///
    /// Empty filter values match everything. Comparisons ignore ASCII case so
    /// `Production` and `production` select the same group.
    pub fn matches(&self, environment: &str, owner: &str, tag: &str) -> bool {
        let environment = environment.trim();
        let owner = owner.trim();
        let tag = tag.trim().trim_start_matches('#');
        (environment.is_empty() || self.environment.eq_ignore_ascii_case(environment))
            && (owner.is_empty() || self.owner.eq_ignore_ascii_case(owner))
            && (tag.is_empty()
                || self
                    .tags
                    .iter()
                    .any(|value| value.eq_ignore_ascii_case(tag)))
    }
}

fn normalize_text(value: &str, field: &str) -> Result<String> {
    let trimmed = value.trim();
    ensure!(
        trimmed.chars().count() <= MAX_NODE_LABEL_CHARS,
        "{field} must be at most {MAX_NODE_LABEL_CHARS} characters"
    );
    ensure!(
        !trimmed.chars().any(char::is_control),
        "{field} must not contain control characters"
    );
    Ok(trimmed.to_string())
}

fn normalize_tag(value: &str) -> Result<String> {
    let trimmed = value.trim();
    ensure!(
        trimmed.chars().count() <= MAX_NODE_TAG_CHARS,
        "a tag must be at most {MAX_NODE_TAG_CHARS} characters"
    );
    ensure!(
        trimmed.chars().all(|character| {
            character.is_alphanumeric() || matches!(character, '-' | '_' | '.' | ':' | '/')
        }),
        "tags may contain letters, digits, '-', '_', '.', ':' or '/', got {trimmed:?}"
    );
    Ok(trimmed.to_string())
}

#[cfg(test)]
#[path = "../../tests/unit/types/node_labels.rs"]
mod tests;
