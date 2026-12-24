use super::{sidecars_for, sidecars_for_with_context};
use crate::{
    catalog::PluginId,
    config::{GenerationContext, ServiceWallet},
    roles::NodeRole,
    types::{Network, NodeConfig, NodeStatus, NodeType, StorageEngine},
};
use std::path::PathBuf;

fn node() -> NodeConfig {
    NodeConfig {
        id: "n1".to_string(),
        name: "oracle-1".to_string(),
        node_type: NodeType::NeoCli,
        network: Network::Testnet,
        binary_path: PathBuf::from("/opt/neo/neo-cli"),
        args: Vec::new(),
        runtime_version: "3.10.1".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 20332,
        p2p_port: 20333,
        ws_port: Some(20334),
        status: NodeStatus::Stopped,
        pid: None,
    }
}

fn text_for(plugin: PluginId) -> String {
    sidecars_for(&node(), &[plugin])
        .into_iter()
        .next()
        .map(|sidecar| sidecar.text)
        .unwrap_or_default()
}

/// neo-cli looks for `Plugins/<Name>/<Name>.json`. A plugin whose file is
/// written as `config.json` — the pre-3.9 layout — is silently left on its
/// compiled-in defaults.
#[test]
fn each_sidecar_lands_at_the_path_its_plugin_reads() {
    let sidecars = sidecars_for(&node(), &[PluginId::RpcServer, PluginId::OracleService]);
    let paths: Vec<&str> = sidecars
        .iter()
        .map(|sidecar| sidecar.relative_path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "Plugins/RpcServer/RpcServer.json",
            "Plugins/OracleService/OracleService.json",
        ],
    );
}

/// The RPC port an operator sets is only honoured here. It used to be written
/// to `ApplicationConfiguration.RPC.Port`, which neo-cli does not read, so the
/// node stayed on the plugin's compiled-in 10332.
#[test]
fn the_rpc_port_reaches_the_listener_that_binds_it() {
    let value: serde_json::Value = serde_json::from_str(&text_for(PluginId::RpcServer)).unwrap();
    assert_eq!(
        value["PluginConfiguration"]["Servers"][0]["Port"],
        node().rpc_port
    );
}

/// `Dependency` is a sibling of `PluginConfiguration`. Nested inside it, the
/// plugin loader never sees it and load order is undefined.
#[test]
fn dependencies_are_declared_beside_the_configuration_not_inside_it() {
    for plugin in [
        PluginId::OracleService,
        PluginId::StateService,
        PluginId::ApplicationLogs,
        PluginId::TokensTracker,
        PluginId::RestServer,
    ] {
        let value: serde_json::Value = serde_json::from_str(&text_for(plugin)).unwrap();
        assert_eq!(
            value["Dependency"][0], "RpcServer",
            "{plugin} must declare its RpcServer dependency at the top level",
        );
        assert!(value["PluginConfiguration"]["Dependency"].is_null());
    }
}

/// Current plugins inherit the network magic from the primary config. Emitting
/// a `Network` key pins the plugin to whatever value we guessed, which on a
/// testnet or private node is the wrong chain.
#[test]
fn no_sidecar_pins_its_own_network_magic() {
    for plugin in [
        PluginId::RpcServer,
        PluginId::OracleService,
        PluginId::StateService,
        PluginId::DBFTPlugin,
    ] {
        let value: serde_json::Value = serde_json::from_str(&text_for(plugin)).unwrap();
        assert!(
            value["PluginConfiguration"]["Network"].is_null(),
            "{plugin} must not carry its own Network key",
        );
    }
}

/// Both duties need a committee designation before they can do anything, so
/// neither may start itself: an undesignated node would log a failure for every
/// request or consensus round.
#[test]
fn chain_duties_do_not_start_themselves() {
    for plugin in [PluginId::OracleService, PluginId::DBFTPlugin] {
        let value: serde_json::Value = serde_json::from_str(&text_for(plugin)).unwrap();
        assert_eq!(value["PluginConfiguration"]["AutoStart"], false);
    }
    let oracle: serde_json::Value =
        serde_json::from_str(&text_for(PluginId::OracleService)).unwrap();
    assert_eq!(
        oracle["PluginConfiguration"]["AutoVerify"],
        serde_json::Value::Null
    );
    let state: serde_json::Value = serde_json::from_str(&text_for(PluginId::StateService)).unwrap();
    assert_eq!(state["PluginConfiguration"]["AutoVerify"], false);
}

