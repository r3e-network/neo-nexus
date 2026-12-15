use super::*;

pub(in crate::cli) fn action_from_args_vec(args: &[String]) -> Result<CliAction> {
    let Some(first) = args.get(1) else {
        anyhow::bail!("missing NeoNexus CLI option. Run neo-nexus --help for usage");
    };

    match first.as_str() {
        "-V" | "--version" => {
            require_arg_count(args, 2, "--version")?;
            Ok(CliAction::Print(version_text()))
        }
        "-h" | "--help" => {
            require_arg_count(args, 2, "--help")?;
            Ok(CliAction::Print(help_text()))
        }
        "--self-check" => {
            require_arg_count(args, 2, "--self-check")?;
            Ok(CliAction::Print(self_check_text()?))
        }
        "--completions" => completions_action(args),
        "--runtime-smoke" => runtime_smoke_action(args),
        "--runtime-smoke-json" => runtime_smoke_json_action(args),
        "--designation" => designation_action(args),
        "--designation-json" => designation_json_action(args),
        "--governance" => Ok(CliAction::Print(governance_text(args)?)),
        "--governance-json" => governance_json_action(args),
        "--rpc-health" => rpc_health_action(args),
        "--rpc-health-json" => rpc_health_json_action(args),
        "--peer-health" => peer_health_action(args),
        "--peer-health-json" => peer_health_json_action(args),
        "--mempool-status" => mempool_status_action(args),
        "--mempool-status-json" => mempool_status_json_action(args),
        "--workspace-readiness" => workspace_readiness_action(args),
        "--workspace-readiness-json" => workspace_readiness_json_action(args),
        "--workspace-metrics" => workspace_metrics_action(args),
        "--workspace-metrics-json" => workspace_metrics_json_action(args),
        "--workspace-metrics-prometheus" => workspace_metrics_prometheus_action(args),
        "--workspace-integrity" => workspace_integrity_action(args),
        "--workspace-integrity-json" => workspace_integrity_json_action(args),
        "--source-purity" => source_purity_action(args),
        "--source-purity-json" => source_purity_json_action(args),
        "--source-quality" => source_quality_action(args),
        "--source-quality-json" => source_quality_json_action(args),
        "--ci-policy" => ci_policy_action(args),
        "--ci-policy-json" => ci_policy_json_action(args),
        "--alert-preview" => Ok(CliAction::Print(alert_preview_text(args)?)),
        "--alert-preview-json" => alert_preview_json_action(args),
        "--export-readiness-report" => workspace_readiness_report_action(args),
        "--export-support-bundle" => Ok(CliAction::Print(export_support_bundle_text(args)?)),
        "--export-support-bundle-json" => {
            Ok(CliAction::Print(export_support_bundle_json_text(args)?))
        }
        "--export-event-journal" => Ok(CliAction::Print(export_event_journal_text(args)?)),
        "--export-node-configs" => Ok(CliAction::Print(export_node_configs_text(args)?)),
        "--export-node-configs-json" => Ok(CliAction::Print(export_node_configs_json_text(args)?)),
        "--generate-node-config" => generate_node_config_action(args),
        "--generate-node-config-json" => generate_node_config_json_action(args),
        "--validate-node-config" => validate_node_config_action(args),
        "--validate-node-config-json" => validate_node_config_json_action(args),
        "--check-config-drift" => check_config_drift_action(args),
        "--check-config-drift-json" => check_config_drift_json_action(args),
        "--reconcile-node-config" => reconcile_node_config_action(args),
        "--reconcile-node-config-json" => reconcile_node_config_json_action(args),
        "--export-backup" => Ok(CliAction::Print(export_backup_text(args)?)),
        "--export-backup-json" => Ok(CliAction::Print(export_backup_json_text(args)?)),
        "--import-backup" => Ok(CliAction::Print(import_backup_text(args)?)),
        "--import-backup-json" => Ok(CliAction::Print(import_backup_json_text(args)?)),
        "--validate-backup" => Ok(CliAction::Print(validate_backup_text(args)?)),
        "--validate-backup-json" => Ok(CliAction::Print(validate_backup_json_text(args)?)),
        "--validate-wallet" => validate_wallet_action(args),
        "--validate-wallet-json" => validate_wallet_json_action(args),
        "--import-wallet-profile" => import_wallet_profile_action(args),
        "--validate-launch-pack" => validate_launch_pack_action(args),
        "--launch-pack-sidecars" => launch_pack_sidecars_action(args),
        "--launch-pack-sidecars-json" => launch_pack_sidecars_json_action(args),
        "--package-release" => Ok(CliAction::Print(package_release_text(args)?)),
        "--verify-release-package" => verify_release_package_action(args),
        "--verify-release-package-json" => verify_release_package_json_action(args),
        "--verify-release-package-integrity" => verify_release_package_integrity_action(args),
        "--verify-release-package-integrity-json" => {
            verify_release_package_integrity_json_action(args)
        }
        "--node-start" => node_start_action(args),
        "--node-stop" => node_stop_action(args),
        "--node-restart" => node_restart_action(args),
        "--node-version-json" => node_control::version_action(args),
        "--node-rebind-runtime" => node_rebind_runtime_action(args),
        "--fleet-health" => fleet_health_action(args),
        "--fleet-health-json" => fleet_health_json_action(args),
        "--node-health" => node_health_action(args),
        "--node-health-json" => node_health_json_action(args),
        "--node-list" => node_list_action(args),
        "--node-list-json" => node_list_json_action(args),
        "--node-status" => node_status_action(args),
        "--node-status-json" => node_status_json_action(args),
        "--node-logs" => node_logs_action(args),
        "--node-rpc-json" | "--routed-rpc-json" | "--route-query-json" => {
            node_rpc_json_action(args)
        }
        "--switch-read-route-json"
        | "--route-incidents-json"
        | "--route-balance-json"
        | "--route-governance-json"
        | "--route-receipt-json"
        | "--guard-read-route-json"
        | "--create-guarded-route-json"
        | "--plan-route-handoff-json"
        | "--handoff-read-route-json"
        | "--unguard-read-route-json"
        | "--recover-read-route-json"
        | "--read-routes-json"
        | "--remove-read-route-json" => node_control::read_route_action(args),
        "--compare-nodes-json" => node_control::compare_nodes_action(args),
        "--inspection-source-json"
        | "--node-identity-json"
        | "--identity-watch-json"
        | "--check-identity-json" => node_control::identity_action(args),
        "--plan-verified-replica-json" | "--create-verified-replica-json" => {
            node_control::replica_action(args)
        }
        "--replica-report-json" => node_control::replica_action(args),
        "--cache-blocks-json"
        | "--block-cache-json"
        | "--block-cache-review-json"
        | "--run-cache-review-json"
        | "--block-cache-backfill-json"
        | "--block-cache-witness-json"
        | "--block-cache-policy-json"
        | "--verify-block-cache-json"
        | "--replay-blocks-json" => {
            node_control::block_cache_action(args).map_err(|e| anyhow::anyhow!("{e:#}"))
        }
        "--consensus-overview-json" | "--consensus-witnesses-json" | "--consensus-monitor-json" => {
            node_control::consensus_action(args)
        }
        "--trace-execution-json" | "--audit-blocks-json" | "--run-audit-json" => {
            node_control::audit_blocks_action(args)
        }
        "--chain-disputes-json" | "--audit-progress-json" => {
            node_control::chain_disputes_action(args)
        }
        "--node-tx-preview-json"
        | "--node-tx-check-json"
        | "--node-tx-sign-json"
        | "--node-tx-submit-json" => node_transaction_action(args),
        "--node-logs-diagnose" => node_logs_diagnose_action(args),
        "--node-logs-diagnose-json" => node_logs_diagnose_json_action(args),
        "--node-hold-restarts" => node_hold_restarts_action(args),
        "--node-release-restarts" => node_release_restarts_action(args),
        "--plan-ports" => plan_ports_action(args),
        "--plan-ports-json" => plan_ports_json_action(args),
        "--list-api-tokens" => list_api_tokens_action(args),
        "--list-api-tokens-json" => list_api_tokens_json_action(args),
        "--create-api-token" => create_api_token_action(args),
        "--rotate-api-token" => rotate_api_token_action(args),
        "--revoke-api-token" => revoke_api_token_action(args),
        option => match suggest::suggest_option(option) {
            Some(suggestion) => {
                anyhow::bail!("unsupported NeoNexus option: {option}; did you mean {suggestion}?")
            }
            None => anyhow::bail!("unsupported NeoNexus option: {option}"),
        },
    }
}
