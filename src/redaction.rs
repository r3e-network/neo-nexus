mod args;
mod model;
mod patterns;
mod text;

pub use args::redact_sensitive_args;
pub(crate) use model::{
    hide_model_locations, redact_agent_settings, redact_model_evidence, redact_web_rpc,
};
pub use text::redact_sensitive_text;
pub(crate) use text::{redact_multiline, redacted_log_lines};

pub const REDACTED_VALUE: &str = "<redacted>";

/// Preserve RPC field types, whitespace and hash strings. Mask sensitive
/// subtrees before pretty-printing so the output remains valid JSON.
pub fn redact_rpc_result(value: &mut serde_json::Value) {
    use serde_json::Value;
    match value {
        Value::Array(values) => values.iter_mut().for_each(redact_rpc_result),
        Value::Object(fields) => {
            for (key, field) in fields {
                if patterns::is_sensitive_arg(key) {
                    *field = Value::String(REDACTED_VALUE.to_owned());
                } else {
                    redact_rpc_result(field);
                }
            }
        }
        Value::String(text) => {
            let clean = redact_sensitive_text(text);
            if clean.contains(REDACTED_VALUE) {
                *text = clean;
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[path = "../tests/unit/redaction/tests.rs"]
mod tests;
