use super::*;
use std::io::{Error, ErrorKind};

/// A package directory whose stat failed for a reason other than NotFound
/// used to be rendered as one that is not on disk, on the confirmation page
/// that decides whether deleting it is a real deletion.
#[test]
fn a_failed_package_stat_does_not_read_as_an_absent_package() {
    let denied = Error::new(ErrorKind::PermissionDenied, "access is denied");
    let label = package_presence_label(Err(denied));
    assert!(label.contains("could not be read"), "{label}");
    assert!(!label.contains("will be refused"), "{label}");

    let missing = Error::new(ErrorKind::NotFound, "missing");
    assert_eq!(
        package_presence_label(Err(missing)),
        "no — the removal will be refused rather than reported as done"
    );
    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(
        package_presence_label(std::fs::symlink_metadata(dir.path())),
        "yes"
    );
}
