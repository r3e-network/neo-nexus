use super::*;

#[test]
fn plugin_package_manager_rejects_non_neo_cli_nodes() {
    let temp_dir = tempfile::tempdir().unwrap();
    let source = temp_dir.path().join("rpc-server.zip");
    write_zip_snapshot(&source, &[("RpcServer.dll", b"plugin binary")]);
    let (sha256, _) = sha256_file(&source).unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-rs", NodeType::NeoRs);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();

    let error = PluginPackageManager::install(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source,
            expected_sha256: sha256,
        },
        &node,
        temp_dir.path().join("nodes").join(&node.id),
    )
    .unwrap_err();

    assert!(error.to_string().contains("neo-cli"));
}

#[test]
fn plugin_package_manager_rejects_checksum_mismatch_before_publish() {
    let temp_dir = tempfile::tempdir().unwrap();
    let source = temp_dir.path().join("rpc-server.zip");
    write_zip_snapshot(&source, &[("RpcServer.dll", b"plugin binary")]);
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-cli", NodeType::NeoCli);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let node_work_dir = temp_dir.path().join("nodes").join(&node.id);

    let error = PluginPackageManager::install(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source,
            expected_sha256: "0".repeat(64),
        },
        &node,
        &node_work_dir,
    )
    .unwrap_err();

    assert!(error.to_string().contains("checksum mismatch"));
    assert!(!node_work_dir.join("Plugins/RpcServer").exists());
}

#[test]
fn plugin_package_manager_rejects_unsafe_zip_paths() {
    let temp_dir = tempfile::tempdir().unwrap();
    let source = temp_dir.path().join("evil.zip");
    write_zip_snapshot(&source, &[("../escape.dll", b"nope")]);
    let (sha256, _) = sha256_file(&source).unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-cli", NodeType::NeoCli);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();

    let error = PluginPackageManager::install(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source,
            expected_sha256: sha256,
        },
        &node,
        temp_dir.path().join("nodes").join(&node.id),
    )
    .unwrap_err();

    assert!(error.to_string().contains("unsafe"));
    assert!(!temp_dir.path().join("escape.dll").exists());
}

#[test]
fn plugin_package_manager_rejects_active_nodes_before_write() {
    let temp_dir = tempfile::tempdir().unwrap();
    let source = temp_dir.path().join("rpc-server.zip");
    write_zip_snapshot(&source, &[("RpcServer.dll", b"plugin binary")]);
    let (sha256, _) = sha256_file(&source).unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-cli", NodeType::NeoCli);
    let mut node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    // Activate the node so that install eligibility fails early
    repo.update_node_status(&node.id, NodeStatus::Running, Some(1234))
        .unwrap();
    // Reload with updated status
    node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();

    let error = PluginPackageManager::install(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source.clone(),
            expected_sha256: sha256,
        },
        &node,
        temp_dir.path().join("nodes").join(&node.id),
    )
    .unwrap_err();

    assert!(error.to_string().contains("stop and settle"));
    assert!(!temp_dir
        .path()
        .join("nodes")
        .join(&node.id)
        .join("Plugins")
        .exists());
}

#[test]
fn plugin_package_manager_rejects_nodes_with_pid_before_write() {
    let temp_dir = tempfile::tempdir().unwrap();
    let source = temp_dir.path().join("rpc-server.zip");
    write_zip_snapshot(&source, &[("RpcServer.dll", b"plugin binary")]);
    let (sha256, _) = sha256_file(&source).unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-cli", NodeType::NeoCli);
    let mut node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    // Record a PID so that install eligibility fails early
    repo.update_node_status(&node.id, NodeStatus::Running, Some(12345))
        .unwrap();
    // Reload with updated status
    node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();

    let error = PluginPackageManager::install(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source,
            expected_sha256: sha256,
        },
        &node,
        temp_dir.path().join("nodes").join(&node.id),
    )
    .unwrap_err();

    assert!(error.to_string().contains("stop and settle"));
    assert!(!temp_dir
        .path()
        .join("nodes")
        .join(&node.id)
        .join("Plugins")
        .exists());
}

