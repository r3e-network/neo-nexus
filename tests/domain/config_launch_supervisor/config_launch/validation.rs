use crate::*;

#[test]
fn old_neo_go_is_refused_before_public_launch_without_dropping_forks() {
    let repo = create_repo();
    create_node(&repo, "legacy", NodeType::NeoGo);
    let mut node = repo.list_nodes().unwrap().remove(0);
    for network in [Network::Mainnet, Network::Testnet] {
        node.network = network;
        node.runtime_version = "v0.122.0".into();
        let config = ConfigGenerator::render_for_node(&node, &[]).unwrap();
        assert!(config.text.contains("Huyao"));
        assert!(ConfigValidator::validate_rendered(&node, &config).is_success());
        for legacy in ["0.116.0", "0.117", "v0.117.0", "0.117.0+pkg"] {
            node.runtime_version = legacy.into();
            let error = ConfigGenerator::render_for_node(&node, &[]).err().unwrap();
            assert!(error.to_string().contains("Huyao"));
            assert!(!ConfigValidator::validate_rendered(&node, &config).is_success());
        }
    }
    node.network = Network::Private;
    node.runtime_version = "v0.117.0".into();
    let config = ConfigGenerator::render_for_node(&node, &[]).unwrap();
    assert!(!config.text.contains("Hardforks"));
}

#[test]
fn public_forks_and_committee_order_are_part_of_chain_identity() {
    for ty in [NodeType::NeoGo, NodeType::NeoCli] {
        let repo = create_repo();
        create_node(&repo, "fork-check", ty);
        let mut node = repo.list_nodes().unwrap().remove(0);
        for (network, huyao, gorgon) in [
            (Network::Mainnet, 15_990_000, 12_020_000),
            (Network::Testnet, 21_560_000, 17_960_000),
        ] {
            node.network = network;
            let config = ConfigGenerator::render_for_node(&node, &[]).unwrap();
            let mut value: serde_json::Value = serde_yaml::from_str(&config.text).unwrap();
            let prefix = if ty == NodeType::NeoCli { "HF_" } else { "" };
            let forks = &value["ProtocolConfiguration"]["Hardforks"];
            assert_eq!(forks[format!("{prefix}Huyao")], huyao);
            assert_eq!(forks[format!("{prefix}Gorgon")], gorgon);
            assert_eq!(forks.as_object().unwrap().len(), 8);
            if ty == NodeType::NeoGo {
                assert_eq!(value["ProtocolConfiguration"]["VerifyTransactions"], false);
                assert_eq!(
                    value["ApplicationConfiguration"]["SkipBlockVerification"],
                    false
                );
                let unsafe_config = config.text.replace(
                    "SkipBlockVerification: false",
                    "SkipBlockVerification: true",
                );
                assert!(
                    !ConfigValidator::validate_text(&node, config.format, &unsafe_config)
                        .is_success()
                );
            }
            assert!(ConfigValidator::validate_rendered(&node, &config).is_success());
            let tampered = config.text.replace(&huyao.to_string(), "0");
            assert!(!ConfigValidator::validate_text(&node, config.format, &tampered).is_success());
            value["ProtocolConfiguration"]["StandbyCommittee"]
                .as_array_mut()
                .unwrap()
                .swap(0, 1);
            let report = ConfigValidator::validate_text(&node, config.format, &value.to_string());
            assert!(report.checks.iter().any(|c| c.title == "Committee identity"
                && c.severity == ConfigValidationSeverity::Critical));
        }
        node.network = Network::Private;
        let config = ConfigGenerator::render_for_node(&node, &[]).unwrap();
        assert!(!config.text.contains("Hardforks"));
        if ty == NodeType::NeoGo {
            assert!(config.text.contains("VerifyTransactions: true"));
        }
    }
}

