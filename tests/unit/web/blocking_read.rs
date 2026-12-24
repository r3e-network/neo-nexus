use super::*;
use std::{
    future::Future,
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc, Arc,
    },
    task::{Context, Waker},
    time::Duration,
};

#[test]
fn cancelled_snapshot_reads_leave_no_backlog_and_the_next_read_recovers() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (ready, started) = tokio::sync::oneshot::channel();
        let (release, wait) = mpsc::channel();
        let busy = tokio::task::spawn_blocking(move || {
            ready.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5)).unwrap();
        });
        started.await.unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        for _ in 0..12 {
            let counter = attempts.clone();
            let mut read = Box::pin(blocking_read(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                "obsolete".into_response()
            }));
            assert!(read
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending());
            drop(read);
        }
        release.send(()).unwrap();
        busy.await.unwrap();
        let response = blocking_read(|| "current".into_response()).await;
        assert!(response.status().is_success());
        assert_eq!(attempts.load(Ordering::SeqCst), 0);
    });
}
