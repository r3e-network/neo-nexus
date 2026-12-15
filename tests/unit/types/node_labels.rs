use crate::types::{NodeLabels, MAX_NODE_LABEL_CHARS, MAX_NODE_TAGS, MAX_NODE_TAG_CHARS};

#[test]
fn labels_normalize_deduplicate_and_match_case_insensitively() {
    let labels = NodeLabels::parse(" Production ", " alice ", "validator, EU-west, validator")
        .expect("valid labels");
    assert_eq!(labels.environment, "Production");
    assert_eq!(labels.owner, "alice");
    assert_eq!(labels.tags, vec!["validator", "EU-west"]);
    assert_eq!(labels.tags_text(), "validator, EU-west");
    assert!(!labels.is_empty());
    assert!(labels.matches("", "", ""));
    assert!(labels.matches("production", "ALICE", "#EU-WEST"));
    assert!(labels.matches("Production", "", "validator"));
    assert!(!labels.matches("staging", "", ""));
    assert!(!labels.matches("", "bob", ""));
    assert!(!labels.matches("", "", "missing"));
}

#[test]
fn labels_reject_values_they_cannot_store() {
    let long_environment = "a".repeat(MAX_NODE_LABEL_CHARS + 1);
    assert!(NodeLabels::parse(&long_environment, "", "").is_err());
    assert!(NodeLabels::parse("prod", "team\u{0007}", "").is_err());
    assert!(NodeLabels::parse("prod", "", "bad tag").is_err());
    let long_tag = "t".repeat(MAX_NODE_TAG_CHARS + 1);
    assert!(NodeLabels::parse("prod", "", &long_tag).is_err());
    let many_tags = (0..=MAX_NODE_TAGS)
        .map(|index| format!("tag{index}"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(NodeLabels::parse("prod", "", &many_tags).is_err());
    assert!(
        NodeLabels::from_parts("prod", "", &["dup".into(), "DUP".into()])
            .expect("duplicates collapse rather than count twice")
            .tags
            == vec!["dup"]
    );
    assert!(NodeLabels::default().is_empty());
    assert_eq!(
        NodeLabels::from_stored("", "", "").expect("empty"),
        NodeLabels::default()
    );
}
