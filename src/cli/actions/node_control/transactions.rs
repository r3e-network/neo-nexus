use std::io::Read;

use super::super::*;
use super::workspace::{node_by_name, open_workspace};
use crate::core::node_transaction::Plan;

pub(in crate::cli::actions) fn node_transaction_action(args: &[String]) -> Result<CliAction> {
    let submit = args[1] == "--node-tx-submit-json";
    let sign = args[1] == "--node-tx-sign-json";
    let expected_args = if submit {
        7
    } else if sign {
        6
    } else {
        5
    };
    require_arg_count(args, expected_args, &args[1])?;
    let repo = open_workspace(&args[2])?;
    let node = node_by_name(&repo, &args[3])?;
    let key = repo
        .load_node_signer_key(&node.id)?
        .context("bind a transaction signer in Security & Signer first")?;
    let path = Path::new(&args[4]);
    super::super::ensure_existing_file(path, "transaction intent", "transaction intent JSON file")?;
    let mut document = Vec::new();
    fs::File::open(path)?
        .take(8193)
        .read_to_end(&mut document)?;
    anyhow::ensure!(document.len() <= 8192, "transaction intent exceeds 8 KiB");
    let plan = Plan::prepare(node, key, &document)?;
    let report = if submit {
        let registry = crate::signing::SignerRegistry::from_process_environment()?;
        let submission = plan.confirm_and_submit(&repo, &registry, &args[5], args[6].trim())?;
        let mut report = plan.preview();
        report["broadcast"] = serde_json::Value::Bool(true);
        report["submission"] = serde_json::Value::String(submission);
        report
    } else if sign {
        plan.confirm(&args[5])?;
        let registry = crate::signing::SignerRegistry::from_process_environment()?;
        plan.sign(&repo, &registry, &args[5])?
    } else {
        let mut report = plan.preview();
        if args[1] != "--node-tx-preview-json" {
            report["simulation"] = plan.simulate()?;
        }
        report
    };
    Ok(CliAction::Print(serde_json::to_string_pretty(&report)?))
}

pub(in crate::cli::actions) fn node_rpc_json_action(args: &[String]) -> Result<CliAction> {
    if !(5..=6).contains(&args.len()) {
        anyhow::bail!(
            "usage: neo-nexus {} <neonexus.db> <node-or-route> <method> [params-json]",
            args[1]
        );
    }
    let repo = open_workspace(&args[2])?;
    let params = serde_json::from_str(args.get(5).map_or("[]", String::as_str))
        .context("expected a JSON array of public RPC parameters")?;
    if args[1] != "--node-rpc-json" {
        let answer = crate::core::chain_comparison::routed_read(&repo, &args[3], &args[4], params)?;
        return Ok(CliAction::Print(if args[1] == "--route-query-json" {
            serde_json::to_string_pretty(&answer)?
        } else {
            serde_json::to_string_pretty(&answer.result)?
        }));
    }
    let node = node_by_name(&repo, &args[3])?;
    let params_text = args.get(5).map_or("[]", String::as_str);
    let outcome = if node.status.is_running() && node.rpc_port > 0 {
        match crate::core::node_chain::call_read_only_rpc(
            &crate::rpc_health::node_rpc_endpoint(&node),
            node.node_type.family(),
            &args[4],
            params,
            Duration::from_secs(5),
        ) {
            Ok(mut result) => {
                crate::redaction::redact_rpc_result(&mut result);
                serde_json::to_string_pretty(&result).map_err(|error| error.to_string())
            }
            Err(error) => Err(crate::redaction::redact_sensitive_text(error.message())),
        }
    } else {
        Err("start this node and enable RPC before querying it".to_string())
    };
    // The same journal entry the Web console writes, so a headless query leaves
    // the same trace as one run from the page.
    if let Err(error) = repo.record_event(crate::core::node_chain::console_event(
        &node,
        "--node-rpc-json",
        &args[4],
        params_text,
        &outcome,
    )) {
        log::warn!("node RPC console query was not journalled: {error}");
        eprintln!("warning: the journal entry could not be recorded: {error}");
    }
    match outcome {
        Ok(answer) => Ok(CliAction::Print(answer)),
        Err(message) => anyhow::bail!(message),
    }
}
