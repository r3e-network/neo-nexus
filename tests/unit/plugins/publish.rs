use super::*;
use std::io::{Error, ErrorKind};
use std::path::Path;

/// A publish that failed and then could not put the previous package back
/// reported only the publish failure, leaving the operator to find the target
/// directory missing with nothing saying where the old package went.
#[test]
fn a_failed_restore_says_where_the_previous_package_is() {
    let staging = Path::new("control/staging/pkg-1");
    let target = Path::new("Plugins/MyPlugin");
    let backup = Path::new("control/replace-backups/pkg-1");

    let stranded = publish_failure(
        Error::new(ErrorKind::PermissionDenied, "staging is held open"),
        staging,
        target,
        backup,
        Some(Err(Error::new(
            ErrorKind::PermissionDenied,
            "target is held open",
        ))),
    );
    let stranded_text = format!("{stranded:#}");
    assert!(
        stranded_text.contains("failed to publish plugin package"),
        "{stranded_text}"
    );
    assert!(
        stranded_text.contains("could not be put back"),
        "{stranded_text}"
    );
    assert!(
        stranded_text.contains("target is held open"),
        "{stranded_text}"
    );
    assert!(
        stranded_text.contains(&backup.display().to_string()),
        "{stranded_text}"
    );

    let restored = publish_failure(
        Error::new(ErrorKind::PermissionDenied, "staging is held open"),
        staging,
        target,
        backup,
        Some(Ok(())),
    );
    let restored_text = format!("{restored:#}");
    assert!(restored_text.contains("was put back"), "{restored_text}");
    assert!(
        !restored_text.contains("could not be put back"),
        "{restored_text}"
    );

    let fresh = publish_failure(
        Error::new(ErrorKind::PermissionDenied, "staging is held open"),
        staging,
        target,
        backup,
        None,
    );
    let fresh_text = format!("{fresh:#}");
    assert!(
        fresh_text.contains("failed to publish plugin package"),
        "{fresh_text}"
    );
    assert!(!fresh_text.contains("put back"), "{fresh_text}");
}
