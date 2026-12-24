//! Diagnostic material shared with a model. Keep logs and structured data
//! useful without forwarding connection strings, paths in URLs or local peers.
use std::net::IpAddr;

use serde_json::Value;

fn internal_host(host: &str) -> bool {
    if !host.contains(['.', ':']) {
        return host.eq_ignore_ascii_case("localhost");
    }
    let host = host.trim_end_matches('.');
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip.to_canonical() {
            IpAddr::V4(v) => {
                v.is_private()
                    || v.is_loopback()
                    || v.is_link_local()
                    || v.is_unspecified()
                    || (v.octets()[0] == 100 && (64..128).contains(&v.octets()[1]))
            }
            IpAddr::V6(v) => {
                v.is_loopback()
                    || v.is_unspecified()
                    || v.is_unicast_link_local()
                    || v.is_unique_local()
            }
        };
    }
    let suffix = host.rsplit('.').next().unwrap_or(host);
    ["localhost", "internal", "local", "lan", "svc", "intranet"]
        .iter()
        .any(|s| suffix.eq_ignore_ascii_case(s) && (*s == "localhost" || host.contains('.')))
        || host
            .get(host.len().saturating_sub(10)..)
            .is_some_and(|s| s.eq_ignore_ascii_case(".home.arpa"))
}

fn address_field(name: &str) -> bool {
    [
        "endpoint",
        "host",
        "peer",
        "rpc_endpoint",
        "rpc_host",
        "p2p_endpoint",
    ]
    .iter()
    .any(|key| key.eq_ignore_ascii_case(name))
}

// A bare label is only an address in an explicitly named connection field.
// In particular, "peer=2" is a count and "12:30:00" is a time.
fn host_value(value: &str) -> bool {
    let authority = value
        .trim()
        .trim_matches(['"', '\'', '[', ']', '}', '(', ')', '（', '）', ',', ';'])
        .split('/')
        .next()
        .unwrap_or("");
    let host = match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.bytes().all(|c| c.is_ascii_digit()) => host,
        _ => authority,
    };
    (host.bytes().any(|c| c.is_ascii_alphabetic()) || host.parse::<IpAddr>().is_ok())
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
        && !["null", "true", "false", "unknown", "unavailable", "none"]
            .iter()
            .any(|word| host.eq_ignore_ascii_case(word))
}

#[derive(Default)]
enum AddressPart {
    #[default]
    None,
    Separator,
    Value,
}

impl AddressPart {
    fn consumes_host(&mut self, token: &str) -> bool {
        let name = |key: &str| address_field(key.trim_matches(['{', '(', '（', '"', '\'']));
        let value = match std::mem::take(self) {
            Self::Value => Some(token),
            Self::Separator if token.starts_with(['=', ':']) => Some(&token[1..]),
            _ => token
                .split_once(['=', ':'])
                .filter(|(key, _)| name(key))
                .map(|(_, value)| value),
        };
        match value {
            Some("") => *self = Self::Value,
            Some(value) => return host_value(value),
            None if name(token) => *self = Self::Separator,
            None => {}
        }
        false
    }
}

/// Applied only to already credential-masked text at model-facing exits.
/// Retain the original whitespace so line positions in a log stay meaningful.
pub(crate) fn hide_model_locations(text: &str) -> String {
    const FIELD_END: &[char] = &[',', ';', '，', '；', '。', '！', '？', '、'];
    let mut result = String::with_capacity(text.len());
    let mut pending = AddressPart::None;
    for part in text.split_inclusive(char::is_whitespace) {
        let word = part.trim_end();
        if word.contains("://") {
            result.push_str(super::REDACTED_VALUE);
            pending = AddressPart::None;
        } else {
            for field in word.split_inclusive(FIELD_END) {
                let token = field.trim_end_matches(FIELD_END);
                let private = pending.consumes_host(token)
                    || token
                        .split(|ch: char| {
                            !ch.is_ascii_alphanumeric() && !matches!(ch, '.' | '-' | ':')
                        })
                        .any(|host| {
                            internal_host(host)
                                || host.split_once(':').is_some_and(|(label, tail)| {
                                    internal_host(label)
                                        || internal_host(tail)
                                        || tail.split(':').any(internal_host)
                                })
                        });
                result.push_str(if private {
                    super::REDACTED_VALUE
                } else {
                    token
                });
                if field.len() != token.len() {
                    pending = AddressPart::None;
                    result.push_str(&field[token.len()..]);
                }
            }
        }
        if part.ends_with(['\n', '\r']) {
            pending = AddressPart::None;
        }
        result.push_str(&part[word.len()..]);
    }
    result
}

