use super::*;
use std::io::{Error, ErrorKind};

/// Only NotFound says an input file is missing: a path that exists as another
/// kind and a metadata read that failed are different answers.
#[test]
fn require_existing_file_distinguishes_absence_wrong_kind_and_unreadable() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("neonexus.db");
    fs::write(&file, b"sqlite").unwrap();

    assert!(
        require_existing_file(
            fs::metadata(&file),
            "workspace database neonexus.db",
            "neonexus.db",
        )
        .is_ok(),
        "a regular file passes"
    );

    let missing = require_existing_file(
        Err(Error::new(ErrorKind::NotFound, "not found")),
        "workspace database missing.db",
        "neonexus.db",
    )
    .unwrap_err()
    .to_string();
    assert!(missing.contains("does not exist"), "{missing}");

    let wrong_kind = require_existing_file(
        fs::metadata(temp.path()),
        "workspace database plugins",
        "neonexus.db",
    )
    .unwrap_err()
    .to_string();
    assert!(wrong_kind.contains("is not a regular file"), "{wrong_kind}");
    assert!(!wrong_kind.contains("does not exist"), "{wrong_kind}");

    let unreadable = require_existing_file(
        Err(Error::new(ErrorKind::PermissionDenied, "denied")),
        "workspace database locked.db",
        "neonexus.db",
    )
    .unwrap_err()
    .to_string();
    assert!(
        unreadable.contains("could not be inspected"),
        "{unreadable}"
    );
    assert!(unreadable.contains("denied"), "{unreadable}");
    assert!(!unreadable.contains("does not exist"), "{unreadable}");
}