/// An oracle with no acceptable content type answers nothing.
#[test]
fn the_oracle_accepts_at_least_one_content_type() {
    let value: serde_json::Value =
        serde_json::from_str(&text_for(PluginId::OracleService)).unwrap();
    let types = value["PluginConfiguration"]["AllowedContentTypes"]
        .as_array()
        .expect("AllowedContentTypes must be a list");
    assert!(!types.is_empty());
}

/// The storage engines are chosen in the primary config; they have no file.
#[test]
fn storage_engines_have_no_sidecar() {
    assert!(sidecars_for(&node(), &[PluginId::LevelDbStore, PluginId::RocksDbStore]).is_empty());
}

/// A disabled plugin must not have its configuration written: the file alone
/// does not enable it, but a stale one misleads the next operator to read it.
#[test]
fn only_the_plugins_asked_for_are_rendered() {
    assert!(sidecars_for(&node(), &[]).is_empty());
    assert_eq!(sidecars_for(&node(), &[PluginId::DBFTPlugin]).len(), 1);
}

#[test]
fn neo_node_3_9_dbft_sidecar_carries_the_required_network_magic() {
    let mut legacy = node();
    legacy.runtime_version = "3.9.2".to_string();
    let sidecars = sidecars_for(&legacy, &[PluginId::DBFTPlugin]);
    let value: serde_json::Value = serde_json::from_str(&sidecars[0].text).unwrap();
    assert_eq!(value["PluginConfiguration"]["Network"], 894_710_606u32);
}

#[test]
fn local_wallet_consensus_uses_dbft_wallet_autostart() {
    let context = GenerationContext::for_role(NodeRole::Consensus)
        .with_wallet(ServiceWallet::at("validator.wallet.json").unlocked_with("secret"));
    let sidecars = sidecars_for_with_context(&node(), &[PluginId::DBFTPlugin], &context);
    let dbft: serde_json::Value = serde_json::from_str(&sidecars[0].text).unwrap();
    assert_eq!(dbft["PluginConfiguration"]["AutoStart"], true);
    assert_eq!(sidecars.len(), 1);
}

#[test]
fn remote_consensus_writes_exact_sign_client_profile_without_wallet_autostart() {
    let context = GenerationContext::for_role(NodeRole::Consensus).with_sign_client(
        "SignClient",
        "http://127.0.0.1:9991",
        "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e",
        894_710_606,
    );
    let sidecars = sidecars_for_with_context(&node(), &[PluginId::DBFTPlugin], &context);
    assert_eq!(sidecars.len(), 3);
    let dbft: serde_json::Value = serde_json::from_str(&sidecars[0].text).unwrap();
    assert_eq!(dbft["PluginConfiguration"]["AutoStart"], false);
    assert_eq!(
        sidecars[1].relative_path,
        "Plugins/SignClient/SignClient.json"
    );
    let sign_client: serde_json::Value = serde_json::from_str(&sidecars[1].text).unwrap();
    assert_eq!(sign_client["PluginConfiguration"]["Name"], "SignClient");
    assert_eq!(
        sign_client["PluginConfiguration"]["Endpoint"],
        "http://127.0.0.1:9991"
    );
    assert_eq!(
        sidecars[2].relative_path,
        "Plugins/NeoNexus.SignerBootstrap/SignerBootstrap.json"
    );
    let bootstrap: serde_json::Value = serde_json::from_str(&sidecars[2].text).unwrap();
    assert_eq!(bootstrap["PluginConfiguration"]["SignerName"], "SignClient");
    assert_eq!(
        bootstrap["PluginConfiguration"]["PublicKey"],
        "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e"
    );
    assert_eq!(bootstrap["PluginConfiguration"]["Network"], 894_710_606u32);
}

