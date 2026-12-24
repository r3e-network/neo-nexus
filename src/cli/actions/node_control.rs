//! Node lifecycle from the command line: start, restart, stop.
//!
//! Every one runs the same core pipeline the workbench runs, so a scripted
//! node and an operator-driven node behave identically. Reporting lives in
//! `report`, and workspace lookup in `workspace`.

mod chain_health;
mod ops;
mod report;
mod transactions;
mod workspace;
pub(in crate::cli::actions) use transactions::{node_rpc_json_action, node_transaction_action};

pub(in crate::cli::actions) use chain_health::{
    fleet_health_action, fleet_health_json_action, node_health_action, node_health_json_action,
};
pub(in crate::cli::actions) use ops::{
    node_hold_restarts_action, node_logs_action, node_logs_diagnose_action,
    node_logs_diagnose_json_action, node_release_restarts_action, plan_ports_action,
    plan_ports_json_action,
};
pub(in crate::cli::actions) use report::{
    node_list_action, node_list_json_action, node_status_action, node_status_json_action,
};
use workspace::{node_by_name, open_workspace, workspace_child_dir};

use super::*;

pub(super) fn read_route_action(args: &[String]) -> Result<CliAction> {
    let option = args[1].as_str();
    let count = match option {
        "--read-routes-json" => 3,
        "--route-incidents-json" => 4,
        "--route-governance-json" => 4,
        "--route-balance-json" if args.len() == 4 => 4,
        "--route-balance-json" | "--route-receipt-json" => 5,
        "--remove-read-route-json" | "--unguard-read-route-json" => 5,
        "--guard-read-route-json" | "--create-guarded-route-json" if args.len() == 7 => 7,
        "--recover-read-route-json" => 7,
        _ => 6,
    };
    require_arg_count(args, count, option)?;
    let repo = open_workspace(&args[2])?;
    if matches!(
        option,
        "--route-balance-json" | "--route-governance-json" | "--route-receipt-json"
    ) {
        use crate::core::chain_comparison::{protected_view, RouteView};
        let view = match option {
            "--route-balance-json" => RouteView::Balance(args.get(4).map_or("", String::as_str)),
            "--route-governance-json" => RouteView::Governance,
            _ => RouteView::Receipt {
                hash: &args[4],
                expected: None,
            },
        };
        return Ok(CliAction::Print(serde_json::to_string_pretty(
            &protected_view(&repo, &args[3], view)?,
        )?));
    }
    if option == "--read-routes-json" {
        return Ok(CliAction::Print(serde_json::to_string_pretty(
            &repo.read_routes()?,
        )?));
    }
    if option == "--remove-read-route-json" {
        repo.remove_route(&args[3], &args[4])?;
        return Ok(CliAction::Print(
            serde_json::json!({"removed":args[3]}).to_string(),
        ));
    }
    if option == "--route-incidents-json" {
        return Ok(CliAction::Print(serde_json::to_string_pretty(
            &repo.route_incidents(&args[3])?,
        )?));
    }
    let current = node_by_name(&repo, &args[4])?;
    if matches!(
        option,
        "--create-guarded-route-json" | "--handoff-read-route-json" | "--plan-route-handoff-json"
    ) {
        use crate::core::chain_comparison::ProtectedPlan;
        let other = node_by_name(&repo, &args[5])?;
        let plan = if option == "--create-guarded-route-json" {
            let standby = args.get(6).map(|id| node_by_name(&repo, id)).transpose()?;
            ProtectedPlan::create(&repo, &args[3], &current, &other, standby.as_ref())?
        } else {
            ProtectedPlan::handoff(&repo, &args[3], &current, &other)?
        };
        let report = if option == "--plan-route-handoff-json" {
            plan.preview()
        } else {
            serde_json::to_value(plan.apply(&repo)?)?
        };
        return Ok(CliAction::Print(serde_json::to_string_pretty(&report)?));
    }
    if matches!(
        option,
        "--guard-read-route-json" | "--unguard-read-route-json"
    ) {
        let prior = repo.read_route(&args[3])?.context("Unknown read route")?;
        let witness = args.get(5).map(|id| node_by_name(&repo, id)).transpose()?;
        let standby = args.get(6).map(|id| node_by_name(&repo, id)).transpose()?;
        crate::core::chain_comparison::configure_guard(
            &repo,
            &prior,
            &current,
            witness.as_ref().map(|w| (w, standby.as_ref())),
        )?;
        return Ok(CliAction::Print(serde_json::to_string_pretty(
            &repo.read_route(&args[3])?,
        )?));
    }
    let other = node_by_name(&repo, &args[5])?;
    let route = if option == "--recover-read-route-json" {
        let target = node_by_name(&repo, &args[6])?;
        crate::core::chain_comparison::recover_route(&repo, &args[3], &current, &other, &target)?
    } else {
        crate::core::chain_comparison::switch_route(&repo, &args[3], &current, &other)?
    };
    Ok(CliAction::Print(serde_json::to_string_pretty(&route)?))
}