#[test]
fn neo_rs_native_configuration_is_scoped_to_the_duty_and_public_identity() {
    let repo = create_repo();
    create_node(&repo, "isolated", NodeType::NeoRs);
    let mut node = repo.list_nodes().unwrap().remove(0);
    node.rpc_port = 0;
    node.ws_port = None;
    node.runtime_version = "0.24.0".into();
    for role in [NodeRole::StateValidator, NodeRole::Consensus] {
        let mut context = GenerationContext::for_role(role);
        context.neo_rs_identity = Some((
            format!("02{}", "01".repeat(32)),
            format!("0x{}", "35".repeat(20)),
        ));
        let rendered =
            ConfigGenerator::render_for_node_with_context(&node, &[], None, &context).unwrap();
        let valid = |s: &str| {
            ConfigValidator::validate_text_with_context(&node, rendered.format, s, None, &context)
                .is_success()
        };
        let text = rendered.text;
        assert!(valid(&text));
        assert!(!text.contains("password"));
        assert!(!valid(&format!(
            "{text}\n[unlock_wallet]\npath='other.json'\n"
        )));
        assert!(!valid(&format!("{text}\n[dbft]\nenabled=true\n")));
        if role == NodeRole::StateValidator {
            assert!(text.contains("auto_verify = true"));
            assert!(!valid(&text.replace("state_root", "oracle_response")));
            assert!(!valid(&text.replace(&"35".repeat(20), &"45".repeat(20))));
            assert!(!valid(
                &text.replace("auto_verify = true", "auto_verify = false")
            ));
        } else {
            assert!(!text.contains("signer_service"));
            assert!(text.contains("auto_start = true"));
            assert!(!valid(
                &text.replace("auto_verify = false", "auto_verify = true")
            ));
        }
    }
}

#[test]
fn neo_rs_strict_schema_rejects_obsolete_sections_and_verifies_duties() {
    let repo = create_repo();
    create_node(&repo, "strict", NodeType::NeoRs);
    let node = repo.list_nodes().unwrap().remove(0);
    for role in [
        NodeRole::Observer,
        NodeRole::Indexer,
        NodeRole::State,
        NodeRole::Auditor,
    ] {
        let context = GenerationContext::for_role(role);
        let rendered =
            ConfigGenerator::render_for_node_with_context(&node, &[], None, &context).unwrap();
        let valid = |text: &str| {
            ConfigValidator::validate_text_with_context(
                &node,
                rendered.format,
                text,
                None,
                &context,
            )
            .is_success()
        };
        assert!(valid(&rendered.text));
        let config: toml::Value = toml::from_str(&rendered.text).unwrap();
        assert!(config.get("indexer").is_none());
        assert!(config["p2p"].get("bind_address").is_none());
        for section in ["tokens_tracker", "application_logs"] {
            assert_eq!(
                config[section]["enabled"].as_bool(),
                Some(
                    role == NodeRole::Indexer
                        || (role == NodeRole::Auditor && section == "application_logs")
                )
            );
        }
        assert_eq!(
            config["state_service"]["enabled"].as_bool(),
            Some(matches!(role, NodeRole::State | NodeRole::Auditor))
        );
        if role == NodeRole::Auditor {
            assert_eq!(
                config["state_service"]["auto_verify"].as_bool(),
                Some(false)
            );
            assert_eq!(config["consensus"]["enabled"].as_bool(), Some(false));
            assert!(config.get("signer_service").is_none());
            for section in ["state_service", "application_logs", "tokens_tracker"] {
                let mut changed = config.clone();
                changed[section]["enabled"] = toml::Value::Boolean(section == "tokens_tracker");
                assert!(!valid(&toml::to_string(&changed).unwrap()));
            }
        }
        for (section, bad_key) in [
            ("p2p", "bind_address = '0.0.0.0'"),
            ("state_service", "track_during_catchup = false"),
            ("tokens_tracker", "exception_policy = 'StopPlugin'"),
            ("application_logs", "exception_policy = 'Ignore'"),
        ] {
            assert!(!valid(&rendered.text.replace(
                &format!("[{section}]"),
                &format!("[{section}]\n{bad_key}")
            )));
        }
        assert!(!valid(&format!(
            "{}\n[indexer]\nenabled = false\n",
            rendered.text
        )));
    }
}

