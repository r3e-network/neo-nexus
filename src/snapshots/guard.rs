//! One apply at a time, in this process.
//!
//! A staging directory is named after the snapshot alone, and the publish it
//! feeds writes into a directory the node owns. Two applies that overlap — a
//! double click, two operators, a retry that arrives while the first is still
//! unpacking — reset each other's staging tree and publish over each other's
//! entries, and neither result says so.
//!
//! The lock is process-wide rather than keyed by node. An apply takes minutes,
//! so a keyed lock would be nicer, but the key set is unbounded and a lock map
//! that grows forever is a worse trade than a queue in front of work that is
//! rare and already heavy. Two applies to two different nodes now wait for
//! each other; neither can corrupt the other.

use std::sync::{Mutex, MutexGuard};

static APPLY: Mutex<()> = Mutex::new(());

/// Held for the whole of an apply, from the first check to the manifest.
pub(in crate::snapshots) fn apply_guard() -> MutexGuard<'static, ()> {
    APPLY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