pub(super) fn identity_action(args: &[String]) -> Result<CliAction> {
    use crate::{core::identity, signing::SignerRegistry};
    if args[1] == "--inspection-source-json" {
        use crate::core::inspection;
        let selection=match args.get(4..){
            Some([])=>None,
            Some([verb,name]) if matches!(verb.as_str(),"set"|"witness")=>Some((Some(name.as_str()),verb=="witness")),
            Some([verb]) if matches!(verb.as_str(),"clear"|"clear-witness")=>Some((None,verb=="clear-witness")),
            _=>anyhow::bail!("usage: neo-nexus --inspection-source-json <neonexus.db> <node> [set <other-node> | clear | witness <node> | clear-witness]"),
        };
        let repo = open_workspace(&args[2])?;
        let node = node_by_name(&repo, &args[3])?;
        if let Some((next, witness)) = selection {
            inspection::Change::select(&repo, &node, next, witness)?.apply(&repo, &node)?;
        }
        let view = inspection::overview(&repo, &node)?;
        return Ok(CliAction::Print(serde_json::to_string_pretty(&view)?));
    }
    let watch = args[1] == "--identity-watch-json";
    anyhow::ensure!(
        args.len() == 4
            || watch
                && matches!(
                    (args.get(4).map(String::as_str), args.len()),
                    (Some("add"), 7) | (Some("remove"), 6)
                ),
        "usage: neo-nexus {} <neonexus.db> <node> {}",
        args[1],
        if watch {
            "[add <duty> <public-key> | remove <id>]"
        } else {
            ""
        }
    );
    let repo = open_workspace(&args[2])?;
    let node = node_by_name(&repo, &args[3])?;
    let result = if watch {
        if let Some(action) = args.get(4) {
            identity::Change::prepare(&repo, &node, action == "add", &args[5..].join(" "))?
                .apply(&repo, &node)?;
        }
        identity::status(&repo, &node)?
    } else {
        let registry = if repo.load_node_signer_key(&node.id)?.is_some() {
            SignerRegistry::from_process_environment()?
        } else {
            SignerRegistry::empty()
        };
        if args[1] == "--check-identity-json" {
            let (report, changed) = identity::run(&repo, &registry, &node, true)?;
            return Ok(CliAction::PrintWithExitCode {
                exit_code: i32::from(report.needs_attention()),
                text: serde_json::to_string_pretty(
                    &serde_json::json!({"changed":changed,"summary":report.summary(),"assessment":report.incident(),"report":report.report()}),
                )?,
            });
        }
        identity::inspect(&repo, &registry, &node)?
    };
    Ok(CliAction::Print(serde_json::to_string_pretty(&result)?))
}

