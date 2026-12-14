use super::*;
use std::fs;
use std::io::{Error, ErrorKind};

fn installation_with(binary_path: PathBuf) -> RuntimeInstallation {
    RuntimeInstallation {
        package_id: "pkg".to_string(),
        label: "neo-rs".to_string(),
        node_type: NodeType::NeoRs,
        version: "0.9.1".to_string(),
        platform: RuntimePlatform::current(),
        binary_path,
        sha256: "b".repeat(64),
        signature_verified: false,
        signer_public_key: None,
        bytes: 4,
        installed_at_unix: 1_800_000_000,
    }
}

/// Only NotFound says a binary is missing: a path of the wrong kind and a
/// failed check are different answers, and the badge must not call either of
/// them missing.
#[test]
fn a_runtime_binary_state_distinguishes_absence_wrong_kind_and_unreadable() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("neo-rs");
    fs::write(&file, b"bin").unwrap();
    let directory = temp.path().join("neo-rs-directory");
    fs::create_dir(&directory).unwrap();

    let present = installation_with(file).binary_state();
    assert_eq!(present, RuntimeBinaryState::Present);
    assert!(present.is_present());
    assert_eq!(present.label(), "on disk");

    let missing = installation_with(temp.path().join("not-there")).binary_state();
    assert_eq!(missing, RuntimeBinaryState::Missing);
    assert!(missing.is_missing());
    assert_eq!(missing.label(), "missing on disk");

    let wrong_kind = installation_with(directory).binary_state();
    assert_eq!(
        wrong_kind,
        RuntimeBinaryState::NotRegularFile { directory: true }
    );
    assert!(!wrong_kind.is_present());
    assert!(!wrong_kind.is_missing());
    assert_eq!(wrong_kind.label(), "path is a directory");
    assert_eq!(
        RuntimeBinaryState::NotRegularFile { directory: false }.label(),
        "path is not a regular file"
    );

    let unreadable =
        classify_runtime_binary(Err(Error::new(ErrorKind::PermissionDenied, "denied")));
    assert_eq!(
        unreadable,
        RuntimeBinaryState::Unreadable {
            error: "denied".to_string()
        }
    );
    assert!(unreadable.label().contains("could not be read"));
    assert!(unreadable.label().contains("denied"));
}
