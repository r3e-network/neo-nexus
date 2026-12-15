use super::*;

use crate::signer_client::{Caller, Grant};

#[test]
fn every_policy_field_reads_its_own_slot() {
    // The key page draws every control from a field constant and asks the draft
    // for its value by that same constant. So the only way a control can show
    // the wrong text is if this mapping is wrong — and a form showing one field's
    // text under another field's label is worse than an empty one, because
    // nothing about the page looks wrong while the operator edits it.
    use crate::web::form_state::FormDraft;
    use crate::web::signer_form::{self, PolicyForm};

    let form = PolicyForm {
        chain_family: signer_form::CHAIN_FAMILY.to_string(),
        allow_consensus: signer_form::ALLOW_CONSENSUS.to_string(),
        allow_raw: signer_form::ALLOW_RAW.to_string(),
        allow_transfer: signer_form::ALLOW_TRANSFER.to_string(),
        allow_contract_call: signer_form::ALLOW_CONTRACT_CALL.to_string(),
        allow_global_scope: signer_form::ALLOW_GLOBAL_SCOPE.to_string(),
        contract_whitelist: signer_form::CONTRACT_WHITELIST.to_string(),
        contract_blacklist: signer_form::CONTRACT_BLACKLIST.to_string(),
        contract_method_whitelist: signer_form::CONTRACT_METHOD_WHITELIST.to_string(),
        contract_method_blacklist: signer_form::CONTRACT_METHOD_BLACKLIST.to_string(),
        asset_whitelist: signer_form::ASSET_WHITELIST.to_string(),
        asset_blacklist: signer_form::ASSET_BLACKLIST.to_string(),
        asset_limits: signer_form::ASSET_LIMITS.to_string(),
        transfer_to_whitelist: signer_form::TRANSFER_TO_WHITELIST.to_string(),
        transfer_to_blacklist: signer_form::TRANSFER_TO_BLACKLIST.to_string(),
        max_single_amount: signer_form::MAX_SINGLE_AMOUNT.to_string(),
        window_seconds: signer_form::WINDOW_SECONDS.to_string(),
        window_max_amount: signer_form::WINDOW_MAX_AMOUNT.to_string(),
        max_signers: signer_form::MAX_SIGNERS.to_string(),
        max_system_fee: signer_form::MAX_SYSTEM_FEE.to_string(),
        max_network_fee: signer_form::MAX_NETWORK_FEE.to_string(),
        signature_window_seconds: signer_form::SIGNATURE_WINDOW_SECONDS.to_string(),
        signature_window_count: signer_form::SIGNATURE_WINDOW_COUNT.to_string(),
        evm_max_gas_price: signer_form::EVM_MAX_GAS_PRICE.to_string(),
        evm_max_gas_limit: signer_form::EVM_MAX_GAS_LIMIT.to_string(),
        evm_method_whitelist: signer_form::EVM_METHOD_WHITELIST.to_string(),
        evm_method_blacklist: signer_form::EVM_METHOD_BLACKLIST.to_string(),
        evm_chain_id: signer_form::EVM_CHAIN_ID.to_string(),
        additional_fields: signer_form::ADDITIONAL_FIELDS.to_string(),
    };
    for name in signer_form::POLICY_FIELDS {
        assert_eq!(
            form.value(name),
            name,
            "the control named {name} read another field's text"
        );
    }
    let unique = signer_form::POLICY_FIELDS
        .iter()
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        unique.len(),
        signer_form::POLICY_FIELDS.len(),
        "a field name is listed twice, so one control is never checked"
    );
}

#[test]
fn signer_tabs_default_closed_and_accept_only_known_sections() {
    assert_eq!(SignerTab::from_query(None), SignerTab::Overview);
    assert_eq!(SignerTab::from_query(Some("tab=keys")), SignerTab::Keys);
    assert_eq!(
        SignerTab::from_query(Some("flash=done&tab=callers")),
        SignerTab::Callers
    );
    assert_eq!(SignerTab::from_query(Some("tab=audit")), SignerTab::Audit);
    assert_eq!(
        SignerTab::from_query(Some("tab=private-keys")),
        SignerTab::Overview
    );
}