pub(super) fn version_action(args: &[String]) -> Result<CliAction> {
    use crate::core::runtime_change::{history, Plan};
    if let Some([verb]) = args.get(4..) {
        if verb == "review" {
            let repo = open_workspace(&args[2])?;
            let node = node_by_name(&repo, &args[3])?;
            return Ok(CliAction::Print(serde_json::to_string_pretty(
                &crate::core::chain_comparison::upgrade::report(&repo, &node, false)?,
            )?));
        }
        if verb == "abandon-review" {
            let repo = open_workspace(&args[2])?;
            let node = node_by_name(&repo, &args[3])?;
            crate::core::chain_comparison::upgrade::Abandonment::prepare(&repo, &node)?
                .apply(&repo)?;
            return Ok(CliAction::Print(serde_json::to_string_pretty(
                &crate::core::chain_comparison::upgrade::report(&repo, &node, false)?,
            )?));
        }
        if matches!(verb.as_str(), "pin" | "unpin") {
            let repo = open_workspace(&args[2])?;
            let node = node_by_name(&repo, &args[3])?;
            let plan =
                crate::core::runtime_change::PinChange::prepare(&repo, &node, verb == "pin")?;
            return Ok(CliAction::Print(serde_json::to_string_pretty(
                &plan.apply(&repo)?,
            )?));
        }
    }
    let selected=match args.get(4..){
        Some([])=>None,
        Some([verb]) if matches!(verb.as_str(),"plan-rollback"|"rollback")=>Some((verb=="rollback",None)),
        Some([verb,id]) if matches!(verb.as_str(),"plan"|"apply")=>Some((verb=="apply",Some(id.as_str()))),
        _=>anyhow::bail!("usage: neo-nexus --node-version-json <neonexus.db> <node> [plan <package> | apply <package> | plan-rollback | rollback | pin | unpin | review | abandon-review]"),
    };
    let repo = open_workspace(&args[2])?;
    let node = node_by_name(&repo, &args[3])?;
    let result = if let Some((apply, id)) = selected {
        let plan = Plan::prepare(&repo, &node, id)?;
        if apply {
            plan.apply(&repo)?
        } else {
            plan.preview()?
        }
    } else {
        history(&repo, &node, false)?
    };
    Ok(CliAction::Print(serde_json::to_string_pretty(&result)?))
}

pub(super) fn replica_action(args: &[String]) -> Result<CliAction> {
    if args[1] == "--replica-report-json" {
        require_arg_count(args, 4, &args[1])?;
        let repo = open_workspace(&args[2])?;
        let node = node_by_name(&repo, &args[3])?;
        let result = crate::core::block_cache::replica::report(&repo, &node)?;
        return Ok(CliAction::PrintWithExitCode {
            exit_code: i32::from(result["cache_matches"] == false),
            text: serde_json::to_string_pretty(&result)?,
        });
    }
    anyhow::ensure!(
        (6..=7).contains(&args.len()),
        "usage: neo-nexus {} <neonexus.db> <source> <name> <package-id> [height]",
        args[1]
    );
    let repo = open_workspace(&args[2])?;
    let source = node_by_name(&repo, &args[3])?;
    let plan = crate::core::block_cache::replica::Replica::prepare(
        &repo,
        &source,
        &args[4],
        &args[5],
        args.get(6).map(|s| s.parse()).transpose()?,
    )?;
    let value = if args[1] == "--plan-verified-replica-json" {
        plan.preview()
    } else {
        plan.execute(&repo)?
    };
    Ok(CliAction::Print(serde_json::to_string_pretty(&value)?))
}

