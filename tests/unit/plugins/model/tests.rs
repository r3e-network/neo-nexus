use super::*;

/// A record is written once, at install time, and nothing re-checks it. A
/// directory removed by hand leaves a row that reads as an installed package
/// over files this host no longer has.
#[test]
fn a_record_whose_files_are_gone_is_not_on_disk() {
    let temp = tempfile::tempdir().unwrap();
    let installation = PluginInstallation {
        node_id: "node-1".to_string(),
        plugin_id: PluginId::RpcServer,
        installed_path: temp.path().join("Plugins").join("RpcServer"),
        manifest_path: temp
            .path()
            .join("Plugins")
            .join("RpcServer")
            .join(".neonexus")
            .join("manifest.json"),
        source_path: temp.path().join("rpc-server.zip"),
        sha256: "b".repeat(64),
        package_bytes: 1024,
        installed_files: 4,
        expanded_bytes: 2048,
        installed_at_unix: 1_800_000_000,
    };

    assert!(!installation.is_on_disk(), "nothing has been installed yet");

    std::fs::create_dir_all(installation.manifest_path.parent().unwrap()).unwrap();
    std::fs::write(&installation.manifest_path, "{}").unwrap();
    assert!(
        installation.is_on_disk(),
        "the files the record names are there"
    );

    std::fs::remove_file(&installation.manifest_path).unwrap();
    assert!(
        !installation.is_on_disk(),
        "a record without its manifest is not an installation"
    );
}
