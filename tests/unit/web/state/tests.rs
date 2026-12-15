use std::time::Duration;

use super::{Custody, LocalSignerConfig, SignerBackendKind, SignerConfig};

const PUBLIC_KEY: &str = "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e";

#[test]
fn explicit_backend_kinds_enforce_different_protocols_and_locations() {
    let local_config = || {
        LocalSignerConfig::new("http://127.0.0.1:9991", PUBLIC_KEY, 860_833_102)
            .expect("native local signer config")
    };
    let remote = || {
        SignerConfig::new("https://signer.example", None, Duration::from_secs(1))
            .expect("remote signer config")
    };

    let local = Custody::resolve(
        Some(SignerBackendKind::LocalSigner),
        None,
        Some(local_config()),
        None,
    )
    .expect("local signer accepts loopback");
    assert_eq!(local.kind(), Some(SignerBackendKind::LocalSigner));

    let neo_os = Custody::resolve(
        Some(SignerBackendKind::NeoOsService),
        None,
        None,
        Some(remote()),
    )
    .expect("NeoOS signer accepts HTTPS");
    assert_eq!(neo_os.kind(), Some(SignerBackendKind::NeoOsService));

    assert!(Custody::resolve(
        Some(SignerBackendKind::LocalSigner),
        None,
        None,
        Some(remote()),
    )
    .is_err());
    assert!(Custody::resolve(
        Some(SignerBackendKind::NeoOsService),
        None,
        Some(local_config()),
        None,
    )
    .is_err());
}

#[test]
fn legacy_service_configuration_stays_compatible_without_guessing_local() {
    let config = SignerConfig::new("https://signer.example", None, Duration::from_secs(1)).unwrap();
    let custody = Custody::resolve(None, None, None, Some(config)).expect("legacy service config");
    assert_eq!(custody.kind(), Some(SignerBackendKind::NeoOsService));

    let loopback =
        SignerConfig::new("http://127.0.0.1:8081", None, Duration::from_secs(1)).unwrap();
    assert!(Custody::resolve(None, None, None, Some(loopback)).is_err());
}

#[test]
fn backend_selection_never_falls_back() {
    assert!(Custody::resolve(Some(SignerBackendKind::LocalWallet), None, None, None).is_err());
    assert!(Custody::resolve(Some(SignerBackendKind::LocalSigner), None, None, None).is_err());
    assert!(Custody::resolve(Some(SignerBackendKind::NeoOsService), None, None, None).is_err());
}

fn local_signer_document(
    id: &str,
    label: &str,
    port: u16,
) -> crate::signing::SignerBackendDocument {
    crate::signing::SignerBackendDocument {
        id: id.to_string(),
        label: label.to_string(),
        kind: "local-signer".to_string(),
        wallet_path: None,
        password_file: None,
        account: None,
        network: None,
        network_magic: Some(860_833_102),
        allow_transaction: None,
        allow_consensus: None,
        allow_raw: None,
        endpoint: Some(format!("http://127.0.0.1:{port}")),
        public_key: Some(PUBLIC_KEY.to_string()),
        url: None,
        timeout_seconds: None,
        admin_token_file: None,
        admin_caller_id: None,
        admin_workload_key_file: None,
        admin_workload_subject: None,
        admin_origin: None,
        signing_token_file: None,
        signing_caller_id: None,
        signing_workload_key_file: None,
        signing_workload_subject: None,
    }
}

fn registry_with(backends: &[(&str, &str, u16)]) -> String {
    let mut text = String::from("version = 1\n# operator comment survives\n");
    for (id, label, port) in backends {
        text.push_str(&format!(
            "[[backends]]\nid = \"{id}\"\nlabel = \"{label}\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:{port}\"\npublic_key = \"{PUBLIC_KEY}\"\nnetwork_magic = 860833102\n"
        ));
    }
    text
}