pub(super) fn block_cache_action(args: &[String]) -> Result<CliAction> {
    use crate::core::block_cache;
    if args[1] == "--block-cache-backfill-json" {
        use block_cache::backfill::{self, Action};
        let selection=match args.get(4..) {
            Some([])=>None,
            Some([verb]) if verb=="stop"=>Some((Action::Stop,None)),
            Some([verb,rest @ ..]) if rest.len()<=1 && matches!(verb.as_str(),"run"|"start")=>
                Some((if verb=="run"{Action::Run}else{Action::Start},rest.first().map(|v|v.parse::<u32>()).transpose()?)),
            _=>anyhow::bail!("usage: neo-nexus --block-cache-backfill-json <neonexus.db> <node> [run [height] | start [height] | stop]"),
        };
        let repo = open_workspace(&args[2])?;
        let node = node_by_name(&repo, &args[3])?;
        let value = if let Some((action, limit)) = selection {
            backfill::Plan::prepare(&repo, &node, action, limit)?.apply(&repo, &node)?
        } else {
            backfill::overview(&repo, &node)?
        };
        return Ok(CliAction::Print(serde_json::to_string_pretty(&value)?));
    }
    if args[1] == "--block-cache-witness-json" {
        let selection=match args.get(4..) {
            Some([])=>None,
            Some([verb,selector]) if verb=="set"=>Some(Some(selector.as_str())),
            Some([verb]) if verb=="clear"=>Some(None),
            _=>anyhow::bail!("usage: neo-nexus --block-cache-witness-json <neonexus.db> <node> [set <other-node> | clear]"),
        };
        let repo = open_workspace(&args[2])?;
        let node = node_by_name(&repo, &args[3])?;
        if let Some(choice) = selection {
            block_cache::admission::Change::prepare(&repo, &node, choice)?.apply(&repo, &node)?;
        }
        return Ok(CliAction::Print(serde_json::to_string_pretty(
            &block_cache::admission::overview(&repo, &node)?,
        )?));
    }
    anyhow::ensure!(
        args.len() == 4
            || (args.len() == 5
                && !matches!(
                    args[1].as_str(),
                    "--block-cache-json" | "--block-cache-review-json" | "--run-cache-review-json"
                )),
        "usage: neo-nexus {} <neonexus.db> <node> [number]",
        args[1]
    );
    let repo = open_workspace(&args[2])?;
    let node = node_by_name(&repo, &args[3])?;
    let number = args.get(4).map(|s| s.parse()).transpose()?;
    let result = match args[1].as_str() {
        "--block-cache-review-json" => {
            serde_json::to_value(block_cache::review::saved(&repo, &node)?)?
        }
        "--run-cache-review-json" => {
            let (report, _) = block_cache::review::run(&repo, &node, true)?;
            let value = block_cache::review::combined(&repo, report.magic, Some(&report))?
                .context("Missing review")?;
            return Ok(CliAction::PrintWithExitCode {
                exit_code: i32::from(value["verified"] != true),
                text: serde_json::to_string_pretty(&value)?,
            });
        }
        "--block-cache-policy-json" => {
            let policy = if let Some(mib) = number {
                block_cache::PolicyChange::prepare(&repo, &node, (mib != 0).then_some(mib))?
                    .apply(&repo, &node)?
            } else {
                block_cache::Follow::current(&repo, &node)?
            };
            serde_json::json!({"policy":policy,"monitor_enabled":repo.load_rpc_health_monitor_policy()?.enabled})
        }
        "--verify-block-cache-json" => {
            let check = block_cache::verify(&repo, &node, number)?;
            return Ok(CliAction::PrintWithExitCode {
                exit_code: i32::from(!check.verified),
                text: serde_json::to_string_pretty(&check)?,
            });
        }
        "--cache-blocks-json" => {
            serde_json::to_value(block_cache::append(&repo, &node, number.unwrap_or(128))?)?
        }
        "--replay-blocks-json" => {
            let plan = block_cache::prepare(&repo, &node, number)?;
            let tip = block_cache::restore(&repo, &plan)?;
            serde_json::json!({"imported":tip,"node":node.id,"requires_live_check":true})
        }
        _ => serde_json::to_value(block_cache::status(&repo, &node)?)?,
    };
    Ok(CliAction::Print(serde_json::to_string_pretty(&result)?))
}

