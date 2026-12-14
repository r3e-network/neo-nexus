use super::super::*;

use crate::redaction::redact_sensitive_text;

pub(in crate::private_network) fn validate_signer_command(value: &str) -> Result<String> {
    let command = value.trim();
    if command.is_empty() {
        anyhow::bail!("signer sidecar command is empty");
    }
    if command.len() > 4096 {
        anyhow::bail!("signer sidecar command is too long");
    }
    if command
        .chars()
        .any(|character| character.is_control() && character != '\t')
    {
        anyhow::bail!("signer sidecar command contains control characters");
    }
    if command.contains('|') {
        anyhow::bail!("signer sidecar command must not contain pipe separators");
    }
    // The command is copied into the manifest, the runbook, the wallet
    // provisioning document and the validation report, and the pack states
    // that it carries references only. A command whose own redaction changes
    // it contradicts the pack it is written into, so it is refused here rather
    // than copied into four files and flagged after the fact.
    if command_carries_secret_material(command) {
        anyhow::bail!(
            "signer sidecar command must not carry a password, token or other secret; the launch pack holds references only — have the sidecar read its own configuration"
        );
    }
    Ok(command.to_string())
}

/// Whether redacting the command changes any of its tokens.
///
/// Compared token by token, because redaction also normalises whitespace and
/// a command with two spaces between arguments is not carrying a secret. A
/// `{placeholder}` that redaction masks is a reference, not a secret: it is
/// substituted from the signer's own fields before the command runs.
fn command_carries_secret_material(command: &str) -> bool {
    let tokens = command.split_whitespace().collect::<Vec<_>>();
    let redacted = redact_sensitive_text(command);
    let redacted = redacted.split_whitespace().collect::<Vec<_>>();
    redacted.len() != tokens.len()
        || tokens.iter().zip(&redacted).any(|(token, masked)| {
            token != masked && !(token.starts_with('{') && token.ends_with('}'))
        })
}

fn plan_carries_secret_material(plan: &SignerCommandPlan) -> bool {
    let joined = std::iter::once(plan.binary.as_str())
        .chain(plan.arguments.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    command_carries_secret_material(&joined)
}

pub(in crate::private_network) fn parse_signer_command_plan(
    command: &str,
) -> Result<SignerCommandPlan> {
    let command = validate_signer_command(command)?;
    let tokens = split_signer_command_tokens(&command)?;
    let Some((binary, arguments)) = tokens.split_first() else {
        anyhow::bail!("signer sidecar command plan is empty");
    };
    let plan = SignerCommandPlan {
        execution_policy: "argv-no-shell".to_string(),
        binary: binary.clone(),
        arguments: arguments.to_vec(),
    };
    validate_signer_command_plan(&plan)?;
    Ok(plan)
}

fn split_signer_command_tokens(command: &str) -> Result<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote = None;

    for character in command.chars() {
        if let Some(quote_character) = quote {
            if character == quote_character {
                quote = None;
            } else {
                current.push(character);
            }
            continue;
        }

        match character {
            '\'' | '"' => {
                quote = Some(character);
                in_token = true;
            }
            character if character.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            _ => {
                current.push(character);
                in_token = true;
            }
        }
    }

    if let Some(quote_character) = quote {
        anyhow::bail!("signer sidecar command has an unclosed {quote_character} quote");
    }
    if in_token {
        tokens.push(current);
    }
    if tokens.is_empty() {
        anyhow::bail!("signer sidecar command plan is empty");
    }
    Ok(tokens)
}

pub(in crate::private_network) fn validate_signer_command_plan(
    plan: &SignerCommandPlan,
) -> Result<()> {
    if plan.execution_policy != "argv-no-shell" {
        anyhow::bail!("signer sidecar command plan must use argv-no-shell execution policy");
    }
    validate_signer_command_token(&plan.binary, "binary")?;
    for (index, argument) in plan.arguments.iter().enumerate() {
        validate_signer_command_token(argument, &format!("argument {}", index + 1))?;
    }
    // A plan read back from a manifest on disk was never checked as a whole
    // command, and the sidecar report prints its arguments verbatim.
    if plan_carries_secret_material(plan) {
        anyhow::bail!(
            "signer sidecar command plan must not carry a password, token or other secret"
        );
    }
    Ok(())
}

fn validate_signer_command_token(value: &str, label: &str) -> Result<()> {
    if value.is_empty() {
        anyhow::bail!("signer sidecar command plan {label} is empty");
    }
    if value.len() > 4096 {
        anyhow::bail!("signer sidecar command plan {label} is too long");
    }
    if value.chars().any(|character| character.is_control()) {
        anyhow::bail!("signer sidecar command plan {label} contains control characters");
    }
    Ok(())
}

pub(in crate::private_network) fn signer_command_plan_matches_command(
    plan: &SignerCommandPlan,
    command: &str,
) -> bool {
    parse_signer_command_plan(command).is_ok_and(|parsed| parsed == *plan)
}
