use super::{
    patterns::{
        is_sensitive_arg, redact_embedded_sensitive_values, redact_json_like_sensitive_values,
        redact_sensitive_assignment, sensitive_value_extends_to_next,
    },
    REDACTED_VALUE,
};

pub fn redact_sensitive_text(value: &str) -> String {
    redact(value, false)
}

/// Preserve line boundaries for log filters and formatted evidence. Continue
/// masking quoted credentials and pending values across physical lines.
pub(crate) fn redact_multiline(value: &str) -> String {
    redact(value, true)
}

/// Mask the whole bounded window before taking a tail, filtering or building
/// excerpts. A value can start before the first line the caller will show.
pub(crate) fn redacted_log_lines(text: &str, prefix: &str) -> Vec<String> {
    if !super::patterns::needs_log_redaction(text) && !super::patterns::needs_log_redaction(prefix)
    {
        return text.lines().map(str::to_owned).collect();
    }
    // Prefix bytes are context only. Even a value that is still open at the
    // cut must leave every retained line in its original numbered position.
    let masked = if prefix.is_empty() {
        redact_multiline(text)
    } else {
        redact_multiline(&[prefix, text].concat())
    };
    let mut safe = masked.split('\n').skip(prefix.matches('\n').count());
    text.lines()
        .map(|_| {
            safe.next()
                .unwrap_or(REDACTED_VALUE)
                .trim_end_matches('\r')
                .to_owned()
        })
        .collect()
}

fn redact(value: &str, multiline: bool) -> String {
    let cleaned;
    let value = if value
        .chars()
        .any(|ch| ch.is_control() && !ch.is_whitespace())
    {
        cleaned = value
            .chars()
            .filter(|ch| !ch.is_control() || ch.is_whitespace())
            .collect::<String>();
        &cleaned
    } else {
        value
    };
    let json = redact_json_like_sensitive_values(value);
    let value = json.as_deref().unwrap_or(value);
    let mut redacted = String::with_capacity(value.len());
    let mut redact_next = false;
    let mut quote = None;
    let mut previous_end = 0;
    for token in value.split_whitespace() {
        if let Some(delimiter) = quote {
            if multiline {
                let start = token.as_ptr() as usize - value.as_ptr() as usize;
                for _ in value[previous_end..start].matches('\n') {
                    redacted.push('\n');
                    redacted.push_str(REDACTED_VALUE);
                }
                previous_end = start + token.len();
            }
            if closes_quote(token, delimiter) {
                quote = None;
            }
            continue;
        }
        if multiline {
            let start = token.as_ptr() as usize - value.as_ptr() as usize;
            let gap = &value[previous_end..start];
            redacted.push_str(gap);
            previous_end = start + token.len();
        } else if !redacted.is_empty() {
            redacted.push(' ');
        }
        if redact_next {
            redacted.push_str(REDACTED_VALUE);
            quote = open_quote(token);
            redact_next = matches!(token, "=" | ":") || sensitive_value_extends_to_next(token);
            continue;
        }
        if let Some((masked, next)) = redact_sensitive_assignment(token) {
            let (key, assigned) = token.split_once(['=', ':']).unwrap_or((token, ""));
            redacted.push_str(&masked);
            quote = open_quote(assigned);
            if is_recovery_phrase(key) && quote.is_none() && !assigned.starts_with(['"', '\'']) {
                break;
            }
            redact_next = next || sensitive_value_extends_to_next(assigned);
        } else if token.contains('@')
            && token.split("://").skip(1).any(|suffix| {
                suffix
                    .split(['/', '?', '#'])
                    .next()
                    .is_some_and(|authority| authority.contains('@'))
            })
        {
            redacted.push_str(REDACTED_VALUE);
        } else if let Some(masked) = redact_embedded_sensitive_values(token) {
            redacted.push_str(&masked);
        } else {
            redacted.push_str(token);
            if is_recovery_phrase(token) {
                redacted.push(' ');
                redacted.push_str(REDACTED_VALUE);
                break;
            }
            redact_next = !token.contains(REDACTED_VALUE) && is_sensitive_arg(token);
        }
    }
    redacted
}

fn is_recovery_phrase(key: &str) -> bool {
    let key = key.trim_start_matches('-');
    key.eq_ignore_ascii_case("mnemonic")
        || key.eq_ignore_ascii_case("seed-phrase")
        || key.eq_ignore_ascii_case("seed_phrase")
}

fn open_quote(token: &str) -> Option<char> {
    let quote = token.chars().next()?;
    (matches!(quote, '"' | '\'') && !closes_quote(&token[1..], quote)).then_some(quote)
}

fn closes_quote(token: &str, quote: char) -> bool {
    let mut escaped = false;
    for ch in token.chars() {
        if !escaped && ch == quote {
            return true;
        }
        escaped = !escaped && ch == '\\';
    }
    false
}
