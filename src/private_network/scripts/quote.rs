pub(in crate::private_network) fn sh_command_tokens(
    binary_path: &str,
    arguments: &[String],
) -> String {
    std::iter::once(sh_literal(binary_path))
        .chain(arguments.iter().map(|argument| sh_literal(argument)))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn sh_arg_list_suffix(arguments: &[String]) -> String {
    if arguments.is_empty() {
        String::new()
    } else {
        format!(
            " {}",
            arguments
                .iter()
                .map(|argument| sh_literal(argument))
                .collect::<Vec<_>>()
                .join(" ")
        )
    }
}

pub(super) fn sh_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// One Windows command line for `Start-Process -ArgumentList`.
///
/// `-ArgumentList` takes a single string and, given an array, joins the
/// elements with a space without quoting any of them — so an argument holding
/// a space (a `--config` path under `C:\Users\First Last`) reached the child
/// process as two arguments. Each element is therefore quoted here, following
/// the rules the child's own command-line parser applies: backslashes are
/// doubled before a quote and before the closing quote.
pub(super) fn ps_argument_line(values: &[String]) -> String {
    values
        .iter()
        .map(|value| ps_quoted_argument(value))
        .collect::<Vec<_>>()
        .join(" ")
}

fn ps_quoted_argument(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    let mut backslashes = 0usize;
    for character in value.chars() {
        if character == '\\' {
            backslashes += 1;
            continue;
        }
        let emit = if character == '"' {
            backslashes * 2 + 1
        } else {
            backslashes
        };
        for _ in 0..emit {
            quoted.push('\\');
        }
        backslashes = 0;
        quoted.push(character);
    }
    for _ in 0..(backslashes * 2) {
        quoted.push('\\');
    }
    quoted.push('"');
    quoted
}

pub(super) fn ps_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
