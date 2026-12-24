//! Utility modules for shared functionality across the Node Manager

pub mod artifact;
pub mod backoff;
pub mod url_guard;

/// The JSON and metrics readers never request ranges. Check every type
/// declaration, including repeated headers combined by a proxy. Some services
/// omit a type or send plain text. Each reader still validates its own body.
pub(crate) fn data_headers_allow_parsing(response: &ureq::Response) -> bool {
    response.header("Content-Range").is_none()
        && response
            .all("Content-Type")
            .into_iter()
            .flat_map(|types| types.split(','))
            .all(|item| {
                let mime = item.split_once(';').map_or(item, |(mime, _)| mime).trim();
                !mime.eq_ignore_ascii_case("text/html")
                    && !mime.eq_ignore_ascii_case("application/xhtml+xml")
            })
}

/// A gateway limit ends this probe only. Ordinary method errors and a
/// service failure without a positive delay leave independent reads usable.
pub(crate) fn pause_rpc_probe(response: &ureq::Response) -> bool {
    rpc_probe_pause(response).is_some()
}

/// Only an explicit delay in seconds can postpone another automatic round.
/// A plain 429 still ends the current pass, with no additional waiting.
pub(crate) fn rpc_probe_pause(response: &ureq::Response) -> Option<std::time::Duration> {
    let status = response.status();
    if !matches!(status, 429 | 503) {
        return None;
    }
    let seconds = response
        .header("Retry-After")
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or_default();
    (status == 429 || seconds > 0).then(|| std::time::Duration::from_secs(seconds))
}

#[cfg(test)]
mod backoff_tests;