pub(super) fn consensus_action(args: &[String]) -> Result<CliAction> {
    if args[1] == "--consensus-monitor-json" {
        require_arg_count(args, 4, &args[1])?;
        let repo = open_workspace(&args[2])?;
        let node = node_by_name(&repo, &args[3])?;
        let data = crate::core::consensus::monitor::status(&repo, &node, current_unix_time()?)?;
        return Ok(CliAction::Print(serde_json::to_string_pretty(&data)?));
    }
    if args[1] == "--consensus-overview-json" {
        require_arg_count(args, 3, &args[1])?;
        let repo = open_workspace(&args[2])?;
        let reports = crate::core::consensus::quorum::overview(
            &repo,
            &repo.list_nodes()?,
            current_unix_time()?,
        )?;
        return Ok(CliAction::Print(serde_json::to_string_pretty(
            &reports.into_values().collect::<Vec<_>>(),
        )?));
    }
    anyhow::ensure!(
        (4..=6).contains(&args.len()),
        "usage: neo-nexus --consensus-witnesses-json <neonexus.db> <node> [count] [end-height]"
    );
    let repo = open_workspace(&args[2])?;
    let node = node_by_name(&repo, &args[3])?;
    let registry = if node.node_type.family() == crate::core::node::ChainFamily::NeoN3
        && repo.load_node_signer_key(&node.id)?.is_some()
    {
        crate::signing::SignerRegistry::from_process_environment()?
    } else {
        crate::signing::SignerRegistry::empty()
    };
    let count = args.get(4).map(|s| s.parse()).transpose()?.unwrap_or(8);
    let through = args.get(5).map(|s| s.parse()).transpose()?;
    let result = crate::core::consensus::inspect(&node, &repo, &registry, count, through)
        .map_err(|e| anyhow::anyhow!("{e:#}"))?;
    Ok(CliAction::Print(serde_json::to_string_pretty(&result)?))
}

pub(super) fn chain_disputes_action(args: &[String]) -> Result<CliAction> {
    anyhow::ensure!(
        (3..=4).contains(&args.len()),
        "usage: neo-nexus {} <neonexus.db> [node]",
        args[1]
    );
    let repo = open_workspace(&args[2])?;
    let node = args.get(3).map(|v| node_by_name(&repo, v)).transpose()?;
    let selected = node.as_ref().map(|n| n.id.as_str());
    if args[1] == "--audit-progress-json" {
        return Ok(CliAction::Print(serde_json::to_string_pretty(
            &repo.chain_progress(selected)?,
        )?));
    }
    let records = repo.open_chain_disputes(selected)?;
    Ok(CliAction::Print(serde_json::to_string_pretty(&records)?))
}

pub(super) fn audit_blocks_action(args: &[String]) -> Result<CliAction> {
    use crate::core::chain_comparison::{audit, Window};
    if args[1] == "--run-audit-json" {
        anyhow::ensure!(
            args.len() == 5,
            "usage: neo-nexus --run-audit-json <neonexus.db> <left> <right>"
        );
        let repo = open_workspace(&args[2])?;
        let result = crate::core::chain_comparison::run_audit_pass(
            &repo,
            &node_by_name(&repo, &args[3])?,
            &node_by_name(&repo, &args[4])?,
        )?;
        return Ok(CliAction::PrintWithExitCode {
            exit_code: i32::from(!result.verified()),
            text: serde_json::to_string_pretty(&result.json()?)?,
        });
    }
    let trace = args[1] == "--trace-execution-json";
    if trace {
        anyhow::ensure!((6..=7).contains(&args.len()),"usage: neo-nexus --trace-execution-json <neonexus.db> <left> <right> <height> [tx-offset]");
    } else {
        anyhow::ensure!((7..=8).contains(&args.len()),"usage: neo-nexus --audit-blocks-json <neonexus.db> <left> <right> <from> <through> [tx-offset]");
    }
    let repo = open_workspace(&args[2])?;
    let left = node_by_name(&repo, &args[3])?;
    let right = node_by_name(&repo, &args[4])?;
    let from = args[5].parse().context("invalid start height")?;
    let through = if trace {
        from
    } else {
        args[6].parse().context("invalid end height")?
    };
    let offset = args
        .get(if trace { 6 } else { 7 })
        .map(|v| v.parse())
        .transpose()
        .context("invalid transaction offset")?;
    let result = audit(
        &repo.lab_groups()?,
        &repo.list_nodes()?,
        &left,
        &right,
        Window::selection(from, through, offset, trace)?,
        Duration::from_secs(15),
    )?;
    Ok(CliAction::PrintWithExitCode {
        exit_code: i32::from(!result.verified()),
        text: serde_json::to_string_pretty(&result.json()?)?,
    })
}