#[test]
fn signer_tab_navigation_marks_one_current_section() {
    let markup = tabs(SignerTab::Callers);
    assert_eq!(markup.matches(r#"aria-current="page""#).count(), 1);
    for tab in ["overview", "keys", "callers", "audit"] {
        assert!(markup.contains(&format!("/signer?tab={tab}")), "{markup}");
    }
}

#[test]
fn caller_forms_use_document_unique_ids() {
    let markup = format!(
        "{}{}",
        overview::new_caller_form(&[]),
        overview::new_workload_caller_form(&[])
    );
    let ids = markup
        .split(r#" id=""#)
        .skip(1)
        .filter_map(|tail| tail.split('"').next())
        .collect::<Vec<_>>();
    let unique = ids
        .iter()
        .copied()
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(ids.len(), unique.len(), "duplicate ids in {markup}");
    assert!(unique.contains("bearer-caller-label"));
    assert!(unique.contains("workload-caller-label"));
}

#[test]
fn caller_rotation_and_deletion_require_review_pages() {
    let caller = Caller {
        id: "relay-primary".to_string(),
        label: "Primary relay".to_string(),
        auth_mode: Some("bearer".to_string()),
        workload_public_key: None,
        workload_subject: None,
        key_grant: Grant::any(),
        capabilities: vec!["sign".to_string()],
        allowed_origins: Vec::new(),
        created_at_unix: 1,
        disabled: false,
        additional_fields: Default::default(),
    };
    let rotate = caller::confirmation_body("", &caller, caller::CallerAction::Rotate);
    let delete = caller::confirmation_body("", &caller, caller::CallerAction::Delete);
    assert!(rotate.contains(r#"action="/signer/callers/relay-primary/rotate""#));
    assert!(rotate.contains("current bearer token stops working immediately"));
    assert!(delete.contains(r#"action="/signer/callers/relay-primary/delete""#));
    assert!(delete.contains("permanently revokes the caller"));
    assert!(rotate.contains(r#"class="danger""#));
    assert!(delete.contains(r#"class="danger""#));
}

#[test]
fn signer_audit_panel_renders_tx_id_and_filters_rows() {
    use crate::signer_client::{AuditRow, KeyPublic};

    let keys = vec![KeyPublic {
        key_id: "key-consensus-1".to_string(),
        label: "Consensus Key".to_string(),
        network: "private".to_string(),
        network_magic: None,
        chain_family: Some("neo_n3".to_string()),
        chain_id: None,
        public_key: "03aaaa".to_string(),
        script_hash: "0x1111".to_string(),
        address: "N1111".to_string(),
        verification_script: "0c21".to_string(),
        signing_enabled: true,
        additional_fields: Default::default(),
    }];
    let rows = vec![
        AuditRow {
            id: 1,
            recorded_at_unix: 1_760_000_000,
            action: "sign_tx".to_string(),
            outcome: "allowed".to_string(),
            caller_id: Some("caller-1".to_string()),
            key_id: Some("key-consensus-1".to_string()),
            tx_id: Some("0xdeadbeef123456".to_string()),
            reason: None,
            detail: Some("vote cast".to_string()),
            origin: Some("http://127.0.0.1:8080".to_string()),
        },
        AuditRow {
            id: 2,
            recorded_at_unix: 1_760_000_100,
            action: "sign_raw".to_string(),
            outcome: "refused".to_string(),
            caller_id: Some("caller-2".to_string()),
            key_id: Some("key-other".to_string()),
            tx_id: Some("0xcafebabe9999".to_string()),
            reason: Some("raw_disabled".to_string()),
            detail: None,
            origin: None,
        },
    ];

    let all_html = overview::audit_panel(&rows, &keys, &[], &overview::AuditFilter::default());
    assert!(all_html.contains("Tx ID"));
    assert!(all_html.contains("0xdeadbeef123456"));
    assert!(all_html.contains("0xcafebabe9999"));

    let filter = overview::AuditFilter::from_query(Some(
        "tab=audit&outcome=allowed&key=key-consensus-1&q=deadbeef",
    ));
    let filtered_html = overview::audit_panel(&rows, &keys, &[], &filter);
    assert!(filtered_html.contains("0xdeadbeef123456"));
    assert!(!filtered_html.contains("0xcafebabe9999"));
}

#[test]
fn signer_audit_panel_reports_unknown_filters_and_keeps_deleted_key_history() {
    use crate::signer_client::{AuditRow, KeyPublic};

    let keys = vec![KeyPublic {
        key_id: "key-consensus-1".to_string(),
        label: "Consensus Key".to_string(),
        network: "private".to_string(),
        network_magic: None,
        chain_family: Some("neo_n3".to_string()),
        chain_id: None,
        public_key: "03aaaa".to_string(),
        script_hash: "0x1111".to_string(),
        address: "N1111".to_string(),
        verification_script: "0c21".to_string(),
        signing_enabled: true,
        additional_fields: Default::default(),
    }];
    let rows = vec![
        AuditRow {
            id: 1,
            recorded_at_unix: 1_760_000_000,
            action: "sign_tx".to_string(),
            outcome: "allowed".to_string(),
            caller_id: None,
            key_id: Some("key-consensus-1".to_string()),
            tx_id: Some("0xdeadbeef123456".to_string()),
            reason: None,
            detail: None,
            origin: None,
        },
        AuditRow {
            id: 2,
            recorded_at_unix: 1_760_000_100,
            action: "sign_raw".to_string(),
            outcome: "refused".to_string(),
            caller_id: None,
            key_id: Some("key-deleted-old".to_string()),
            tx_id: Some("0xcafebabe9999".to_string()),
            reason: None,
            detail: None,
            origin: None,
        },
    ];

    let unknown_outcome = overview::AuditFilter {
        outcome: "bogus".to_string(),
        key: String::new(),
        q: String::new(),
    };
    let outcome_html = overview::audit_panel(&rows, &keys, &[], &unknown_outcome);
    assert!(
        outcome_html.contains(
            "outcome filter &#39;bogus&#39; is not one this build knows (allowed, refused, failed)"
        ),
        "an unknown outcome filter must be reported: {outcome_html}"
    );
    assert!(!outcome_html.contains("0xdeadbeef123456"));

    let unknown_key = overview::AuditFilter {
        outcome: String::new(),
        key: "nope".to_string(),
        q: String::new(),
    };
    let key_html = overview::audit_panel(&rows, &keys, &[], &unknown_key);
    assert!(
        key_html.contains("key filter &#39;nope&#39; matches no key this signer service reports"),
        "an unknown key filter must be reported: {key_html}"
    );

    let deleted_key = overview::AuditFilter {
        outcome: String::new(),
        key: "key-deleted-old".to_string(),
        q: String::new(),
    };
    let history_html = overview::audit_panel(&rows, &keys, &[], &deleted_key);
    assert!(
        history_html.contains("0xcafebabe9999"),
        "history for a deleted key stays reachable: {history_html}"
    );
    assert!(!history_html.contains("matches no key"));
}
