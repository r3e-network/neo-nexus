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

/// Only NotFound says a path is missing: a path of the wrong kind and a
/// failed check are different answers, and the badge must not call either
/// of them missing.
#[test]
fn a_plugin_record_distinguishes_what_the_files_check_found() {
    use std::io::{Error, ErrorKind};
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("Plugins").join("RpcServer");
    let manifest = dir.join(".neonexus").join("manifest.json");
    let installation = PluginInstallation {
        node_id: "node-1".to_string(),
        plugin_id: PluginId::RpcServer,
        installed_path: dir.clone(),
        manifest_path: manifest.clone(),
        source_path: temp.path().join("rpc-server.zip"),
        sha256: "b".repeat(64),
        package_bytes: 1024,
        installed_files: 4,
        expanded_bytes: 2048,
        installed_at_unix: 1_800_000_000,
    };

    assert_eq!(installation.files_state(), PluginFilesState::Missing);
    std::fs::create_dir_all(temp.path().join("Plugins")).unwrap();
    std::fs::write(&dir, b"not a directory").unwrap();
    assert_eq!(
        installation.files_state(),
        PluginFilesState::NotExpectedKind { directory: true }
    );
    let state = installation.files_state();
    assert!(
        state.label().contains("not a directory"),
        "{}",
        state.label()
    );
    assert!(
        !state.label().contains("files missing"),
        "{}",
        state.label()
    );

    std::fs::remove_file(&dir).unwrap();
    std::fs::create_dir_all(&manifest).unwrap();
    assert_eq!(
        installation.files_state(),
        PluginFilesState::NotExpectedKind { directory: false }
    );

    std::fs::remove_dir_all(&manifest).unwrap();
    std::fs::write(&manifest, b"{}").unwrap();
    assert_eq!(installation.files_state(), PluginFilesState::Installed);

    let dir_meta = std::fs::metadata(&dir).unwrap();
    let file_meta = std::fs::metadata(&manifest).unwrap();
    let denied = || Error::new(ErrorKind::PermissionDenied, "access is denied");
    let unreadable_dir = classify_plugin_files(Err(denied()), Err(denied()));
    assert_eq!(
        unreadable_dir,
        PluginFilesState::Unreadable {
            directory: true,
            error: "access is denied".to_string()
        }
    );
    assert!(
        unreadable_dir.label().contains("could not be read")
            && !unreadable_dir.label().contains("files missing"),
        "{}",
        unreadable_dir.label()
    );
    assert_eq!(
        classify_plugin_files(Ok(dir_meta.clone()), Err(denied())),
        PluginFilesState::Unreadable {
            directory: false,
            error: "access is denied".to_string()
        }
    );
    assert_eq!(
        classify_plugin_files(Ok(dir_meta), Ok(file_meta)),
        PluginFilesState::Installed
    );
}