pub(super) fn compare_nodes_action(args: &[String]) -> Result<CliAction> {
    anyhow::ensure!(
        (5..=6).contains(&args.len()),
        "usage: neo-nexus --compare-nodes-json <neonexus.db> <left> <right> [height]"
    );
    let repo = open_workspace(&args[2])?;
    let left = node_by_name(&repo, &args[3])?;
    let right = node_by_name(&repo, &args[4])?;
    let height = args
        .get(5)
        .map(|h| h.parse::<u64>())
        .transpose()
        .context("height must be an unsigned integer")?;
    let report = crate::core::chain_comparison::compare(
        &repo.lab_groups()?,
        &left,
        &right,
        height,
        Duration::from_secs(15),
    )?;
    Ok(CliAction::PrintWithExitCode {
        exit_code: i32::from(!report.verified()),
        text: serde_json::to_string_pretty(&report)?,
    })
}

use crate::core::lifecycle::{
    execute_node_launch, stop_node_runtime, LaunchAction, ManagedConfig, NodeLaunchOutcome,
    NodeLaunchRequest,
};
use crate::core::node::node_workspace_path;
use crate::core::node_signer::{node_signer_key, resolve_node_signer};
use crate::core::operations::{
    evaluate_launch_readiness, evaluate_restart_readiness, ConfigContextSource, EventKind,
    EventSeverity, NewRuntimeEvent,
};
use crate::core::workspace::ConfigExporter;
use crate::launch::LaunchPlanner;
use crate::supervisor::{log_path_for, PidStop, ProcessSupervisor};

/// `--node-rebind-runtime <db> <node-name> <binary> [runtime-args...]`:
/// replace backup-supplied launch material with a deliberate local choice.
pub(in crate::cli::actions) fn node_rebind_runtime_action(args: &[String]) -> Result<CliAction> {
    if args.len() < 5 {
        anyhow::bail!(
            "--node-rebind-runtime is missing required arguments; run neo-nexus --help for usage"
        );
    }
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;
    let rebound = repository
        .rebind_node_runtime(&node.id, PathBuf::from(&args[4]), args[5..].to_vec())
        .context("failed to bind the trusted local node runtime")?;
    let mut text = format!(
        "{} runtime rebound to {}; backup launch quarantine cleared",
        rebound.name,
        rebound.binary_path.display()
    );
    if let Some(note) = journal_failure_note(
        &repository,
        NewRuntimeEvent {
            node_id: Some(rebound.id.clone()),
            node_name: Some(rebound.name.clone()),
            kind: EventKind::NodeUpdated,
            severity: EventSeverity::Info,
            message: text.clone(),
        },
    ) {
        text.push('\n');
        text.push_str(&note);
    }
    Ok(CliAction::PrintWithExitCode { exit_code: 0, text })
}

/// `--node-start <db> <node-name>`: launch a node through the SAME core pipeline
/// the GUI uses (`execute_node_launch`), so the two modes stay behaviourally
/// identical. Reports readiness blockers before launching and the resulting
/// pid/log path on success.
pub(in crate::cli::actions) fn node_start_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 4, "--node-start")?;
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;

    launch_node(
        &repository,
        &node,
        LaunchAction::Start,
        "started",
        "failed to start",
    )
}

