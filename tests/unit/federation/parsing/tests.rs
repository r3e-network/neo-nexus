use super::*;

fn counts(
    total: Option<u64>,
    running: Option<u64>,
    syncing: Option<u64>,
    errors: Option<u64>,
) -> ParsedRemoteStatus {
    ParsedRemoteStatus {
        total_nodes: total,
        running_nodes: running,
        syncing_nodes: syncing,
        error_nodes: errors,
        total_blocks: None,
        total_peers: None,
    }
}

/// A count a peer did not publish is not a count of zero. Reading a missing
/// `errorNodes` as "no errors" badged a peer healthy on the strength of a field
/// it never sent, which is the same mistake as reading one running node as a
/// healthy fleet.
#[test]
fn a_peer_that_withholds_a_count_has_not_said_it_is_zero() {
    let all_up = counts(Some(4), Some(4), Some(0), Some(0));
    assert_eq!(remote_probe_status(&all_up), RemoteProbeStatus::Healthy);

    let without_errors = counts(Some(4), Some(4), Some(0), None);
    assert_eq!(
        remote_probe_status(&without_errors),
        RemoteProbeStatus::Degraded
    );

    let without_syncing = counts(Some(4), Some(4), None, Some(0));
    assert_eq!(
        remote_probe_status(&without_syncing),
        RemoteProbeStatus::Degraded
    );

    let without_running = counts(Some(4), None, Some(0), Some(0));
    assert_eq!(
        remote_probe_status(&without_running),
        RemoteProbeStatus::Degraded
    );

    // An empty workspace has no node that could be catching up or in error, so
    // a count it did not publish describes nothing that is missing.
    let empty = counts(Some(0), Some(0), None, Some(0));
    assert_eq!(remote_probe_status(&empty), RemoteProbeStatus::Healthy);
}

/// The journalled line has to say what was not published. Rendering it as zero
/// told an operator a peer had no errors and no blocks on the strength of
/// fields it never sent.
#[test]
fn an_unpublished_count_is_written_as_unknown() {
    let partial = counts(Some(4), None, None, None);
    let message = format_remote_probe_message("peer", remote_probe_status(&partial), &partial);
    assert!(message.contains("unknown/4 running"), "{message}");
    assert!(message.contains("unknown errors"), "{message}");
    assert!(message.contains("unknown blocks"), "{message}");
    assert!(message.contains("syncing unknown"), "{message}");
    assert!(!message.contains("0 errors"), "{message}");

    let complete = counts(Some(4), Some(4), Some(2), Some(0));
    let message = format_remote_probe_message("peer", remote_probe_status(&complete), &complete);
    assert!(message.contains("4/4 running"), "{message}");
    assert!(message.contains("0 errors"), "{message}");
    assert!(message.contains("2 syncing"), "{message}");
}