#[test]
fn custody_reloads_and_extends_the_registry_document_it_loaded() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("signers.toml");
    std::fs::write(&path, registry_with(&[("local-a", "Local A", 9991)])).unwrap();
    let custody = Custody::from_profiles_file(path.clone()).expect("registry loads");
    assert_eq!(custody.profiles().len(), 1);
    assert_eq!(custody.profiles_file(), Some(path.as_path()));

    let profile = custody
        .register_backend(local_signer_document("local-b", "Local B", 9992))
        .expect("second backend registered");
    assert_eq!(profile.id, "local-b");
    assert_eq!(custody.profiles().len(), 2);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("# operator comment survives"), "{saved}");
    assert!(saved.contains("id = \"local-b\""), "{saved}");

    let before = saved.clone();
    let refused = custody
        .register_backend(local_signer_document("local-b", "Duplicate", 9994))
        .expect_err("duplicate backend refused");
    assert!(
        refused.to_string().contains("already declared"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert_eq!(custody.profiles().len(), 2);

    std::fs::write(&path, "version = 1\n[[backends]]\nid = \"broken\"\n").unwrap();
    let refused = custody.reload().expect_err("broken document refused");
    assert!(!refused.to_string().is_empty());
    assert_eq!(
        custody.profiles().len(),
        2,
        "a broken reload keeps the loaded registry"
    );

    std::fs::write(
        &path,
        registry_with(&[("local-a", "Local A", 9991), ("local-c", "Local C", 9993)]),
    )
    .unwrap();
    custody.reload().expect("repaired document reloads");
    let ids = custody
        .profiles()
        .into_iter()
        .map(|profile| profile.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["local-a".to_string(), "local-c".to_string()]);
}

#[test]
fn custody_removes_a_backend_from_the_registry_document_and_refuses_the_last() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("signers.toml");
    std::fs::write(
        &path,
        registry_with(&[("local-a", "Local A", 9991), ("local-b", "Local B", 9992)]),
    )
    .unwrap();
    let custody = Custody::from_profiles_file(path.clone()).expect("registry loads");
    let removed = custody
        .remove_backend("local-b")
        .expect("second backend removed");
    assert_eq!(removed.id, "local-b");
    let ids = custody
        .profiles()
        .into_iter()
        .map(|profile| profile.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["local-a".to_string()]);
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("# operator comment survives"), "{saved}");
    assert!(saved.contains("id = \"local-a\""), "{saved}");
    assert!(!saved.contains("local-b"), "{saved}");
    let before = saved.clone();
    let refused = custody
        .remove_backend("local-a")
        .expect_err("the last backend cannot be removed");
    assert!(refused.to_string().contains("only backend"), "{refused}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    let missing = custody
        .remove_backend("missing")
        .expect_err("an unknown backend is refused");
    assert!(missing.to_string().contains("not loaded"), "{missing}");
    assert_eq!(custody.profiles().len(), 1);
}

#[test]
fn a_console_registry_edit_waits_for_the_lock_so_a_concurrent_change_is_not_lost() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("signers.toml");
    std::fs::write(&path, registry_with(&[("local-a", "Local A", 9991)])).unwrap();
    let custody = Custody::from_profiles_file(path.clone()).expect("registry loads");
    let guard = custody.write();
    let worker = custody.clone();
    let target = path.clone();
    let handle = std::thread::spawn(move || {
        worker.register_backend(local_signer_document("local-b", "Local B", 9992))
    });
    // A console change has to exist in the document before it takes the
    // lock, so a second change reads the same old text and its edit is lost.
    // Holding the lock must stop the worker before it touches the file.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(400);
    loop {
        let text = std::fs::read_to_string(&target).unwrap();
        assert!(
            !text.contains("id = \"local-b\""),
            "the document was edited while another console change held the registry lock: {text}"
        );
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(guard);
    let profile = handle
        .join()
        .expect("worker thread finished")
        .expect("second backend registered");
    assert_eq!(profile.id, "local-b");
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("id = \"local-a\""), "{saved}");
    assert!(saved.contains("id = \"local-b\""), "{saved}");
    assert_eq!(custody.profiles().len(), 2);
}

#[test]
fn engine_reads_the_console_registry_after_a_live_reload() {
    use crate::repository::Repository;
    use crate::signing::SignerRegistry;
    use crate::web::auth::{AuthStore, WebSecurity};
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("signers.toml");
    std::fs::write(&path, registry_with(&[("local-a", "Local A", 9991)])).unwrap();
    let custody = Custody::from_profiles_file(path).expect("registry loads");
    let state = crate::web::WebState::new(
        Repository::open(home.path().join("workspace.db")).unwrap(),
        home.path().to_path_buf(),
        AuthStore::from_token("shared-registry-test-token-7f019eb552e74a55b96a8e7817d79e93")
            .unwrap(),
        WebSecurity::loopback_http(),
    )
    .unwrap()
    .with_custody(custody);
    let engine = state.engine_state();
    assert_eq!(engine.signer_registry().profiles().count(), 1);
    state
        .custody()
        .register_backend(local_signer_document("local-b", "Local B", 9992))
        .expect("second backend registered");
    assert!(
        engine
            .signer_registry()
            .profiles()
            .any(|profile| profile.id == "local-b"),
        "a background engine sees the console reloaded registry"
    );
    let direct = crate::supervision::EngineState {
        repository: Repository::open(home.path().join("workspace.db")).unwrap(),
        data_dir: home.path().to_path_buf(),
        supervisor: Default::default(),
        signer_registry: SignerRegistry::empty(),
        metrics: Default::default(),
    };
    assert_eq!(
        direct.signer_registry().profiles().count(),
        0,
        "a directly built engine keeps the snapshot it was constructed with"
    );
}