/// `--node-restart <db> <node-name>`: restart a node through the SAME core
/// pipeline the GUI uses (evaluate_restart_readiness -> execute_node_launch with
/// Restart), so CLI restart and operator restart behave identically.
pub(in crate::cli::actions) fn node_restart_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 4, "--node-restart")?;
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;
    if node.binary_path.as_os_str().is_empty() {
        return Ok(CliAction::PrintWithExitCode {
            exit_code: 1,
            text: format!(
                "{} not restarted: no trusted local runtime is bound; run --node-rebind-runtime first",
                node.name
            ),
        });
    }
    if !node.status.is_running() {
        return Ok(CliAction::PrintWithExitCode {
            exit_code: 1,
            text: format!("{} must be running before restart", node.name),
        });
    }

    launch_node(
        &repository,
        &node,
        LaunchAction::Restart,
        "restarted",
        "failed to restart",
    )
}

/// Record an audit entry for a one-shot command, answering the warning to show
/// when it could not be written. The action itself has already happened, so its
/// outcome and exit code stand and the missing entry is named beside them
/// instead of being discarded.
fn journal_failure_note(repository: &Repository, event: NewRuntimeEvent) -> Option<String> {
    match repository.record_event(event) {
        Ok(_) => None,
        Err(error) => {
            log::warn!("node control action was not journalled: {error}");
            Some(format!(
                "warning: the journal entry could not be recorded: {error}"
            ))
        }
    }
}
/// Shared launch/restart pipeline: evaluate readiness, build the plan, and run
/// `execute_node_launch` with the given action. `verb_past`/`fail_verb` tailor
/// the printed message to start vs restart.
fn launch_node(
    repository: &Repository,
    node: &NodeConfig,
    action: LaunchAction,
    verb_past: &str,
    fail_verb: &str,
) -> Result<CliAction> {
    let role = repository
        .load_node_role(&node.id)
        .context("failed to read node role")?;
    let signer_registry = if role.is_some_and(|role| role.requires_signer())
        && repository.lab_profile(&node.id)?.is_none()
        && node_signer_key(repository, node)?.is_some()
    {
        let registry = crate::signing::SignerRegistry::from_process_environment()
            .context("failed to load the signer registry for this node")?;
        resolve_node_signer(repository, &registry, node)?;
        Some(registry)
    } else {
        None
    };
    let plugins = repository
        .list_plugin_states(&node.id)
        .context("failed to read plugin states")?;
    let all_nodes = repository
        .list_nodes()
        .context("failed to read the node inventory")?;
    let work_dir = node_workspace_path(workspace_child_dir(repository, "nodes"), &node.id)?;
    if let Some(blocker) =
        crate::core::node_signer::check_neo_cli_signing_runtime_root(node, role, &work_dir)
    {
        return Ok(CliAction::PrintWithExitCode {
            exit_code: 1,
            text: format!(
                "{} not {verb_past}: readiness blocked — {blocker}",
                node.name
            ),
        });
    }
    let managed_config_path = ConfigExporter::managed_target_path(&work_dir, node);
    let log_path = log_path_for(workspace_child_dir(repository, "logs"), node);

    // Readiness reads the same signer route this launch resolved, so its
    // findings describe the file that is about to be written.
    let contexts = ConfigContextSource::new(repository, signer_registry.as_ref());
    let readiness = match action {
        LaunchAction::Start => evaluate_launch_readiness(
            node,
            &all_nodes,
            &plugins,
            &managed_config_path,
            &work_dir,
            &contexts,
        ),
        LaunchAction::Restart => evaluate_restart_readiness(
            node,
            &all_nodes,
            &plugins,
            &managed_config_path,
            &work_dir,
            &contexts,
        ),
    };
    if let Some(blocker) = readiness.blocking_summary() {
        return Ok(CliAction::PrintWithExitCode {
            exit_code: 1,
            text: format!(
                "{} not {verb_past}: readiness blocked — {blocker}",
                node.name
            ),
        });
    }

    let peers = repository.load_node_peers(&node.id)?;
    let plan = LaunchPlanner::plan_with_peers(node, &managed_config_path, &work_dir, &peers);
    let mut supervisor = ProcessSupervisor::default();
    let outcome = execute_node_launch(
        repository,
        &mut supervisor,
        NodeLaunchRequest {
            signer_registry: signer_registry.as_ref(),
            node,
            plan: &plan,
            log_path,
            action,
            managed_config: plan
                .managed_config_path
                .as_deref()
                .map(|path| ManagedConfig {
                    path,
                    plugins: &plugins,
                }),
        },
    );

    // A one-shot command cannot supervise: `ProcessSupervisor` terminates
    // everything still registered when it drops, which meant this reported the
    // node as started and then killed it on the way out of `main`. Hand the
    // process over instead of quietly dropping it; `--node-stop` reaches it by
    // pid, since no handle survives this process.
    if matches!(outcome, NodeLaunchOutcome::Started { .. }) {
        supervisor.disown_all();
    }

    Ok(match outcome {
        NodeLaunchOutcome::Started { pid, log_path, .. } => {
            let mut text = format!(
                "{} {verb_past} with PID {}; log {}",
                node.name,
                pid,
                log_path.display()
            );
            let kind = match action {
                LaunchAction::Start => EventKind::NodeStarted,
                LaunchAction::Restart => EventKind::NodeRestarted,
            };
            if let Some(warning) = journal_failure_note(
                repository,
                NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind,
                    severity: EventSeverity::Info,
                    message: text.clone(),
                },
            ) {
                text.push('\n');
                text.push_str(&warning);
            }
            CliAction::PrintWithExitCode { exit_code: 0, text }
        }
        NodeLaunchOutcome::Failed { message } => {
            let mut text = format!("{} {fail_verb}: {message}", node.name);
            if let Some(warning) = journal_failure_note(
                repository,
                NewRuntimeEvent {
                    node_id: Some(node.id.clone()),
                    node_name: Some(node.name.clone()),
                    kind: EventKind::NodeStartFailed,
                    severity: EventSeverity::Warning,
                    message: text.clone(),
                },
            ) {
                text.push('\n');
                text.push_str(&warning);
            }
            CliAction::PrintWithExitCode { exit_code: 1, text }
        }
    })
}

