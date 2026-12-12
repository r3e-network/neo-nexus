use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::fmt::Write;

/// neo-go serializes byte arrays as Base64. Accept the existing hexadecimal
/// wallet format as well, then validate the same decoded script everywhere.
pub(crate) fn contract_script_hex(script: &str) -> Option<String> {
    let input = script.trim();
    let hex = input.strip_prefix("0x").unwrap_or(input);
    if is_even_hex(hex) {
        return Some(hex.to_ascii_lowercase());
    }
    if input.is_empty() || input.starts_with("0x") {
        return None;
    }
    let bytes = STANDARD.decode(input).ok()?;
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(&mut encoded, "{byte:02x}").ok()?;
    }
    Some(encoded)
}

pub(crate) fn is_even_hex(value: &str) -> bool {
    !value.is_empty()
        && value.len().is_multiple_of(2)
        && value.chars().all(|character| character.is_ascii_hexdigit())
}

pub(crate) fn hex_bytes(value: &str) -> Option<Vec<u8>> {
    if !is_even_hex(value) {
        return None;
    }
    let mut bytes = Vec::with_capacity(value.len() / 2);
    for index in (0..value.len()).step_by(2) {
        bytes.push(u8::from_str_radix(&value[index..index + 2], 16).ok()?);
    }
    Some(bytes)
}
