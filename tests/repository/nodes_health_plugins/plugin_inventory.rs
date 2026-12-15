use super::*;

#[test]
fn persists_plugin_installation_inventory_and_deletes_with_node() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repository = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node = repository
        .create_node(NewNode {
            name: "managed".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Private,
            binary_path: "/usr/local/bin/neo-cli".into(),
            args: Vec::new(),
            runtime_version: "latest".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 10332,
            p2p_port: 10333,
            ws_port: None,
        })
        .unwrap();
    let installation = PluginInstallation {
        node_id: node.id.clone(),
        plugin_id: PluginId::RpcServer,
        installed_path: temp_dir
            .path()
            .join("nodes")
            .join(&node.id)
            .join("Plugins/RpcServer"),
        manifest_path: temp_dir
            .path()
            .join("nodes")
            .join(&node.id)
            .join("Plugins/RpcServer/.neonexus/manifest.json"),
        source_path: PathBuf::from("/tmp/rpc-server.zip"),
        sha256: "b".repeat(64),
        package_bytes: 1024,
        installed_files: 4,
        expanded_bytes: 2048,
        installed_at_unix: 1_800_000_100,
    };

    repository
        .upsert_plugin_installation(&installation)
        .unwrap();
    let persisted = repository.list_plugin_installations(&node.id).unwrap();

    assert_eq!(persisted, vec![installation]);

    repository.delete_node(&node.id).unwrap();

    assert!(repository
        .list_plugin_installations(&node.id)
        .unwrap()
        .is_empty());
}

#[test]
fn lists_every_plugin_installation_grouped_by_node() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repository = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let first = repository
        .create_node(NewNode {
            name: "first".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Private,
            binary_path: "/usr/local/bin/neo-cli".into(),
            args: Vec::new(),
            runtime_version: "latest".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 10332,
            p2p_port: 10333,
            ws_port: None,
        })
        .unwrap();
    let second = repository
        .create_node(NewNode {
            name: "second".to_string(),
            node_type: NodeType::NeoCli,
            network: Network::Private,
            binary_path: "/usr/local/bin/neo-cli".into(),
            args: Vec::new(),
            runtime_version: "latest".to_string(),
            storage_engine: StorageEngine::RocksDb,
            rpc_port: 10342,
            p2p_port: 10343,
            ws_port: None,
        })
        .unwrap();
    let installation = |node_id: &str, plugin_id: PluginId| PluginInstallation {
        node_id: node_id.to_string(),
        plugin_id,
        installed_path: temp_dir.path().join(node_id).join(plugin_id.to_string()),
        manifest_path: temp_dir
            .path()
            .join(node_id)
            .join(plugin_id.to_string())
            .join("manifest.json"),
        source_path: PathBuf::from("/tmp/package.zip"),
        sha256: "c".repeat(64),
        package_bytes: 64,
        installed_files: 2,
        expanded_bytes: 128,
        installed_at_unix: 1_800_000_200,
    };
    for (node_id, plugin_id) in [
        (&first.id, PluginId::RpcServer),
        (&first.id, PluginId::OracleService),
        (&second.id, PluginId::StateService),
    ] {
        repository
            .upsert_plugin_installation(&installation(node_id, plugin_id))
            .unwrap();
    }
    let grouped = repository.list_all_plugin_installations().unwrap();
    assert_eq!(grouped.len(), 2);
    let first_plugins: Vec<_> = grouped[&first.id].iter().map(|row| row.plugin_id).collect();
    assert_eq!(
        first_plugins,
        vec![PluginId::OracleService, PluginId::RpcServer]
    );
    assert_eq!(grouped[&second.id].len(), 1);
    assert_eq!(grouped[&second.id][0].plugin_id, PluginId::StateService);
    assert!(!grouped.contains_key("missing-node"));
}