/// `--node-stop <db> <node-name>`: stop a node and persist the stopped status.
///
/// A one-shot command cannot hold the handle of a process started by an earlier
/// invocation, or by the workbench, so the recorded pid is the fallback —
/// without it this reported "was not running" while the node kept running.
pub(in crate::cli::actions) fn node_stop_action(args: &[String]) -> Result<CliAction> {
    require_arg_count(args, 4, "--node-stop")?;
    let repository = open_workspace(&args[2])?;
    let node = node_by_name(&repository, &args[3])?;

    let log_path = log_path_for(workspace_child_dir(&repository, "logs"), &node);
    let mut supervisor = ProcessSupervisor::default();
    let outcome = stop_node_runtime(&repository, &mut supervisor, &node, &log_path)?;
    let _ = supervisor;
    let mut text = match &outcome {
        PidStop::Stopped(stop) if stop.forced => {
            format!("{} stopped (forced, pid {})", node.name, stop.pid)
        }
        PidStop::Stopped(stop) => format!("{} stopped (pid {})", node.name, stop.pid),
        PidStop::AlreadyGone => format!("{} was not running", node.name),
        PidStop::PidReused => format!(
            "pid {} belongs to a different process; {} was left alone and its status unchanged",
            node.pid.unwrap_or_default(),
            node.name
        ),
        PidStop::Failed { message, .. } => {
            format!("{} was not stopped: {message}", node.name)
        }
    };
    if let PidStop::Stopped(stop) = &outcome {
        if let Some(warning) = journal_failure_note(
            &repository,
            NewRuntimeEvent {
                node_id: Some(node.id.clone()),
                node_name: Some(node.name.clone()),
                kind: EventKind::NodeStopped,
                severity: stop.event_severity(),
                message: text.clone(),
            },
        ) {
            text.push('\n');
            text.push_str(&warning);
        }
    }
    Ok(CliAction::PrintWithExitCode {
        exit_code: match outcome {
            PidStop::PidReused | PidStop::Failed { .. } => 1,
            _ => 0,
        },
        text,
    })
}
