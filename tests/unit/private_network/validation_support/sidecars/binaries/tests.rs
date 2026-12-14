use std::path::{Path, PathBuf};

use super::{
    lookup::{candidate_on_path, signer_path_candidate_names_from_pathext},
    signer_sidecar_process_binary_path,
};

#[test]
fn sidecar_process_binary_path_keeps_path_lookup_commands_unresolved() {
    let root = Path::new("/tmp/private-pack");

    assert_eq!(
        signer_sidecar_process_binary_path(root, "neo-signer"),
        PathBuf::from("neo-signer")
    );
    assert_eq!(
        signer_sidecar_process_binary_path(root, "signer-bin/neo-signer"),
        root.join("signer-bin").join("neo-signer")
    );
}

#[test]
fn windows_candidate_names_append_pathext_for_extensionless_binary() {
    let names = signer_path_candidate_names_from_pathext(Path::new("neo-signer"), ".EXE;.CMD");

    assert_eq!(
        names,
        [
            PathBuf::from("neo-signer"),
            PathBuf::from("neo-signer.EXE"),
            PathBuf::from("neo-signer.CMD"),
        ]
    );
}

#[test]
fn windows_candidate_names_keep_explicit_extension() {
    let names = signer_path_candidate_names_from_pathext(Path::new("neo-signer.exe"), ".EXE;.CMD");

    assert_eq!(names, [PathBuf::from("neo-signer.exe")]);
}

#[test]
fn a_path_candidate_that_cannot_be_inspected_is_not_called_missing() {
    let missing = candidate_on_path(
        Path::new("path/dir/neo-signer"),
        Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
    )
    .expect("NotFound is a normal miss");
    assert!(!missing);

    let error = candidate_on_path(
        Path::new("path/dir/neo-signer"),
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "access denied",
        )),
    )
    .err()
    .map(|error| format!("{error:#}"))
    .unwrap_or_default();
    assert!(
        error.contains("could not be inspected"),
        "unexpected error: {error}"
    );
    assert!(error.contains("access denied"), "unexpected error: {error}");

    let dir = tempfile::tempdir().expect("tempdir");
    let candidate = dir.path().join("neo-signer");
    std::fs::write(&candidate, b"binary").expect("write candidate");
    let found =
        candidate_on_path(&candidate, std::fs::metadata(&candidate)).expect("inspect candidate");
    assert!(found);
}
