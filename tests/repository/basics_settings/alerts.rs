use super::*;

#[test]
fn loads_and_persists_alert_routing_policy_without_backing_up_webhook_secret() {
    let temp_dir = tempfile::tempdir().unwrap();
    let repository = Repository::open(temp_dir.path().join("neonexus.db")).unwrap();

    assert_eq!(
        repository.load_alert_routing_policy().unwrap(),
        AlertRoutingPolicy::default()
    );

    let custom = AlertRoutingPolicy {
        enabled: true,
        provider: AlertProvider::Telegram,
        min_severity: EventSeverity::Critical,
        webhook_url: Some(
            "https://api.telegram.org/bot123:abc/sendMessage?chat_id=-100123".to_string(),
        ),
        timeout_seconds: 9,
        kinds: Vec::new(),
        node_ids: Vec::new(),
    };
    repository.save_alert_routing_policy(custom).unwrap();
    let loaded = repository.load_alert_routing_policy().unwrap();

    assert!(loaded.enabled);
    assert_eq!(loaded.provider, AlertProvider::Telegram);
    assert_eq!(loaded.min_severity, EventSeverity::Critical);
    assert_eq!(
        loaded.webhook_url.as_deref(),
        Some("https://api.telegram.org/bot123:abc/sendMessage?chat_id=-100123")
    );
    assert_eq!(loaded.timeout_seconds, 9);

    let settings = repository.list_workspace_settings_for_backup().unwrap();
    let find = |key: &str| {
        settings
            .iter()
            .find(|setting| setting.key == key)
            .map(|setting| setting.value.as_str())
    };
    assert_eq!(find("alert_routing.enabled"), Some("true"));
    assert_eq!(find("alert_routing.min_severity"), Some("critical"));
    assert_eq!(find("alert_routing.timeout_seconds"), Some("9"));
    assert!(find("alert_routing.provider").is_some_and(|value| !value.is_empty()));
    assert!(find("alert_routing.kinds").is_some());
    assert!(find("alert_routing.node_ids").is_some());
    assert_eq!(
        find("alert_routing.webhook_url"),
        Some(""),
        "the webhook URL is a credential and is never written into a backup"
    );
    assert!(settings
        .iter()
        .all(|setting| !setting.value.contains("bot123:abc")));

    let insecure = AlertRoutingPolicy {
        enabled: true,
        provider: AlertProvider::Slack,
        min_severity: EventSeverity::Warning,
        webhook_url: Some("http://hooks.example.com/neo".to_string()),
        timeout_seconds: 5,
        kinds: Vec::new(),
        node_ids: Vec::new(),
    };
    assert!(repository.save_alert_routing_policy(insecure).is_err());

    let telegram_without_chat = AlertRoutingPolicy {
        enabled: true,
        provider: AlertProvider::Telegram,
        min_severity: EventSeverity::Warning,
        webhook_url: Some("https://api.telegram.org/bot123:abc/sendMessage".to_string()),
        timeout_seconds: 5,
        kinds: Vec::new(),
        node_ids: Vec::new(),
    };
    assert!(repository
        .save_alert_routing_policy(telegram_without_chat)
        .is_err());

    let pagerduty = AlertRoutingPolicy {
        enabled: true,
        provider: AlertProvider::PagerDuty,
        min_severity: EventSeverity::Critical,
        webhook_url: Some("https://events.pagerduty.com/v2/enqueue?routing_key=abc123".to_string()),
        timeout_seconds: 7,
        kinds: Vec::new(),
        node_ids: Vec::new(),
    };
    repository.save_alert_routing_policy(pagerduty).unwrap();
    let loaded = repository.load_alert_routing_policy().unwrap();
    assert_eq!(loaded.provider, AlertProvider::PagerDuty);
    assert_eq!(
        loaded.webhook_url.as_deref(),
        Some("https://events.pagerduty.com/v2/enqueue?routing_key=abc123")
    );

    let opsgenie = AlertRoutingPolicy {
        enabled: true,
        provider: AlertProvider::Opsgenie,
        min_severity: EventSeverity::Critical,
        webhook_url: Some("https://api.opsgenie.com/v2/alerts?api_key=abc123".to_string()),
        timeout_seconds: 8,
        kinds: Vec::new(),
        node_ids: Vec::new(),
    };
    repository.save_alert_routing_policy(opsgenie).unwrap();
    let loaded = repository.load_alert_routing_policy().unwrap();
    assert_eq!(loaded.provider, AlertProvider::Opsgenie);
    assert_eq!(
        loaded.webhook_url.as_deref(),
        Some("https://api.opsgenie.com/v2/alerts?api_key=abc123")
    );

    let datadog = AlertRoutingPolicy {
        enabled: true,
        provider: AlertProvider::Datadog,
        min_severity: EventSeverity::Warning,
        webhook_url: Some(
            "https://event-management-intake.datadoghq.com/api/v2/events?api_key=dd123".to_string(),
        ),
        timeout_seconds: 6,
        kinds: Vec::new(),
        node_ids: Vec::new(),
    };
    repository.save_alert_routing_policy(datadog).unwrap();
    let loaded = repository.load_alert_routing_policy().unwrap();
    assert_eq!(loaded.provider, AlertProvider::Datadog);
    assert_eq!(
        loaded.webhook_url.as_deref(),
        Some("https://event-management-intake.datadoghq.com/api/v2/events?api_key=dd123")
    );
}

