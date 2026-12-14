use super::*;

/// A failure the monitor must never describe as "waiting to retry".
///
/// `snapshot` refuses three permanent states: no local block cache at all, no
/// rows for this network, and a target that is not in the cache. Each returns
/// the same error on every later round, so the typed marker is what lets the
/// monitor tell the operator to stop the job instead of promising progress
/// that cannot arrive.
#[test]
fn a_permanent_snapshot_failure_is_typed_as_unrecoverable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = Repository::open(dir.path().join("workspace.db"))?;

    let missing = snapshot(&repo, 7, None).expect_err("no local block cache");
    assert!(missing.downcast_ref::<Unrecoverable>().is_some());
    assert_eq!(missing.to_string(), "尚无可补验的本地区块。");

    // An empty cache file is just as permanent: this network has no rows, and
    // no amount of retrying will put the target height there.
    writer(&repo)?;
    let empty = snapshot(&repo, 7, None).expect_err("no rows for this network");
    assert!(empty.downcast_ref::<Unrecoverable>().is_some());
    assert_eq!(empty.to_string(), "该网络暂无缓存。");
    Ok(())
}
