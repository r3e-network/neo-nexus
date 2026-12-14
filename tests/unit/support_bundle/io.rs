use std::io::{Error, ErrorKind};
use std::path::Path;

use anyhow::Result;

use super::{bundle_entry_kind, BundleEntryKind};

#[test]
fn a_bundle_entry_that_cannot_be_inspected_is_not_dropped_from_the_archive() -> Result<()> {
    let missing = bundle_entry_kind(
        Path::new("bundle/logs/node.log"),
        Err(Error::from(ErrorKind::NotFound)),
    )?;
    assert!(matches!(missing, BundleEntryKind::Skip));

    let error = bundle_entry_kind(
        Path::new("bundle/logs/node.log"),
        Err(Error::new(ErrorKind::PermissionDenied, "access denied")),
    )
    .err()
    .map(|error| format!("{error:#}"))
    .unwrap_or_default();
    assert!(
        error.contains("could not be inspected"),
        "unexpected error: {error}"
    );
    assert!(error.contains("access denied"), "unexpected error: {error}");
    Ok(())
}