#[test]
fn alert_routing_backup_keeps_scope_without_carrying_the_webhook_secret() {
    let source_dir = tempfile::tempdir().unwrap();
    let source = Repository::open(source_dir.path().join("neonexus.db")).unwrap();
    let custom = AlertRoutingPolicy {
        enabled: true,
        provider: AlertProvider::Telegram,
        min_severity: EventSeverity::Warning,
        webhook_url: Some(
            "https://api.telegram.org/bot123:secret-token/sendMessage?chat_id=-100123".to_string(),
        ),
        timeout_seconds: 8,
        kinds: vec![EventKind::BackupImported],
        node_ids: vec!["node-a".to_string(), "node-b".to_string()],
    };
    source.save_alert_routing_policy(custom.clone()).unwrap();
    let settings = source.list_workspace_settings_for_backup().unwrap();
    assert!(settings
        .iter()
        .all(|setting| !setting.value.contains("secret-token")));

    let target_dir = tempfile::tempdir().unwrap();
    let target = Repository::open(target_dir.path().join("neonexus.db")).unwrap();
    target
        .save_alert_routing_policy(AlertRoutingPolicy {
            enabled: true,
            provider: AlertProvider::Telegram,
            min_severity: EventSeverity::Warning,
            webhook_url: Some(
                "https://api.telegram.org/bot999:old-target/sendMessage?chat_id=-100999"
                    .to_string(),
            ),
            timeout_seconds: 5,
            kinds: Vec::new(),
            node_ids: Vec::new(),
        })
        .unwrap();
    target.restore_workspace_settings(&settings).unwrap();
    let restored = target.load_alert_routing_policy().unwrap();
    assert_eq!(restored.enabled, custom.enabled);
    assert_eq!(restored.provider, custom.provider);
    assert_eq!(restored.min_severity, custom.min_severity);
    assert_eq!(restored.timeout_seconds, custom.timeout_seconds);
    assert_eq!(restored.kinds, custom.kinds);
    assert_eq!(restored.node_ids, custom.node_ids);
    assert_eq!(
        restored.webhook_url, None,
        "a restored policy never keeps the target webhook from the archive or from the target workspace"
    );
    assert!(
        restored.validation_message().is_some(),
        "an enabled route without a target must ask the operator for one"
    );
}

#[test]
fn a_backup_workspace_setting_that_carries_a_webhook_url_is_refused() {
    let tampered = neo_nexus::backup::WorkspaceSettingBackup {
        key: "alert_routing.webhook_url".to_string(),
        value: "https://api.telegram.org/bot123:abc/sendMessage?chat_id=-100123".to_string(),
    };
    let error = neo_nexus::backup::restored_workspace_setting(&tampered).unwrap_err();
    assert!(error.to_string().contains("must not carry a webhook URL"));

    let dir = tempfile::tempdir().unwrap();
    let repository = Repository::open(dir.path().join("neonexus.db")).unwrap();
    let setting = neo_nexus::repository::WorkspaceSetting {
        key: "alert_routing.webhook_url".to_string(),
        value: "https://api.telegram.org/bot123:abc/sendMessage?chat_id=-100123".to_string(),
    };
    let error = repository
        .restore_workspace_settings(&[setting])
        .unwrap_err();
    assert!(error.to_string().contains("must not carry a webhook URL"));
    assert_eq!(
        repository.load_alert_routing_policy().unwrap().webhook_url,
        None
    );
}
