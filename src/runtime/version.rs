use std::cmp::Ordering;

pub(crate) fn compare_versions(left: &str, right: &str) -> Ordering {
    let (left_core, left_pre) = split_semver(left);
    let (right_core, right_pre) = split_semver(right);

    let (Some(left_numbers), Some(right_numbers)) =
        (core_numbers(left_core), core_numbers(right_core))
    else {
        // A version that is not a dotted numeric core is compared as text
        // rather than dropping its bad segments and pretending the remainder
        // is the whole number: 1.x.3 is not 1.3, and an overflowing component
        // is not zero.
        return left.trim().cmp(right.trim());
    };

    let length = left_numbers.len().max(right_numbers.len());
    for index in 0..length {
        let left_value = left_numbers.get(index).copied().unwrap_or(0);
        let right_value = right_numbers.get(index).copied().unwrap_or(0);
        match left_value.cmp(&right_value) {
            Ordering::Equal => {}
            ordering => return ordering,
        }
    }

    // Per SemVer, a stable release always outranks any prerelease of the same core.
    match (left_pre, right_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(lp), Some(rp)) => compare_prerelease(lp, rp),
    }
}

fn split_semver(raw: &str) -> (&str, Option<&str>) {
    let without_build = raw.trim().split('+').next().unwrap_or_default();
    let trimmed = without_build
        .strip_prefix(['v', 'V'])
        .unwrap_or(without_build);
    match trimmed.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
        Some((core, _)) => (core, None),
        None => (trimmed, None),
    }
}

fn core_numbers(core: &str) -> Option<Vec<u64>> {
    let mut numbers = Vec::new();
    for part in core.split('.') {
        let trimmed = part.trim();
        if trimmed.is_empty() || !trimmed.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        numbers.push(trimmed.parse::<u64>().ok()?);
    }
    (!numbers.is_empty()).then_some(numbers)
}

fn compare_prerelease(left: &str, right: &str) -> Ordering {
    let mut left_parts = left.split('.');
    let mut right_parts = right.split('.');
    loop {
        match (left_parts.next(), right_parts.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(l), Some(r)) => {
                let ord = match (l.parse::<u64>(), r.parse::<u64>()) {
                    (Ok(ln), Ok(rn)) => ln.cmp(&rn),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => l.cmp(r),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/runtime/version_tests.rs"]
mod tests;
