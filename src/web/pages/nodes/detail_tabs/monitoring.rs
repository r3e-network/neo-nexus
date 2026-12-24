//! The monitoring tab: resource history, RPC health and chain height.

use crate::{
    core::{node::NodeConfig, node_health::NodeChainView},
    logs::LogReader,
    rpc_health::RpcHealthRecord,
    supervisor::log_path_for,
    web::{html, WebState},
};

/// What a figure reads when the workspace has not taken that measurement.
///
/// A node manager is read during an incident, so every number on it has to be
/// either a measurement or visibly absent. There is no third option where a
/// plausible constant stands in — that is what ends an investigation early.
const NOT_MEASURED: &str = "not measured";

fn expiry(ttl: u64) -> String {
    format!(r#" data-sample-ttl="{ttl}""#)
}

/// Tab 3: Monitoring & Node Telemetry
pub(crate) fn render_tab_monitoring(
    state: &WebState,
    node: &NodeConfig,
    history: &[RpcHealthRecord],
    chain: Option<&crate::core::node_health::NodeChainDetail>,
    now: u64,
    last_process_change: Option<u64>,
) -> String {
    let enc_id = html::urlencoding_lite(&node.id);
    let view = chain.map(|detail| &detail.view);
    let process = state
        .metrics()
        .latest_node_process(node, now, last_process_change);
    let (cpu_load, mem_usage, process_stamp, process_expiry) = match process {
        Some((at, row)) => (
            format!("{:.1}%", row.cpu_usage_percent),
            crate::core::operations::format_bytes(row.memory_bytes),
            format!("Recorded {}", crate::web::time::iso8601(at)),
            expiry(crate::metrics::PROCESS_MAX_AGE - (now - at) + 1),
        ),
        None => (
            NOT_MEASURED.to_owned(),
            NOT_MEASURED.to_owned(),
            "No fresh sample for this process.".to_owned(),
            String::new(),
        ),
    };
    let reading = crate::web::node_diagnosis::detail_reading(node, chain, now, last_process_change);
    let (latest_block, latency, chain_stamp, chain_expiry, comparison) = match &reading {
        Ok(row) => (
            crate::web::node_diagnosis::block_index(node, row.sample)
                .map_or_else(|| NOT_MEASURED.to_owned(), |n| n.to_string()),
            row.sample
                .head_latency_ms
                .map_or_else(|| NOT_MEASURED.to_owned(), |ms| format!("{ms} ms")),
            format!(
                "Recorded {}",
                crate::web::time::iso8601(row.sample.sampled_at_unix)
            ),
            expiry(row.ttl),
            if let Some(notice) = crate::web::node_diagnosis::count_notice(node, row.sample) {
                notice.to_owned()
            } else if row.sample.observed_magic.value().is_some() || row.earlier_match_age.is_some()
            {
                height_detail(view)
            } else {
                "Network identity unverified. Local reading only.".to_owned()
            },
        ),
        Err(reason) => (
            NOT_MEASURED.to_owned(),
            NOT_MEASURED.to_owned(),
            html::escape(reason),
            String::new(),
            String::new(),
        ),
    };
    let log_path = log_path_for(state.workspace_child_dir("logs"), node);
    let (log_terminal, log_diagnosis_html) = match LogReader::redacted_snapshot(
        &log_path,
        32 * 1024,
    ) {
        Ok(snapshot) => {
            let diag = LogReader::diagnose(&snapshot);
            let diag_badge = match diag.status {
                crate::logs::LogDiagnosisStatus::Critical => "error",
                crate::logs::LogDiagnosisStatus::Warning => "stopped",
                _ => "running",
            };
            let findings = diag
                .findings
                .iter()
                .take(3)
                .map(|finding| {
                    format!(
                        "<li><strong>{}</strong> (line {}): {}</li>",
                        html::escape(&finding.label),
                        finding.line_number,
                        html::escape(&finding.excerpt),
                    )
                })
                .collect::<Vec<_>>()
                .join("");
            let diag_html = format!(
                r#"<div>
                    <span class="badge {diag_badge}">{}</span>
                    <span class="muted">{}</span>
                    {}
                </div>"#,
                html::escape(diag.status.label()),
                html::escape(&diag.summary),
                if findings.is_empty() {
                    String::new()
                } else {
                    format!(r#"<ul>{findings}</ul>"#)
                },
            );
            let terminal = if snapshot.holds_no_complete_line() {
                r#"<div class="muted">The log window read here ends inside a line with no newline yet, so no whole line can be shown. This is not an empty log.</div>"#.to_string()
            } else if snapshot.lines.is_empty() {
                r#"<div class="muted">No active console logs captured yet. Instance log buffer is clean.</div>"#.to_string()
            } else {
                let total_lines = snapshot.lines.len();
                let start_index = total_lines.saturating_sub(12);
                let mut rendered = String::new();
                for (idx, line) in snapshot.lines.iter().enumerate().skip(start_index) {
                    rendered.push_str(&format!(
                        r#"<div class="aws-log-line"><span class="muted log-position">{:>4}</span> {}</div>"#,
                        snapshot.line_number(idx),
                        html::escape(line),
                    ));
                }
                if snapshot.truncated {
                    rendered.push_str(&html::note("Line numbers are relative to the last 32 KiB. The Logs page shows file positions when available."));
                }
                rendered
            };
            (terminal, diag_html)
        }
        Err(_) => (
            html::notice("warn", "Cannot read the runtime log. Check the workspace log directory and read permissions."),
            String::new(),
        ),
    };

    // The chain view already read these rows. Keep the monitored trend on
    // one uninterrupted process and endpoint, with no second history read.
    let instance_chart = match (chain, &reading) {
        (Some(detail), Ok(row)) => {
            let mut samples = std::iter::once(row.sample)
                .chain(&detail.earlier)
                .take_while(|s| {
                    s.node_id == node.id
                        && s.head_ok
                        && s.endpoint == row.sample.endpoint
                        && s.sampled_at_unix <= now
                        && last_process_change.is_none_or(|at| s.sampled_at_unix > at)
                        && crate::web::node_diagnosis::network_compatible(
                            node,
                            s,
                            detail.network.lab_magic,
                        )
                })
                .map(|sample| TrendPoint {
                    sampled_at_unix: sample.sampled_at_unix,
                    index: crate::web::node_diagnosis::block_index(node, sample),
                    head_latency_ms: sample.head_latency_ms,
                })
                .collect::<Vec<_>>();
            let rate = (samples.iter().all(|point| point.index.is_some())
                && samples.len() == detail.earlier.len() + 1)
                .then_some(detail.view.derived.blocks_per_minute)
                .flatten();
            samples.truncate(30);
            sample_history_chart(Ok(samples), rate)
        }
        (None, _) => sample_history_chart(Err(anyhow::anyhow!("no chain view available")), None),
        _ => String::new(),
    };
    let rpc_history_panel = render_rpc_history_table(node, history, now, last_process_change);

    // Read the operator's actual restart policy. The badge here used to read a
    // constant "Watchdog Armed (5 retries/60m)", which disagreed with the
    // policy the Settings page saves and ignored the enabled flag entirely —
    // so it stayed green with automatic restart switched off. The four alarm
    // cards beside it were likewise unconditional: one of them reported
    // "● OK (Lease Valid)" from a function that is handed no signer at all.
    let watchdog_panel = match state.workspace.load_watchdog_policy() {
        Ok(policy) if policy.enabled => format!(
            r#"<div class="panel">
                <strong>Automatic restart</strong>
                <div class="muted">On an unclean exit this node is restarted up to {attempts} times, backing off from {base}s to at most {max}s{jitter}. This is the workspace-wide policy; it is not set per node.</div>
                <div class="muted">The watchdog acts on process exit only. A node that keeps running but stops producing blocks is reported on the Health tab and in the attention queue, but is not restarted automatically — restarting a stalled node is a judgement call, not a reflex.</div>
                <div><a class="btn small" href="/settings">Change restart policy</a></div>
            </div>"#,
            attempts = policy.max_restart_attempts,
            base = policy.base_delay.as_secs(),
            max = policy.max_delay.as_secs(),
            jitter = if policy.jitter_enabled {
                ", with jitter"
            } else {
                ""
            },
        ),
        Ok(_) => format!(
            r#"<div class="panel">
                <strong>Automatic restart is off</strong>
                <div class="muted">{name} will not be restarted automatically if its process exits.</div>
                <div><a class="btn small" href="/settings">Change restart policy</a></div>
            </div>"#,
            name = html::escape(&node.name),
        ),
        Err(error) => html::note(&format!("Restart policy could not be read: {error}")),
    };

    format!(
        r#"<div class="telemetry">
            <div class="section-head">
                <h2>Telemetry</h2>
                <div class="actions">
                    <a href="/api/nodes/{enc_id}/metrics" class="btn small" target="_blank" rel="noopener">Node metrics (JSON)</a>
                    <a href="/monitor?node={enc_id}" class="btn small">Host health</a>
                </div>
            </div>
            <p class="muted">Snapshots for {name}. JSON sync progress is the last matching log record. Its age is unknown.</p>
            <div class="telemetry-grid">
              <section class="panel">
                <h3>Process</h3>
                <div{process_expiry}>
                  <p class="muted">{process_stamp}</p>
                  <dl>
                    <div><dt>Process CPU</dt><dd>{cpu_load}</dd></div>
                    <div><dt>Resident memory</dt><dd>{mem_usage}</dd></div>
                  </dl>
                  <p class="muted">CPU is measured as a share of one core.</p>
                </div>
              </section>
              <section class="panel">
                <h3>Chain</h3>
                <div{chain_expiry}>
                  <p class="muted">{chain_stamp}</p>
                  <dl>
                    <div><dt>Block index</dt><dd>{latest_block}</dd></div>
                    <div><dt>RPC head latency</dt><dd>{latency}</dd></div>
                  </dl>
                  <p class="muted">{height_detail}</p>
                </div>
              </section>
            </div>
            {instance_chart}
            {watchdog_panel}
            {rpc_history_panel}
            <div class="panel">
                <div class="section-head">
                    <div>
                        <div class="actions">
                            <strong>Log snapshot and diagnosis</strong>
                        </div>
                        <div class="muted">Up to 12 recent lines for {name}. Check for sensitive data before sharing.</div>
                    </div>
                    <div class="actions">
                        <a href="/nodes/{enc_id}?tab=tab-monitoring" class="btn small">Refresh</a>
                        <a href="/nodes/{enc_id}/logs/download" class="btn small" download>Download log</a>
                        {clear_log_link}
                        <a href="/logs?node={enc_id}" class="btn small">View Full Logs →</a>
                    </div>
                </div>
                {log_diagnosis_html}
                <div class="aws-log-terminal">
                    {log_terminal}
                </div>
            </div>
        </div>"#,
        enc_id = enc_id,
        clear_log_link = clear_log_href(&enc_id),
        name = html::escape(&node.name),
        cpu_load = cpu_load,
        mem_usage = mem_usage,
        latest_block = html::escape(&latest_block),
        height_detail = html::escape(&comparison),
        latency = latency,
        instance_chart = instance_chart,
        watchdog_panel = watchdog_panel,
        log_terminal = log_terminal,
    )
}

/// What the height beside it is measured against.
///
/// The caption read "Not compared against the network head" because nothing
/// resolved one. A node now has a reference head whenever it shares a chain
/// with another node in this workspace, and says so where it does not.
fn height_detail(view: Option<&NodeChainView>) -> String {
    match view.map(|view| (&view.reference, view.derived.head_lag)) {
        Some((crate::observe::ReferenceHead::Known { source, .. }, Some(0))) => {
            format!("Level with {source}, the highest node on this chain.")
        }
        Some((crate::observe::ReferenceHead::Known { source, .. }, Some(lag))) => {
            format!("{lag} blocks behind {source}, the highest node on this chain.")
        }
        _ => "No usable reference height is available for this chain.".to_string(),
    }
}

struct TrendPoint {
    sampled_at_unix: u64,
    index: Option<u64>,
    head_latency_ms: Option<u32>,
}

fn sample_history_chart(
    history: anyhow::Result<Vec<TrendPoint>>,
    blocks_per_minute: Option<f64>,
) -> String {
    match history {
        Ok(mut samples) => {
            samples.sort_by_key(|s| s.sampled_at_unix);
            render_sample_charts(&samples, blocks_per_minute)
        }
        Err(error) => html::notice(
            "warn",
            &format!(
                "The sampled history for this node could not be read ({error}), so this panel cannot plot block height or latency trends. It does not mean no samples were recorded."
            ),
        ),
    }
}

fn render_sample_charts(samples: &[TrendPoint], blocks_per_minute: Option<f64>) -> String {
    let height_points: Vec<(u64, f64)> = samples
        .iter()
        .filter_map(|s| s.index.map(|height| (s.sampled_at_unix, height as f64)))
        .collect();
    let latency_points: Vec<(u64, f64)> = samples
        .iter()
        .filter_map(|s| {
            s.head_latency_ms
                .map(|ms| (s.sampled_at_unix, f64::from(ms)))
        })
        .collect();

    if height_points.len() < 2 && latency_points.len() < 2 {
        return html::note(&match blocks_per_minute {
            Some(rate) => format!(
                "Producing {rate:.1} blocks per minute across the sampled window. At least two sampled rounds are needed to draw a trend line."
            ),
            None => "Not enough sampled history yet to plot block height or latency trends (at least two sampled rounds required).".to_string(),
        });
    }

    let mut sections = Vec::new();
    if height_points.len() >= 2 {
        sections.push(build_sparkline_box(
            "Recorded block index",
            &height_points,
            "#3bd184",
            blocks_per_minute.map(|r| format!("{r:.1} blk/min")),
        ));
    }
    if latency_points.len() >= 2 {
        sections.push(build_sparkline_box(
            "Recorded RPC head latency (ms)",
            &latency_points,
            "#38bdf8",
            latency_points
                .last()
                .map(|(_, v)| format!("{v:.0} ms latest")),
        ));
    }
    format!(
        r#"<div class="grid sample-charts">{}</div>"#,
        sections.join("")
    )
}

fn build_sparkline_box(
    title: &str,
    points: &[(u64, f64)],
    stroke: &str,
    summary: Option<String>,
) -> String {
    let oldest = points.first().map_or(0, |(ts, _)| *ts);
    let newest = points.last().map_or(oldest, |(ts, _)| *ts);
    let span = newest.saturating_sub(oldest).max(1);
    let min_val = points.iter().map(|(_, v)| *v).fold(f64::INFINITY, f64::min);
    let max_val = points
        .iter()
        .map(|(_, v)| *v)
        .fold(f64::NEG_INFINITY, f64::max);
    let val_span = (max_val - min_val).max(1.0);

    let coords = points
        .iter()
        .map(|(ts, val)| {
            let x = (ts.saturating_sub(oldest) as f64 / span as f64) * 400.0;
            let norm_y = if (max_val - min_val).abs() < f64::EPSILON {
                0.5
            } else {
                (*val - min_val) / val_span
            };
            let y = 70.0 - norm_y * 56.0;
            format!("{x:.1},{y:.1}")
        })
        .collect::<Vec<_>>()
        .join(" ");

    let covered = crate::core::node_health::duration_label(span);
    let badge = summary
        .map(|s| format!(r#"<span class="badge">{}</span>"#, html::escape(&s)))
        .unwrap_or_default();

    format!(
        r##"<div class="aws-chart-box">
            <div class="aws-chart-header">
                <div class="actions">
                    <strong>{title}</strong>
                    {badge}
                </div>
                <div class="mono muted">{count} pts · {covered}</div>
            </div>
            <svg class="aws-telemetry-chart aws-sparkline" viewBox="0 0 400 80" preserveAspectRatio="none" role="img" aria-label="{title}">
                <line x1="0" y1="14" x2="400" y2="14" stroke="rgba(255,255,255,0.06)" stroke-width="1"/>
                <line x1="0" y1="42" x2="400" y2="42" stroke="rgba(255,255,255,0.06)" stroke-width="1"/>
                <line x1="0" y1="70" x2="400" y2="70" stroke="rgba(255,255,255,0.06)" stroke-width="1"/>
                <polyline points="{coords}" fill="none" stroke="{stroke}" stroke-width="2"/>
            </svg>
            <div class="chart-axis">
                <span>min {min_val:.0}</span><span>max {max_val:.0}</span>
            </div>
        </div>"##,
        title = html::escape(title),
        count = points.len(),
        covered = html::escape(&covered),
    )
}

fn render_rpc_history_table(
    node: &NodeConfig,
    history: &[RpcHealthRecord],
    now: u64,
    last_process_change: Option<u64>,
) -> String {
    if history.is_empty() || node.rpc_port == 0 {
        return String::new();
    }
    let endpoint = crate::rpc_health::node_rpc_endpoint(node);
    let rows = history
        .iter()
        .take_while(|rec| {
            rec.node_id == node.id
                && rec.endpoint == endpoint
                && rec.checked_at_unix <= now
                && last_process_change.is_none_or(|at| rec.checked_at_unix > at)
        })
        .map(|rec| {
            let status_cls = match rec.status {
                crate::rpc_health::RpcHealthStatus::Healthy => "running",
                crate::rpc_health::RpcHealthStatus::Degraded => "stopped",
                crate::rpc_health::RpcHealthStatus::Unreachable => "error",
            };
            html::row(&[
                html::cell(&crate::web::time::utc_label(rec.checked_at_unix)),
                html::raw_cell(&format!(
                    r#"<span class="badge {status_cls}">{}</span>"#,
                    html::escape(rec.status.label())
                )),
                html::cell(
                    &crate::web::node_diagnosis::block_index_from_count(
                        node,
                        rec.block_count.as_ref(),
                    )
                    .map_or_else(|| "Unknown".to_string(), |index| index.to_string()),
                ),
            ])
        })
        .collect::<Vec<_>>();
    if rows.is_empty() {
        return html::note("No recorded RPC checks for the current process and endpoint.");
    }
    let table = html::table(&["Checked (UTC)", "Saved RPC status", "Block index"], &rows);
    format!(
        r#"<div class="panel">
            <strong>Recent RPC Health Checks</strong>
            <p class="muted">Saved endpoint checks only. These checks do not verify the network.</p>
            <div>{table}</div>
        </div>"#
    )
}

/// The confirmation page for truncating this node's log.
///
/// A link rather than a form: the old button posted straight to the truncation
/// and relied on `data-confirm`, which is behaviour of the bundled script, so
/// with scripting disabled one click destroyed the log with nothing in between
/// to read. The return path is the one this control defines, and the page only
/// carries it through when it matches exactly.
fn clear_log_href(enc_id: &str) -> String {
    let return_to = html::urlencoding_lite(&format!("/nodes/{enc_id}?tab=tab-monitoring"));
    format!(
        r#"<a href="/nodes/{enc_id}/logs/clear?return_to={return_to}" class="btn small danger">Clear log</a>"#
    )
}

#[cfg(test)]
#[path = "../../../../../tests/unit/web/pages/nodes/monitoring.rs"]
mod tests;