#[test]
fn neo_go_package_installer_fails_without_side_effects() {
    let temp_dir = tempfile::tempdir().unwrap();
    let source = temp_dir.path().join("rpc-server.zip");
    write_zip_snapshot(&source, &[("RpcServer.dll", b"plugin binary")]);
    let (sha256, _) = sha256_file(&source).unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-go", NodeType::NeoGo);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let node_work_dir = temp_dir.path().join("nodes").join(&node.id);

    let error = PluginPackageManager::install(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source,
            expected_sha256: sha256,
        },
        &node,
        &node_work_dir,
    )
    .unwrap_err();

    assert!(error.to_string().contains("C# DLL"));
    assert!(error.to_string().contains("neo-cli"));
    assert!(!node_work_dir.exists());
}

#[test]
fn catalog_placeholder_install_module_returns_error_no_files() {
    let temp_dir = tempfile::tempdir().unwrap();
    let go_mod = temp_dir.path().join("go.mod");
    std::fs::write(&go_mod, "module example.com/node\n").unwrap();
    let working_dir = temp_dir.path();

    let result = neo_nexus::catalog::neo_go_modules::install_module("echo", working_dir);
    assert!(result.is_err());

    let error = result.unwrap_err().to_string();
    assert!(error.contains("automated source integration and rebuilding are not implemented"));
    // Verify no files were changed or created
    assert_eq!(
        std::fs::read_to_string(go_mod).unwrap(),
        "module example.com/node\n"
    );
}

#[test]
fn catalog_placeholder_toggle_module_returns_error_no_files() {
    let temp_dir = tempfile::tempdir().unwrap();
    let config_yaml = temp_dir.path().join("config.yaml");
    std::fs::write(&config_yaml, "network:\n  magic: mainnet\n").unwrap();
    let working_dir = temp_dir.path();

    let result = neo_nexus::catalog::neo_go_modules::toggle_module("stateroot", true, working_dir);
    assert!(result.is_err());

    let error = result.unwrap_err().to_string();
    assert!(error.contains("generic module configuration is not implemented"));
    // Verify no files were changed
    assert!(std::fs::read_to_string(config_yaml)
        .unwrap()
        .starts_with("network:"));
}

#[test]
fn catalog_feature_toggle_returns_error_no_changes() {
    use neo_nexus::config::GenerationContext;

    let temp_dir = tempfile::tempdir().unwrap();
    let cargo_toml = temp_dir.path().join("Cargo.toml");
    std::fs::write(
        &cargo_toml,
        "[package]\nname = \"neo-rs-test\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    let ctx = GenerationContext::default();

    let result =
        neo_nexus::catalog::neo_rs_features::toggle_feature("rocksdb-backend", false, &ctx);
    assert!(result.is_err());

    let error = result.unwrap_err().to_string();
    assert!(error.contains("automated Cargo feature management is not implemented"));
    // Verify no changes to Cargo.toml
    let content = std::fs::read_to_string(cargo_toml).unwrap();
    assert!(content.contains("neo-rs-test"));
    assert!(!content.contains("rocksdb"));
}

#[test]
fn install_guarded_refusal_before_publish_keeps_the_previous_package_and_removes_staging() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-cli", NodeType::NeoCli);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let node_work_dir = temp_dir.path().join("nodes").join(&node.id);
    let source_v1 = temp_dir.path().join("rpc-server-v1.zip");
    let source_v2 = temp_dir.path().join("rpc-server-v2.zip");
    write_zip_snapshot(&source_v1, &[("RpcServer.dll", b"version one")]);
    write_zip_snapshot(&source_v2, &[("RpcServer.dll", b"version two")]);
    let (sha_v1, _) = sha256_file(&source_v1).unwrap();
    let (sha_v2, _) = sha256_file(&source_v2).unwrap();

    PluginPackageManager::install(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source_v1,
            expected_sha256: sha_v1,
        },
        &node,
        &node_work_dir,
    )
    .unwrap();

    let staging_root = node_work_dir.join("Plugins/.neonexus/staging");
    let mut checked = false;
    let mut saw_staging = false;
    let error = PluginPackageManager::install_guarded(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source_v2.clone(),
            expected_sha256: sha_v2.clone(),
        },
        &node,
        &node_work_dir,
        || {
            checked = true;
            saw_staging = staging_root
                .read_dir()
                .map(|mut entries| entries.next().is_some())
                .unwrap_or(false);
            Err(anyhow::anyhow!(
                "the node started while the package was being unpacked"
            ))
        },
        |_| Ok(()),
    )
    .unwrap_err();

    assert!(
        checked,
        "the guard should run before the package is published"
    );
    assert!(
        saw_staging,
        "the guard should run with the new package already staged"
    );
    assert!(error
        .to_string()
        .contains("the node started while the package was being unpacked"));
    assert_eq!(
        std::fs::read_to_string(node_work_dir.join("Plugins/RpcServer/RpcServer.dll")).unwrap(),
        "version one"
    );
    assert!(
        !staging_root
            .read_dir()
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false),
        "a refused publish should remove its staging tree"
    );

    let mut allowed = false;
    let installation = PluginPackageManager::install_guarded(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source_v2,
            expected_sha256: sha_v2,
        },
        &node,
        &node_work_dir,
        || {
            allowed = true;
            Ok(())
        },
        |_| Ok(()),
    )
    .unwrap();
    assert!(allowed, "the guard should run on a publish it allows");
    assert_eq!(
        std::fs::read_to_string(installation.installed_path.join("RpcServer.dll")).unwrap(),
        "version two"
    );
}

