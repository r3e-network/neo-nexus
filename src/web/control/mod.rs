//! Controls from the browser. Node lifecycle delegates to the supervision
//! engine, so a start from the page and a start from the watchdog are the same
//! code path against the same supervisor; policy forms do the same for settings.
//! Handlers answer with a redirect carrying a flash message, so every control is
//! a plain form post that works without JavaScript.

mod maintenance;
mod node;
mod settings;

mod artifacts;

mod release;

use axum::response::{IntoResponse, Response};

pub use artifacts::{
    check_workspace_integrity, download_support_bundle, export_readiness_report,
    export_support_bundle, reconcile_all_configs, reconcile_node_config,
};
pub use maintenance::{
    apply_snapshot, clear_logs, clear_node_logs, handle_backup_export, handle_backup_import,
    BackupImportForm, ClearLogsForm,
};
pub use node::{
    batch_node_action, node_restart, node_start, node_stop, prepare_node_runtime_root,
    rebind_node_runtime, smoke_test_node, toggle_restart_hold, update_node_labels,
    update_node_network, update_node_peers, NodeLabelsForm, NodeNetworkForm, NodePeersForm,
    RebindRuntimeForm,
};
pub use release::{verify_release_package, ReleaseVerifyForm};
pub use settings::{
    preview_alert_routing, save_alert_routing, save_density, save_federation_monitor,
    save_rpc_health_monitor, save_runtime_upgrade_policy, save_watchdog, AlertRoutingForm,
    DensityForm, MonitorForm, RuntimeUpgradeForm, WatchdogForm,
};

/// Dropping a read request cancels its queued work. Tokio lets a blocking
/// closure that already started finish. Never use this for a mutation.
pub(crate) async fn blocking_read(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    read_task(work).await.unwrap_or_else(std::convert::identity)
}

/// The same cancellation boundary for read snapshots followed by async dispatch.
pub(crate) async fn read_task<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Response> {
    struct PendingRead<T>(tokio::task::JoinHandle<T>);
    impl<T> Drop for PendingRead<T> {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let mut task = PendingRead(tokio::task::spawn_blocking(work));
    (&mut task.0).await.map_err(|_| {
        (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "The requested snapshot is unavailable. Please reload.",
        )
            .into_response()
    })
}

#[cfg(test)]
#[path = "../../../tests/unit/web/blocking_read.rs"]
mod blocking_read_tests;

/// Run blocking work off the async executor.
///
/// Exporting a support bundle, writing a backup archive, clearing the log
/// directory and hashing a workspace all take file-system time that has no
/// await point in it. Calling them straight from an `async fn` pins a Tokio
/// worker thread for the whole operation, and the server serves every other
/// request from a fixed pool of those threads — so one operator pressing
/// "Export bundle" could stall the console for everyone else while it ran.
///
/// The work moves to the blocking pool and only the response comes back.
pub(crate) async fn blocking<F>(work: F) -> Response
where
    F: FnOnce() -> Response + Send + 'static,
{
    match tokio::task::spawn_blocking(work).await {
        Ok(response) => response,
        // The only way to get here is a panic inside the operation. Say so
        // rather than implying the request did nothing.
        Err(error) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            format!("the operation did not complete: {error}"),
        )
            .into_response(),
    }
}