#[test]
fn custody_sets_and_clears_console_and_relay_routes_in_the_document() -> anyhow::Result<()> {
    let home = tempfile::tempdir().unwrap();
    let token = home.path().join("admin.token");
    std::fs::write(&token, format!("{}\n", "c".repeat(48))).unwrap();
    crate::secret_file::protect_for_test(&token)?;
    let path = home.path().join("signers.toml");
    std::fs::write(
        &path,
        format!(
            "version = 1\n# operator comment survives\n[[backends]]\nid = \"local-a\"\nlabel = \"Local A\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:9991\"\npublic_key = \"{PUBLIC_KEY}\"\nnetwork_magic = 860833102\n[[backends]]\nid = \"custody\"\nlabel = \"Custody\"\nkind = \"neo-os-service\"\nurl = \"https://signer.example\"\nadmin_token_file = \"admin.token\"\n"
        ),
    )
    .unwrap();
    let custody = Custody::from_profiles_file(path.clone()).expect("registry loads");
    custody.set_route("console_backend", Some("custody"))?;
    assert_eq!(custody.registry().console_backend_id(), Some("custody"));
    custody.set_route("relay_backend", Some("custody"))?;
    assert_eq!(custody.registry().relay_backend_id(), Some("custody"));
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(saved.contains("# operator comment survives"), "{saved}");
    assert!(saved.contains("console_backend = \"custody\""), "{saved}");
    assert!(saved.contains("relay_backend = \"custody\""), "{saved}");

    let before = saved.clone();
    let refused = custody
        .set_route("console_backend", Some("local-a"))
        .expect_err("a local signer cannot be the console backend");
    assert!(
        refused
            .to_string()
            .contains("NeoOS HTTP custody service or local wallet"),
        "{refused}"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert_eq!(custody.registry().console_backend_id(), Some("custody"));
    let unknown = custody
        .set_route("relay_backend", Some("missing"))
        .expect_err("an unknown backend is refused");
    assert!(unknown.to_string().contains("not declared"), "{unknown}");
    let key = custody
        .set_route("other", None)
        .expect_err("an unknown route key is refused");
    assert!(
        key.to_string()
            .contains("unsupported signer registry route"),
        "{key}"
    );
    custody.set_route("console_backend", None)?;
    assert_eq!(custody.registry().console_backend_id(), None);
    let cleared = std::fs::read_to_string(&path).unwrap();
    assert!(!cleared.contains("console_backend"), "{cleared}");
    assert!(cleared.contains("relay_backend = \"custody\""), "{cleared}");
    Ok(())
}

#[test]
fn registry_edits_keep_comments_around_removed_tables_and_replaced_routes() -> anyhow::Result<()> {
    let home = tempfile::tempdir().unwrap();
    let token = home.path().join("admin.token");
    std::fs::write(&token, format!("{}\n", "c".repeat(48))).unwrap();
    crate::secret_file::protect_for_test(&token)?;
    let path = home.path().join("signers.toml");
    std::fs::write(
        &path,
        format!(
            "version = 1\nconsole_backend = \"custody\" # keep the primary route note\n[[backends]]\nid = \"custody\"\nlabel = \"Custody\"\nkind = \"neo-os-service\"\nurl = \"https://signer.example\"\nadmin_token_file = \"admin.token\"\n# note before the removable tables\n[[backends]]\nid = \"local-a\"\nlabel = \"Local A\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:9991\"\npublic_key = \"{PUBLIC_KEY}\"\nnetwork_magic = 860833102\n# note between the removable tables\n[[backends]]\nid = \"local-b\"\nlabel = \"Local B\"\nkind = \"local-signer\"\nendpoint = \"http://127.0.0.1:9992\"\npublic_key = \"{PUBLIC_KEY}\"\nnetwork_magic = 860833102\n# note after the last table\n"
        ),
    )
    .unwrap();
    let custody = Custody::from_profiles_file(path.clone()).expect("registry loads");

    custody.set_route("console_backend", Some("custody"))?;
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains("# keep the primary route note"),
        "a route edit dropped the inline comment: {saved}"
    );

    custody.remove_backend("local-a")?;
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains("# note before the removable tables"),
        "removing a table dropped a comment before it: {saved}"
    );
    assert!(
        saved.contains("# note between the removable tables"),
        "removing a table dropped a comment between tables: {saved}"
    );
    custody.remove_backend("local-b")?;
    let saved = std::fs::read_to_string(&path).unwrap();
    assert!(
        saved.contains("# note after the last table"),
        "removing the last table dropped a trailing comment: {saved}"
    );
    let ids = custody
        .profiles()
        .into_iter()
        .map(|profile| profile.id)
        .collect::<Vec<_>>();
    assert_eq!(ids, vec!["custody".to_string()]);
    Ok(())
}
