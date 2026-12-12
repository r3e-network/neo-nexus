//! One name per destination, and a breadcrumb that goes somewhere.
//!
//! `/monitor` was the nav's "Health", a breadcrumb reading "CloudWatch /
//! Metrics / All metrics" whose first two crumbs both linked to `/monitor`
//! itself, and a title reading "CloudWatch Metrics & Telemetry". `/config` had
//! four names across the nav, its own breadcrumb, its own title and the
//! services menu. **The word an operator clicked never appeared on the page
//! that opened.**
//!
//! These are shape checks, not a spell-checker: a crumb must not link to the
//! page it is on, and the nav's word for a destination must appear somewhere on
//! it.

use std::{collections::BTreeMap, fs, path::Path};

fn page_sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                if let Ok(text) = fs::read_to_string(&path) {
                    out.push((path.display().to_string(), text));
                }
            }
        }
    }
    let mut sources = Vec::new();
    walk(Path::new("src/web/pages"), &mut sources);
    assert!(!sources.is_empty(), "no page sources found");
    sources
}

/// One `breadcrumb(&[ … ])` call: the file it sits in, and its crumbs in order.
///
/// Grouped per call rather than per file, because a page module can hold more
/// than one handler and two trails sharing a first crumb is not a repeat.
fn breadcrumb_trails() -> Vec<(String, Vec<(String, String)>)> {
    let mut trails = Vec::new();
    for (path, text) in page_sources() {
        let mut rest = text.as_str();
        while let Some(at) = rest.find("breadcrumb(&[") {
            let after_open = &rest[at + "breadcrumb(&[".len()..];
            let Some(block_end) = find_closing_bracket(after_open) else {
                break;
            };
            let block = &after_open[..block_end];
            let mut crumbs = Vec::new();
            let mut scan = block;
            while let Some(open) = scan.find("(\"") {
                // Skip commented-out examples on the same line.
                let prefix = &scan[..open];
                if prefix
                    .rsplit('\n')
                    .next()
                    .is_some_and(|line| line.contains("//"))
                {
                    scan = &scan[open + 2..];
                    continue;
                }
                let tail = &scan[open + 2..];
                let Some(label_end) = tail.find('"') else {
                    break;
                };
                let label = &tail[..label_end];
                let after_label = &tail[label_end + 1..];
                let Some(href_open) = after_label.find('"') else {
                    scan = after_label;
                    continue;
                };
                let href_tail = &after_label[href_open + 1..];
                let Some(href_end) = href_tail.find('"') else {
                    break;
                };
                crumbs.push((label.to_string(), href_tail[..href_end].to_string()));
                scan = &href_tail[href_end + 1..];
            }
            if !crumbs.is_empty() {
                trails.push((path.clone(), crumbs));
            }
            rest = &after_open[block_end + 1..];
        }
    }
    assert!(
        trails.len() > 10,
        "only {} breadcrumb trails parsed; the scan has drifted from the pages",
        trails.len()
    );
    trails
}

fn find_closing_bracket(source: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in source.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

/// Every crumb, flattened, with the file it came from.
fn breadcrumb_crumbs() -> Vec<(String, String, String)> {
    breadcrumb_trails()
        .into_iter()
        .flat_map(|(file, crumbs)| {
            crumbs
                .into_iter()
                .map(move |(label, href)| (file.clone(), label, href))
        })
        .collect()
}

/// A crumb linking to the page it sits on is a control that does nothing, and
/// two of them in a row is a trail that does not lead anywhere.
#[test]
fn no_breadcrumb_repeats_the_same_destination() {
    let mut violations = Vec::new();
    for (file, crumbs) in breadcrumb_trails() {
        let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
        for (label, href) in &crumbs {
            if href.is_empty() {
                continue;
            }
            if let Some(previous) = seen.insert(href.as_str(), label.as_str()) {
                violations.push(format!(
                    "{file}: {href} is linked twice, as {previous:?} and as {label:?}"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "a breadcrumb links to the same destination more than once, so the trail does not \
         lead anywhere:\n  {}",
        violations.join("\n  ")
    );
}

/// The AWS service vocabulary is not this product's.
///
/// These are not cosmetic: "IAM", "KMS" and "EBS" are genuinely distinct
/// services in AWS, so borrowing them to describe one signer binding, one key
/// store and one inbound archive teaches a model that is wrong.
#[test]
fn no_breadcrumb_borrows_another_products_service_names() {
    const BORROWED: [&str; 8] = [
        "CloudWatch",
        "CloudTrail",
        "CloudFormation",
        "Systems Manager",
        "Elastic Block Store",
        "IAM",
        "KMS",
        "EC2",
    ];
    let violations: Vec<String> = breadcrumb_crumbs()
        .into_iter()
        .filter(|(_, label, _)| BORROWED.contains(&label.as_str()))
        .map(|(file, label, _)| format!("{file}: breadcrumb crumb {label:?}"))
        .collect();
    assert!(
        violations.is_empty(),
        "a breadcrumb names another product's service. Name what the page is:\n  {}",
        violations.join("\n  ")
    );
}

/// The word an operator clicked has to appear on the page that opens.
#[test]
fn every_nav_label_appears_on_the_page_it_opens() {
    let sources = page_sources();
    let mut missing = Vec::new();
    for (key, label) in crate::web::nav::destinations() {
        // The page module is found by its nav key; a handful do not map
        // one-to-one and are checked by the route-reachability gate instead.
        let module = format!("{}.rs", key.replace('-', "_"));
        let expected = Path::new("src/web/pages").join(module);
        let Some((_, text)) = sources.iter().find(|(path, _)| Path::new(path) == expected) else {
            continue;
        };
        if !text.contains(label) {
            missing.push(format!(
                "{key}: the nav says {label:?}, the page never does"
            ));
        }
    }
    assert!(
        missing.is_empty(),
        "the word an operator clicked does not appear on the page that opens:\n  {}",
        missing.join("\n  ")
    );
}