// A command-line flag can carry a location in its own argument or the next
// one. Recognize both path styles even when the console runs on another OS.
fn mask_argument_locations(args: &mut [Value]) {
    let mut expect_host = false;
    for arg in args {
        let Value::String(text) = arg else { continue };
        let pair = text.split_once('=').filter(|_| text.starts_with('-'));
        let key = pair
            .map_or(text.as_str(), |(key, _)| key)
            .trim_start_matches('-');
        let address = text.starts_with('-')
            && (address_field(key) || matches!(key, "rpc" | "rpc-host" | "p2p-host" | "seed"));
        let value = pair
            .map_or(text.as_str(), |(_, v)| v)
            .trim_matches(['"', '\'']);
        let absolute = value.starts_with(['/', '\\'])
            || matches!(value.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic());
        let next_host = address && pair.is_none();
        if absolute
            || value.contains("://")
            || ((expect_host && !text.starts_with('-') || address && pair.is_some())
                && host_value(value))
        {
            *text = match pair {
                Some((name, _)) => format!("{name}={}", super::REDACTED_VALUE),
                None => super::REDACTED_VALUE.to_owned(),
            };
        }
        expect_host = next_host;
    }
}

/// Only operator-controlled text, never identifiers, role names, key
/// references or watch fingerprints. The operator still sees configured paths.
pub(crate) fn redact_agent_settings(record: &mut Value, confined: bool) {
    let clean = |field: &mut Value| {
        if confined {
            redact_model_evidence(field);
        } else {
            super::redact_rpc_result(field);
        }
    };
    if confined {
        if let Some(args) = record.get_mut("args").and_then(Value::as_array_mut) {
            mask_argument_locations(args);
        }
        if let Some(peers) = record.get_mut("peers").and_then(Value::as_array_mut) {
            for peer in peers {
                peer["address"] = Value::String(super::REDACTED_VALUE.into());
            }
        }
    }
    for key in [
        "name",
        "version",
        "runtime_version",
        "labels",
        "peers",
        "restart_hold",
        "version_pin",
        "data_directory",
        "binary_path",
        "args",
    ] {
        if let Some(field) = record.get_mut(key) {
            clean(field);
        }
    }
    for (object, key) in [
        ("inspection_source", "source_name"),
        ("identity_witness", "source_name"),
        ("signer_lease", "backend_label"),
        ("hermes_copilot", "agent_version"),
        ("hermes_agent", "agent_version"),
    ] {
        if let Some(field) = record.get_mut(object).and_then(|item| item.get_mut(key)) {
            clean(field);
        }
    }
}

/// Some evidence contains text returned by a node or an earlier check. Work
/// on the string leaves so numbers, nulls and the report structure survive.
pub(crate) fn redact_model_evidence(value: &mut Value) {
    redact_evidence(value, None);
}

/// A shared Web console must also handle peers or servers named in JSON
/// keys. The standalone CLI retains its own local console policy.
pub(crate) fn redact_web_rpc(method: &str, value: &mut Value) {
    redact_evidence(value, Some(method));
}

// Ordinary field names, hashes and long unbroken payloads cannot contain
// separators for a credential assignment, internal IP or URI.
fn masked_rpc_text(text: &str) -> Option<String> {
    if text.bytes().all(|b| !b.is_ascii())
        || (!text.eq_ignore_ascii_case("localhost")
            && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return None;
    }
    // Keep the original controls and JSON whitespace if no rule applied.
    let clean = hide_model_locations(&super::redact_multiline(text));
    (clean != text && clean.contains(super::REDACTED_VALUE)).then_some(clean)
}

fn redact_evidence(value: &mut Value, rpc: Option<&str>) {
    match value {
        Value::Array(items) => {
            for item in items {
                if rpc == Some("getpeers") && item.as_str().is_some_and(host_value) {
                    *item = Value::String(super::REDACTED_VALUE.into());
                } else {
                    redact_evidence(item, rpc);
                }
            }
        }
        Value::Object(fields) => {
            if rpc.is_some() {
                // Drop the pair rather than merging unrelated keys under one
                // redaction label.
                fields.retain(|key, _| masked_rpc_text(key).is_none());
            }
            let peer = matches!(rpc, Some("getpeers" | "getversion"))
                || (rpc.is_some() && fields.keys().any(|k| k.eq_ignore_ascii_case("port")));
            for (key, field) in fields {
                if super::patterns::is_sensitive_arg(key)
                    || (address_field(key) && field.as_str().is_some_and(host_value))
                    || (peer && key.eq_ignore_ascii_case("address") && field.is_string())
                    || (rpc == Some("getversion")
                        && key.eq_ignore_ascii_case("origin")
                        && field.is_string())
                {
                    *field = Value::String(super::REDACTED_VALUE.into());
                } else {
                    redact_evidence(field, rpc);
                }
            }
        }
        Value::String(text) if rpc.is_some() => {
            if let Some(masked) = masked_rpc_text(text) {
                *text = masked;
            }
        }
        Value::String(text) => {
            *text = hide_model_locations(&super::redact_multiline(text));
        }
        _ => {}
    }
}
