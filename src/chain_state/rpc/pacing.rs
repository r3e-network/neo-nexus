//! Per-operation backpressure for read-only calls. A busy endpoint must not
//! throttle its witness or cause a burst of retries at each remaining height.
use super::ChainQueryError;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Pacing(Mutex<HashMap<String, Pause>>);

#[derive(Clone, Copy)]
struct Pause {
    since: Instant,
    delay: Duration,
    exhausted: bool,
}

impl Pacing {
    pub(super) fn run<T>(
        &self,
        endpoint: &str,
        timeout: Duration,
        mut read: impl FnMut(Duration) -> Result<T, ChainQueryError>,
    ) -> Result<T, ChainQueryError> {
        let started = Instant::now();
        let mut attempt = 0;
        loop {
            let pause = self
                .0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(endpoint)
                .copied();
            if let Some(p) = pause {
                let wait = p.delay.saturating_sub(p.since.elapsed());
                if p.exhausted || wait >= timeout.saturating_sub(started.elapsed()) {
                    return Err(ChainQueryError::RateLimited {
                        retry_after: Some(wait),
                    });
                }
                if !wait.is_zero() {
                    std::thread::sleep(wait);
                }
            }
            let remaining = timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                return Err(ChainQueryError::Unreachable(
                    "RPC read deadline exceeded".into(),
                ));
            }
            let result = read(remaining);
            if let Err(ChainQueryError::RateLimited { retry_after }) = &result {
                // Retry only explicit throttling. Respect a longer HTTP Retry-After,
                // even if it exceeds this operation's remaining budget.
                let delay = retry_after
                    .unwrap_or_default()
                    .max(Duration::from_millis(40 << attempt));
                let exhausted = attempt >= 3;
                self.0.lock().unwrap_or_else(|e| e.into_inner()).insert(
                    endpoint.to_owned(),
                    Pause {
                        since: Instant::now(),
                        delay,
                        exhausted,
                    },
                );
                if !exhausted {
                    attempt += 1;
                    continue;
                }
            } else if pause.is_some() {
                // After a throttle, spread the remaining reads over time.
                if let Some(p) = self
                    .0
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get_mut(endpoint)
                {
                    p.since = Instant::now();
                    p.delay = Duration::from_millis(25);
                }
            }
            return result;
        }
    }
}
