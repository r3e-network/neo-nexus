use super::REDACTED_VALUE;

mod json_like;

pub(super) use self::json_like::redact_json_like_sensitive_values;

const SENSITIVE_KEY_FRAGMENTS: &[&str] = &[
    "password",
    "passphrase",
    "secret",
    "token",
    "apikey",
    "accesskey",
    "auth",
    "authorization",
    "bearer",
    "mnemonic",
    "seed",
    "wif",
    "privatekey",
    "webhook",
    "credential",
    "jwt",
    "cookie",
    "accesstoken",
    "refreshtoken",
    "walletkey",
    "clientsecret",
];

const SENSITIVE_PAIRS: &[(&str, &str)] = &[
    ("api", "key"),
    ("access", "key"),
    ("routing", "key"),
    ("private", "key"),
    ("wallet", "key"),
    ("chat", "id"),
];

/// A conservative fast path for bounded log windows. The parser can only
/// match a key containing a fragment or both words of a sensitive pair.
/// Embedded controls can split a word and must go through the parser.
pub(super) fn needs_log_redaction(text: &str) -> bool {
    // C0/DEL or a possible UTF-8 C1 control, including a split key.
    if text
        .bytes()
        .any(|b| b == 0xc2 || (b.is_ascii_control() && !b.is_ascii_whitespace()))
        || (text.contains('@') && text.contains("://"))
    {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    SENSITIVE_KEY_FRAGMENTS
        .iter()
        .any(|word| lower.contains(word))
        || SENSITIVE_PAIRS
            .iter()
            .any(|(first, last)| lower.contains(first) && lower.contains(last))
}

pub(super) fn redact_sensitive_assignment(value: &str) -> Option<(String, bool)> {
    let (key, separator, assigned_value) = sensitive_assignment(value)?;
    Some((
        format!("{key}{separator}{REDACTED_VALUE}"),
        assigned_value.is_empty(),
    ))
}

pub(super) fn redact_embedded_sensitive_values(value: &str) -> Option<String> {
    let mut output = String::new();
    let mut cursor = 0;
    let mut scan_from = 0;
    let mut changed = false;

    while let Some(segment_start) = next_parameter_delimiter(value, scan_from) {
        let key_start = segment_start + 1;
        let Some(end) = value[key_start..].find(['=', '?', '&', ';', '#']) else {
            break;
        };
        let separator = key_start + end;
        if !value[separator..].starts_with('=') {
            scan_from = separator;
            continue;
        }
        let key = &value[key_start..separator];
        let value_start = separator + 1;
        let value_end = next_parameter_value_end(value, value_start);
        scan_from = value_end;

        if !is_sensitive_arg(key) {
            continue;
        }

        output.push_str(&value[cursor..value_start]);
        output.push_str(REDACTED_VALUE);
        cursor = value_end;
        changed = true;
    }

    changed.then(|| {
        output.push_str(&value[cursor..]);
        output
    })
}

pub(super) fn sensitive_value_extends_to_next(value: &str) -> bool {
    let key = trimmed_key(value);
    ["bearer", "basic", "token"]
        .iter()
        .any(|word| key.eq_ignore_ascii_case(word))
}

pub(super) fn is_sensitive_arg(value: &str) -> bool {
    let key = trimmed_key(value);
    let sensitive = |part: &str| {
        SENSITIVE_KEY_FRAGMENTS
            .iter()
            .any(|word| part.eq_ignore_ascii_case(word))
    };
    if !key.contains(['-', '_']) {
        return sensitive(key);
    }
    let mut previous: &str = "";
    for part in key.split(['-', '_']).filter(|s| !s.is_empty()) {
        if sensitive(part)
            || SENSITIVE_PAIRS.iter().any(|(first, last)| {
                part.eq_ignore_ascii_case(last) && previous.eq_ignore_ascii_case(first)
            })
        {
            return true;
        }
        previous = part;
    }
    false
}

fn sensitive_assignment(value: &str) -> Option<(&str, char, &str)> {
    ['=', ':'].iter().find_map(|separator| {
        let (key, assigned_value) = value.split_once(*separator)?;
        (is_sensitive_arg(key) && !assigned_value.contains(REDACTED_VALUE)).then_some((
            key,
            *separator,
            assigned_value,
        ))
    })
}

// Preserve the original trimming order. Only fragment matching treats
// hyphens and underscores alike. Continuation markers require a whole key.
fn trimmed_key(value: &str) -> &str {
    value
        .trim_start_matches('-')
        .trim_matches(|character: char| {
            matches!(character, '"' | '\'' | ':' | ',' | '{' | '}' | '[' | ']')
        })
}

fn next_parameter_delimiter(value: &str, from: usize) -> Option<usize> {
    value[from..]
        .find(['?', '&', ';'])
        .map(|index| from + index)
}

fn next_parameter_value_end(value: &str, from: usize) -> usize {
    value[from..]
        .find(['&', ';', '#'])
        .map_or(value.len(), |index| from + index)
}