#[test]
fn sidecar_activation_flags_and_profile_network_magic_follow_context_and_profile(
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::catalog::PluginId;
    use crate::config::{ConfigGenerator, GenerationContext, RuntimeConfigProfile, ServiceWallet};
    use crate::roles::NodeRole;
    use crate::types::{Network, NodeConfig, NodeStatus, NodeType, StorageEngine};

    let mut base_node = NodeConfig {
        id: "neo-cli-test".to_string(),
        name: "neo-cli-test".to_string(),
        node_type: NodeType::NeoCli,
        network: Network::Private,
        binary_path: std::path::PathBuf::from("/opt/neo/neo-cli"),
        args: Vec::new(),
        runtime_version: "3.9.0".to_string(),
        storage_engine: StorageEngine::RocksDb,
        rpc_port: 10332,
        p2p_port: 10333,
        ws_port: None,
        status: NodeStatus::Stopped,
        pid: None,
    };
    let plugins = [
        crate::catalog::PluginState {
            plugin_id: PluginId::StateService,
            enabled: true,
        },
        crate::catalog::PluginState {
            plugin_id: PluginId::OracleService,
            enabled: true,
        },
        crate::catalog::PluginState {
            plugin_id: PluginId::DBFTPlugin,
            enabled: true,
        },
    ];
    let profile = RuntimeConfigProfile {
        network_magic: 123_456,
        seed_nodes: vec!["127.0.0.1:20333".to_string()],
        validators_count: 1,
        committee_public_keys: Vec::new(),
        consensus_enabled: true,
    };

    let state_ctx = GenerationContext::for_role(NodeRole::StateValidator)
        .with_wallet(ServiceWallet::at("wallet.json").unlocked_with("pw"));
    let state_sidecars = ConfigGenerator::sidecars_for_node_with_profile_and_context(
        &base_node,
        &plugins,
        Some(&profile),
        &state_ctx,
    );
    let state_json: serde_json::Value = serde_json::from_str(
        &state_sidecars
            .iter()
            .find(|s| s.relative_path.ends_with("StateService.json"))
            .ok_or("missing StateService sidecar")?
            .text,
    )?;
    assert_eq!(state_json["PluginConfiguration"]["AutoVerify"], true);

    let oracle_sidecars_inactive: serde_json::Value = serde_json::from_str(
        &state_sidecars
            .iter()
            .find(|s| s.relative_path.ends_with("OracleService.json"))
            .ok_or("missing OracleService sidecar")?
            .text,
    )?;
    assert_eq!(
        oracle_sidecars_inactive["PluginConfiguration"]["AutoStart"],
        false
    );

    let oracle_ctx = GenerationContext::for_role(NodeRole::Oracle)
        .with_wallet(ServiceWallet::at("wallet.json").unlocked_with("pw"))
        .with_peers(vec![crate::types::NodePeer::new(
            crate::types::NodePeerKind::Oracle,
            "http://127.0.0.1:20332",
            "local rpc",
        )?]);
    let oracle_sidecars = ConfigGenerator::sidecars_for_node_with_profile_and_context(
        &base_node,
        &plugins,
        Some(&profile),
        &oracle_ctx,
    );
    let oracle_json: serde_json::Value = serde_json::from_str(
        &oracle_sidecars
            .iter()
            .find(|s| s.relative_path.ends_with("OracleService.json"))
            .ok_or("missing OracleService sidecar")?
            .text,
    )?;
    assert_eq!(oracle_json["PluginConfiguration"]["AutoStart"], true);
    assert_eq!(
        oracle_json["PluginConfiguration"]["Nodes"],
        serde_json::json!(["http://127.0.0.1:20332"])
    );

    let dbft_json: serde_json::Value = serde_json::from_str(
        &oracle_sidecars
            .iter()
            .find(|s| s.relative_path.ends_with("DBFTPlugin.json"))
            .ok_or("missing DBFTPlugin sidecar")?
            .text,
    )?;
    assert_eq!(dbft_json["PluginConfiguration"]["Network"], 123_456);

    base_node.runtime_version = "3.10.0".to_string();
    let dbft_310: serde_json::Value = serde_json::from_str(
        &ConfigGenerator::sidecars_for_node_with_profile_and_context(
            &base_node,
            &plugins,
            Some(&profile),
            &oracle_ctx,
        )
        .iter()
        .find(|s| s.relative_path.ends_with("DBFTPlugin.json"))
        .ok_or("missing 3.10 DBFTPlugin sidecar")?
        .text,
    )?;
    assert!(dbft_310["PluginConfiguration"].get("Network").is_none());
    Ok(())
}
