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

#[cfg(test)]
mod backoff_tests;
