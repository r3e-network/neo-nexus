//! Tests for committee sidecar process specification generation

use std::path::Path;

use crate::private_network::{
    committee_sidecar_process, deployment_sidecar_processes, DeploymentCommitteeManifest,
    DeploymentCommitteeSignerManifest, SignerCommandPlan,
};

fn valid_plan() -> SignerCommandPlan {
    SignerCommandPlan {
        execution_policy: "argv-no-shell".to_string(),
        binary: "neo-signer".to_string(),
        arguments: vec!["--port".to_string(), "20333".to_string()],
    }
}

#[test]
fn committee_sidecar_process_builds_spec_from_plan() {
    let root = Path::new("/srv/launch-pack");
    let sidecar = committee_sidecar_process(
        root,
        "committee-signer-1",
        "03abc",
        None,
        None,
        &valid_plan(),
    )
    .expect("valid plan produces a sidecar spec");

    assert_eq!(sidecar.signer_label, "committee-signer-1");
    assert_eq!(sidecar.public_key, "03abc");
    assert_eq!(sidecar.process.id, "signer:committee-signer-1");
    assert_eq!(sidecar.process.args, vec!["--port", "20333"]);
    assert!(
        sidecar
            .log_path
            .ends_with("committee-signer-1.supervisor.log"),
        "log path should be labelled per signer: {}",
        sidecar.log_path.display()
    );
}

#[test]
fn committee_sidecar_process_carries_wallet_and_endpoint_metadata() {
    let root = Path::new("/srv/launch-pack");
    let sidecar = committee_sidecar_process(
        root,
        "committee-signer-2",
        "02def",
        Some("wallets/c2.json".into()),
        Some("http://127.0.0.1:9000".to_string()),
        &valid_plan(),
    )
    .expect("valid plan produces a sidecar spec");

    assert_eq!(
        sidecar.wallet_path.as_deref(),
        Some(Path::new("wallets/c2.json"))
    );
    assert_eq!(
        sidecar.signer_endpoint.as_deref(),
        Some("http://127.0.0.1:9000")
    );
}

/// A signer that declares a sidecar command but carries no argv plan cannot be
/// started from this report. Dropping it reported a pack that needs sidecars as
/// one that needs none, while `--validate-launch-pack` fails the same state.
#[test]
fn a_signer_with_a_command_but_no_plan_is_not_reported_as_no_sidecars() {
    let signer = DeploymentCommitteeSignerManifest {
        label: "committee-signer-1".to_string(),
        public_key: "03abc".to_string(),
        wallet_path: None,
        signer_endpoint: None,
        signer_command_template: None,
        signer_command: Some("neo-signer --port 20333".to_string()),
        signer_command_plan: None,
    };
    let committee = DeploymentCommitteeManifest {
        signer_count: 1,
        wallet_reference_count: 0,
        endpoint_reference_count: 0,
        sidecar_command_count: 1,
        public_keys: vec!["03abc".to_string()],
        secret_material_policy: String::new(),
        preflight_policy: String::new(),
        signers: vec![signer],
    };

    let error = deployment_sidecar_processes(Path::new("/srv/launch-pack"), &committee)
        .expect_err("a declared sidecar without a plan cannot be started");
    assert!(
        error.to_string().contains("no argv execution plan"),
        "unexpected error: {error}"
    );

    // A signer that declares no command at all is simply not a sidecar.
    let mut quiet = committee.clone();
    quiet.signers[0].signer_command = None;
    quiet.sidecar_command_count = 0;
    assert!(
        deployment_sidecar_processes(Path::new("/srv/launch-pack"), &quiet)
            .expect("no command means no sidecar")
            .is_empty()
    );
}

#[test]
fn committee_sidecar_process_rejects_invalid_execution_policy() {
    let root = Path::new("/srv/launch-pack");
    let mut plan = valid_plan();
    plan.execution_policy = "shell".to_string();
    let result = committee_sidecar_process(root, "signer", "03abc", None, None, &plan);
    assert!(
        result.is_err(),
        "non-argv execution policy must be rejected"
    );
}
