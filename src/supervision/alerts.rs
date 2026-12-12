//! Alert dispatch has its own worker so a provider timeout does not hold
//! the watchdog or the federation sampler.
use super::state::EngineState;
use crate::alerts::dispatch_webhook;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |v| v.as_secs())
}

pub(super) fn route_alerts(state: &EngineState) {
    if let Err(e) = dispatch(state) {
        log::warn!("Could not finish alert dispatch: {e}");
    }
}

fn dispatch(state: &EngineState) -> anyhow::Result<()> {
    let repo = &state.repository;
    if let Some(claim) = repo.claim_alert(now())? {
        let mut retry = None;
        let report = dispatch_webhook(
            &claim.policy,
            &claim.event,
            env!("CARGO_PKG_VERSION"),
            &mut retry,
        );
        repo.finish_alert(&claim, report, retry, now())?;
    }
    Ok(())
}
