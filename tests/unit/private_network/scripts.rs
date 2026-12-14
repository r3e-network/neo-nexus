//! Tests for private network shell command quoting

use super::quote::ps_argument_line;

use crate::private_network::sh_command_tokens;

#[test]
fn sh_command_tokens_single_quotes_the_binary_with_no_arguments() {
    let result = sh_command_tokens("neo-signer", &[]);
    assert_eq!(result, "'neo-signer'");
}

#[test]
fn sh_command_tokens_single_quotes_each_argument_and_joins_with_spaces() {
    let args = vec!["--port".to_string(), "20333".to_string()];
    let result = sh_command_tokens("neo-signer", &args);
    assert_eq!(result, "'neo-signer' '--port' '20333'");
}

#[test]
fn sh_command_tokens_quotes_arguments_containing_spaces() {
    let args = vec!["value with spaces".to_string()];
    let result = sh_command_tokens("command", &args);
    assert_eq!(result, "'command' 'value with spaces'");
}

#[test]
fn sh_command_tokens_escapes_embedded_single_quotes() {
    let args = vec!["it's".to_string()];
    let result = sh_command_tokens("command", &args);
    // A single quote is closed, escaped as \' and reopened.
    assert_eq!(result, "'command' 'it'\\''s'");
}

/// `Start-Process -ArgumentList` joins an array with spaces and quotes nothing,
/// so an argument holding a space reached the child process as two arguments.
#[test]
fn ps_argument_line_quotes_arguments_that_hold_spaces() {
    let args = vec![
        "--config".to_string(),
        "C:\\Program Files\\neo\\config.json".to_string(),
    ];
    assert_eq!(
        ps_argument_line(&args),
        "\"--config\" \"C:\\Program Files\\neo\\config.json\""
    );
}

#[test]
fn ps_argument_line_escapes_embedded_quotes_and_trailing_backslashes() {
    assert_eq!(
        ps_argument_line(&["say \"hi\"".to_string()]),
        "\"say \\\"hi\\\"\""
    );
    assert_eq!(
        ps_argument_line(&["C:\\dir\\".to_string()]),
        "\"C:\\dir\\\\\""
    );
}

#[test]
fn sh_command_tokens_preserves_argument_order() {
    let args = vec![
        "first".to_string(),
        "second".to_string(),
        "third".to_string(),
    ];
    let result = sh_command_tokens("cmd", &args);
    assert_eq!(result, "'cmd' 'first' 'second' 'third'");
}