#[test]
fn config_validator_rejects_tampered_neo_rs_toml() {
    let repo = create_repo();
    let node_id = create_node(&repo, "neo-rs", NodeType::NeoRs);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let rendered = ConfigGenerator::render_for_node(&node, &[]).unwrap();
    let tampered = rendered
        .text
        .replace("backend = \"rocksdb\"", "backend = \"leveldb\"")
        .replace("port = 10332", "port = 19999");

    let report = ConfigValidator::validate_text(&node, ConfigFormat::Toml, &tampered);

    assert!(!report.is_success());
    assert_eq!(report.status_label(), "invalid");
    assert!(report
        .checks
        .iter()
        .any(|check| check.title == "Storage backend"
            && check.severity == ConfigValidationSeverity::Critical));
    assert!(report
        .checks
        .iter()
        .any(|check| check.title == "RPC port"
            && check.severity == ConfigValidationSeverity::Critical));
}

#[test]
fn config_validator_rejects_tampered_neo_rs_p2p_operational_limits() {
    let repo = create_repo();
    let node_id = create_node(&repo, "neo-rs", NodeType::NeoRs);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let rendered = ConfigGenerator::render_for_node(&node, &[]).unwrap();
    let tampered = rendered
        .text
        .replace("max_connections = 40", "max_connections = 1")
        .replace("enable_compression = true", "enable_compression = false")
        .replace(
            "broadcast_history_limit = 50000",
            "broadcast_history_limit = 1",
        );

    let report = ConfigValidator::validate_text(&node, ConfigFormat::Toml, &tampered);

    assert!(!report.is_success());
    assert_eq!(report.status_label(), "invalid");
    for title in [
        "P2P max connections",
        "P2P compression",
        "P2P broadcast history",
    ] {
        assert!(
            report.checks.iter().any(|check| check.title == title
                && check.severity == ConfigValidationSeverity::Critical),
            "expected critical finding for {title}"
        );
    }
}

/// Tampering with a generated config must be caught.
///
/// This used to edit a committee key inside `[consensus] validators`. neo-rs
/// has no such field — the list was written and silently discarded — so the
/// check now targets the network magic, which the node genuinely reads and
/// which decides the chain it joins.
#[test]
fn config_validator_rejects_a_tampered_neo_rs_network_magic() {
    let first_key = committee_public_key("02", 'a');
    let second_key = committee_public_key("03", 'b');
    let profile = RuntimeConfigProfile {
        network_magic: 1_230_405,
        seed_nodes: vec!["127.0.0.1:30333".to_string()],
        validators_count: 2,
        committee_public_keys: vec![first_key.clone(), second_key],
        consensus_enabled: true,
    };
    let temp_dir = tempfile::tempdir().unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let neo_rs = repo
        .create_node(NewNode {
            name: "private rs".to_string(),
            node_type: NodeType::NeoRs,
            network: Network::Private,
            binary_path: PathBuf::from("/usr/local/bin/neo-node"),
            args: Vec::new(),
            runtime_version: "v0.8.0".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 30352,
            p2p_port: 30353,
            ws_port: None,
        })
        .unwrap();
    let rendered =
        ConfigGenerator::render_for_node_with_profile(&neo_rs, &[], Some(&profile)).unwrap();
    let tampered = rendered.text.replace("1230405", "1230406");
    assert_ne!(tampered, rendered.text, "the magic should have been edited");

    let report = ConfigValidator::validate_text_with_profile(
        &neo_rs,
        ConfigFormat::Toml,
        &tampered,
        Some(&profile),
    );

    assert!(!report.is_success());
    assert_eq!(report.status_label(), "invalid");
    assert!(report.checks.iter().any(|check| {
        check.title == "Network magic" && check.severity == ConfigValidationSeverity::Critical
    }));
}