#[test]
fn a_failed_install_commit_puts_the_previous_plugin_package_back() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-cli", NodeType::NeoCli);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let node_work_dir = temp_dir.path().join("nodes").join(&node.id);
    let source = temp_dir.path().join("rpc-server.zip");
    write_zip_snapshot(&source, &[("RpcServer.dll", b"plugin binary")]);
    let (sha, _) = sha256_file(&source).unwrap();

    // No previous package: a failed commit removes what was just published.
    let error = PluginPackageManager::install_guarded(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source,
            expected_sha256: sha,
        },
        &node,
        &node_work_dir,
        || Ok(()),
        |_| {
            Err(anyhow::anyhow!(
                "the installation record could not be saved"
            ))
        },
    )
    .unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("the installation record could not be saved"),
        "{text}"
    );
    assert!(text.contains("no package is installed"), "{text}");
    assert!(!node_work_dir.join("Plugins/RpcServer").exists());

    // A package replaced by an install whose commit fails keeps the old tree.
    let source_v1 = temp_dir.path().join("rpc-server-v1.zip");
    let source_v2 = temp_dir.path().join("rpc-server-v2.zip");
    write_zip_snapshot(&source_v1, &[("RpcServer.dll", b"version one")]);
    write_zip_snapshot(&source_v2, &[("RpcServer.dll", b"version two")]);
    let (sha_v1, _) = sha256_file(&source_v1).unwrap();
    let (sha_v2, _) = sha256_file(&source_v2).unwrap();
    PluginPackageManager::install(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source_v1,
            expected_sha256: sha_v1,
        },
        &node,
        &node_work_dir,
    )
    .unwrap();

    let mut saw_installation = false;
    let error = PluginPackageManager::install_guarded(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: source_v2,
            expected_sha256: sha_v2,
        },
        &node,
        &node_work_dir,
        || Ok(()),
        |installation| {
            saw_installation =
                installation.plugin_id == PluginId::RpcServer && installation.installed_files == 1;
            Err(anyhow::anyhow!(
                "the installation record could not be saved"
            ))
        },
    )
    .unwrap_err();
    assert!(
        saw_installation,
        "the commit callback should receive the published installation"
    );
    let text = error.to_string();
    assert!(text.contains("previous package was put back"), "{text}");
    assert_eq!(
        std::fs::read_to_string(node_work_dir.join("Plugins/RpcServer/RpcServer.dll")).unwrap(),
        "version one"
    );
    assert!(
        !node_work_dir
            .join("Plugins/.neonexus/replace-backups")
            .read_dir()
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false),
        "a rolled-back install should not leave the backup behind"
    );
}

#[test]
fn plugin_package_source_that_cannot_be_inspected_is_not_called_missing() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repo = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();
    let node_id = create_node(&repo, "neo-cli", NodeType::NeoCli);
    let node = repo
        .list_nodes()
        .unwrap()
        .into_iter()
        .find(|node| node.id == node_id)
        .unwrap();
    let error = PluginPackageManager::install(
        &PluginPackageManifest {
            plugin_id: PluginId::RpcServer,
            label: "JSON-RPC API".to_string(),
            source_path: std::path::PathBuf::from("rpc-server\0.zip"),
            expected_sha256: "a".repeat(64),
        },
        &node,
        temp_dir.path().join("nodes").join(&node.id),
    )
    .unwrap_err();
    let message = error.to_string();
    assert!(message.contains("could not be inspected"), "{message}");
    assert!(!message.contains("was not found"), "{message}");
}
