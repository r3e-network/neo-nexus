use std::cmp::Ordering;

use super::compare_versions;

/// A version with a non-numeric or overflowing component is not a shorter
/// numeric version: dropping the bad segment made 1.x.3 compare as 1.3 and an
/// overflowing component as zero, reversing upgrade decisions.
#[test]
fn malformed_or_overflowing_components_fall_back_instead_of_vanishing() {
    assert_eq!(
        compare_versions("1.x.3", "1.4.0"),
        "1.x.3".cmp("1.4.0"),
        "1.x.3 must not read as 1.3 against 1.4.0"
    );
    assert_eq!(
        compare_versions("1.99999999999999999999.0", "1.2.0"),
        "1.99999999999999999999.0".cmp("1.2.0"),
        "an overflowing component must not become zero"
    );
}

#[test]
fn dotted_numeric_versions_and_prereleases_still_order_by_semver() {
    assert_eq!(compare_versions("v0.122.0", "0.121.9"), Ordering::Greater);
    assert_eq!(compare_versions("1.2", "1.2.0"), Ordering::Equal);
    assert_eq!(compare_versions("1.2.0-rc1", "1.2.0"), Ordering::Less);
    assert_eq!(compare_versions("1.2.0+build9", "1.2.0"), Ordering::Equal);
}
