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

/// Tab 3: Monitoring & Node Telemetry
pub fn render_tab_monitoring(
    state: &WebState,
    node: &NodeConfig,
    history: &[RpcHealthRecord],
    view: Option<&NodeChainView>,
) -> String {
    let enc_id = html::urlencoding_lite(&node.id);
    let latest_block = view
        .and_then(|view| view.latest.as_ref())
        .map(|latest| latest.block_height.cell(|height| height.to_string()))
        .unwrap_or_else(|| {
            history
                .first()
                .and_then(|record| record.block_count)
                .map_or_else(|| NOT_MEASURED.to_string(), |block| block.to_string())
        });

    // Read this node's actual process sample. These numbers used to be the
    // literals "1.2% (Active)", "64.5 MB" and "3.2 ms", selected only by
    // `node.status.is_running()` — so every running node in the fleet reported
    // the same three values, and an operator looking at a node that was
    // thrashing saw a healthy one. The real per-process figures were already
    // being collected and rendered honestly on the Health page.
    let sample = state.metrics().latest_node_process(node);
    let process = sample.as_ref();
    let cpu_load = process.map_or_else(
        || NOT_MEASURED.to_string(),
        |metrics| format!("{:.1}%", metrics.cpu_usage_percent),
    );
    let mem_usage = process.map_or_else(
        || NOT_MEASURED.to_string(),
        |metrics| crate::core::operations::format_bytes(metrics.memory_bytes),
    );
    // The head call is timed on every round, so this is a real figure — and it
    // means one thing, because it is always the same call. It stood at the
    // literal "3.2 ms" for every running node until the sampler started
    // measuring it.
    let latency = view
        .and_then(|view| view.latest.as_ref())
        .and_then(|latest| latest.head_latency_ms)
        .map_or_else(|| NOT_MEASURED.to_string(), |ms| format!("{ms} ms"));

    let log_path = log_path_for(state.workspace_child_dir("logs"), node);
    let (log_terminal, log_diagnosis_html) = match LogReader::snapshot_with_file_positions(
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
                        html::escape(&crate::redaction::redact_sensitive_text(&finding.excerpt)),
                    )
                })
                .collect::<Vec<_>>()
                .join("");
            let diag_html = format!(
                r#"<div style="margin-bottom: 10px; font-size: 12px;">
                    <span class="badge {diag_badge}">{}</span>
                    <span class="muted" style="margin-left: 6px;">{}</span>
                    {}
                </div>"#,
                html::escape(diag.status.label()),
                html::escape(&diag.summary),
                if findings.is_empty() {
                    String::new()
                } else {
                    format!(r#"<ul style="margin: 6px 0 0 18px; color: #d1d5db;">{findings}</ul>"#)
                },
            );
            let terminal = if snapshot.holds_no_complete_line() {
                r#"<div class="muted" style="padding: 12px; font-size: 12px;">The log window read here ends inside a line with no newline yet, so no whole line can be shown. This is not an empty log.</div>"#.to_string()
            } else if snapshot.lines.is_empty() {
                r#"<div class="muted" style="padding: 12px; font-size: 12px;">No active console logs captured yet. Instance log buffer is clean.</div>"#.to_string()
            } else {
                let total_lines = snapshot.lines.len();
                let start_index = total_lines.saturating_sub(12);
                let mut rendered = String::new();
                for (idx, line) in snapshot.lines.iter().enumerate().skip(start_index) {
                    rendered.push_str(&format!(
                        r#"<div style="font-family: monospace; font-size: 12px; line-height: 1.5; color: #d1d5db;"><span class="muted" style="display: inline-block; width: 40px; user-select: none;">{:>4}</span> {}</div>"#,
                        snapshot.line_number(idx),
                        html::escape(&crate::redaction::redact_sensitive_text(line)),
                    ));
                }
                if snapshot.truncated {
                    rendered.push_str(&if snapshot.numbers_are_file_positions() {
                        html::note("Tail of the last 32 KiB of the log. The numbers are the positions of these lines in the log file.")
                    } else {
                        html::note("Tail of the last 32 KiB of the log, which is too large to count the lines before it: the numbers count from the first line shown, not from the start of the file.")
                    });
                }
                rendered
            };
            (terminal, diag_html)
        }
        Err(error) => (
            html::notice("warn", &format!("Cannot read the runtime log. {error}")),
            String::new(),
        ),
    };

    let instance_chart = sample_history_chart(
        state.workspace.node_sample_history(&node.id, 30),
        view.and_then(|v| v.derived.blocks_per_minute),
    );
    let rpc_history_panel = render_rpc_history_table(history);

    // Read the operator's actual restart policy. The badge here used to read a
    // constant "Watchdog Armed (5 retries/60m)", which disagreed with the
    // policy the Settings page saves and ignored the enabled flag entirely —
    // so it stayed green with automatic restart switched off. The four alarm
    // cards beside it were likewise unconditional: one of them reported
    // "● OK (Lease Valid)" from a function that is handed no signer at all.
    let watchdog_panel = match state.workspace.load_watchdog_policy() {
        Ok(policy) if policy.enabled => format!(
            r#"<div class="panel" style="padding: 14px; border: 1px solid var(--line); border-radius: 6px; margin-bottom: 18px;">
                <strong style="font-size: 14px;">Automatic restart</strong>
                <div class="muted" style="font-size: 12px; margin-top: 4px;">On an unclean exit this node is restarted up to {attempts} times, backing off from {base}s to at most {max}s{jitter}. This is the workspace-wide policy; it is not set per node.</div>
                <div class="muted" style="font-size: 12px; margin-top: 6px;">The watchdog acts on process exit only. A node that keeps running but stops producing blocks is reported on the Health tab and in the attention queue, but is not restarted automatically — restarting a stalled node is a judgement call, not a reflex.</div>
                <div style="margin-top: 8px;"><a class="btn small" href="/settings">Change restart policy</a></div>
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
            r#"<div class="panel" style="padding: 14px; border: 1px solid var(--line); border-radius: 6px; margin-bottom: 18px;">
                <strong style="font-size: 14px;">Automatic restart is off</strong>
                <div class="muted" style="font-size: 12px; margin-top: 4px;">{name} will not be restarted automatically if its process exits.</div>
                <div style="margin-top: 8px;"><a class="btn small" href="/settings">Change restart policy</a></div>
            </div>"#,
            name = html::escape(&node.name),
        ),
        Err(error) => html::note(&format!("Restart policy could not be read: {error}")),
    };

    format!(
        r#"<div style="margin-top: 12px;">
            <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 14px; flex-wrap: wrap; gap: 8px;">
                <div>
                    <h3 style="margin: 0 0 2px 0;">Telemetry</h3>
                    <div class="muted" style="font-size: 12px;">What this workspace has measured about {name}. Figures marked <em>not measured</em> are not collected — they are not zero.</div>
                </div>
                <div style="display: flex; gap: 8px;">
                    <a href="/api/nodes/{enc_id}/metrics" class="btn small" target="_blank" style="text-decoration: none;">Node metrics (JSON)</a>
                    <a href="/monitor?node={enc_id}" class="btn small" style="text-decoration: none;">Node health</a>
                </div>
            </div>
            <div class="grid" style="grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: 14px; margin-bottom: 18px;">
                <div class="panel" style="padding: 14px; background: var(--bg-subtle); border-radius: 6px; border: 1px solid var(--line);">
                    <div class="muted" style="font-size: 11px; text-transform: uppercase;">Process CPU</div>
                    <div style="font-size: 20px; font-weight: 700; margin-top: 4px;">{cpu_load}</div>
                    <div class="muted" style="font-size: 11px; margin-top: 2px;">Share of one core, this process</div>
                </div>
                <div class="panel" style="padding: 14px; background: var(--bg-subtle); border-radius: 6px; border: 1px solid var(--line);">
                    <div class="muted" style="font-size: 11px; text-transform: uppercase;">Process memory</div>
                    <div style="font-size: 20px; font-weight: 700; margin-top: 4px;">{mem_usage}</div>
                    <div class="muted" style="font-size: 11px; margin-top: 2px;">Resident set</div>
                </div>
                <div class="panel" style="padding: 14px; background: var(--bg-subtle); border-radius: 6px; border: 1px solid var(--line);">
                    <div class="muted" style="font-size: 11px; text-transform: uppercase;">Block height</div>
                    <div class="mono" style="font-size: 20px; font-weight: 700; margin-top: 4px;">{latest_block}</div>
                    <div class="muted" style="font-size: 11px; margin-top: 2px;">{height_detail}</div>
                </div>
                <div class="panel" style="padding: 14px; background: var(--bg-subtle); border-radius: 6px; border: 1px solid var(--line);">
                    <div class="muted" style="font-size: 11px; text-transform: uppercase;">RPC latency</div>
                    <div style="font-size: 20px; font-weight: 700; margin-top: 4px;">{latency}</div>
                    <div class="muted" style="font-size: 11px; margin-top: 2px;">Round trip of the head call, timed every round.</div>
                </div>
            </div>
            {instance_chart}
            {watchdog_panel}
            {rpc_history_panel}
            <div class="panel" style="padding: 16px; background: #0f141c; border: 1px solid var(--line); border-radius: 6px;">
                <div style="display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; flex-wrap: wrap; gap: 8px;">
                    <div>
                        <div style="display: flex; align-items: center; gap: 8px;">
                            <span class="aws-log-live-dot"></span>
                            <strong style="font-size: 14px; color: #fff;">Node Logs · Tail &amp; Diagnosis</strong>
                            <span class="badge running" style="font-size: 10px;">Log Tail</span>
                        </div>
                        <div class="muted" style="font-size: 12px; margin-top: 2px;">Latest 12 redacted stdout/stderr lines for node {enc_id}.</div>
                    </div>
                    <div style="display: flex; gap: 6px; flex-wrap: wrap;">
                        <a href="/nodes/{enc_id}?tab=tab-monitoring" class="btn small" style="text-decoration: none;">Refresh</a>
                        <a href="/nodes/{enc_id}/logs/download" class="btn small" style="text-decoration: none;" download>Download log</a>
                        {clear_log_link}
                        <a href="/logs?node={enc_id}" class="btn small" style="text-decoration: none;">View Full Logs →</a>
                    </div>
                </div>
                {log_diagnosis_html}
                <div style="padding: 12px; background: #07090e; border-radius: 4px; border: 1px solid rgba(255,255,255,0.06); max-height: 260px; overflow-y: auto;">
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
        height_detail = html::escape(&height_detail(view)),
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
        _ => "No other node in this workspace is on this chain, so there is nothing to compare against.".to_string(),
    }
}

fn sample_history_chart(
    history: anyhow::Result<Vec<crate::observe::NodeSample>>,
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

fn render_sample_charts(
    samples: &[crate::observe::NodeSample],
    blocks_per_minute: Option<f64>,
) -> String {
    let height_points: Vec<(u64, f64)> = samples
        .iter()
        .filter_map(|s| {
            s.block_height
                .value()
                .map(|h| (s.sampled_at_unix, *h as f64))
        })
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
            "Recorded block height",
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
        r#"<div class="grid" style="grid-template-columns: repeat(auto-fit, minmax(300px, 1fr)); gap: 14px; margin-bottom: 18px;">{}</div>"#,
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
        .map(|s| {
            format!(
                r#"<span class="badge" style="font-size: 11px;">{}</span>"#,
                html::escape(&s)
            )
        })
        .unwrap_or_default();

    format!(
        r##"<div class="aws-chart-box" style="margin: 0;">
            <div class="aws-chart-header">
                <div style="display: flex; align-items: center; gap: 8px;">
                    <strong style="color: #fff; font-size: 13px;">{title}</strong>
                    {badge}
                </div>
                <div class="mono muted" style="font-size: 11px;">{count} pts · {covered}</div>
            </div>
            <svg class="aws-telemetry-chart aws-sparkline" viewBox="0 0 400 80" preserveAspectRatio="none" style="height: 80px;" role="img" aria-label="{title}">
                <line x1="0" y1="14" x2="400" y2="14" stroke="rgba(255,255,255,0.06)" stroke-width="1"/>
                <line x1="0" y1="42" x2="400" y2="42" stroke="rgba(255,255,255,0.06)" stroke-width="1"/>
                <line x1="0" y1="70" x2="400" y2="70" stroke="rgba(255,255,255,0.06)" stroke-width="1"/>
                <polyline points="{coords}" fill="none" stroke="{stroke}" stroke-width="2"/>
            </svg>
            <div style="display: flex; justify-content: space-between; font-size: 10px; color: var(--faint); font-family: var(--mono); margin-top: 4px;">
                <span>min {min_val:.0}</span><span>max {max_val:.0}</span>
            </div>
        </div>"##,
        title = html::escape(title),
        count = points.len(),
        covered = html::escape(&covered),
    )
}

fn render_rpc_history_table(history: &[RpcHealthRecord]) -> String {
    if history.is_empty() {
        return String::new();
    }
    let rows = history
        .iter()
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
                    &rec.block_count
                        .map_or_else(|| "—".to_string(), |b| b.to_string()),
                ),
                html::cell(rec.version.as_deref().unwrap_or("—")),
                html::cell(&rec.message),
            ])
        })
        .collect::<Vec<_>>();
    let table = html::table(
        &[
            "Checked (UTC)",
            "RPC Status",
            "Block Height",
            "Client Version",
            "Detail",
        ],
        &rows,
    );
    format!(
        r#"<div class="panel" style="padding: 14px; border: 1px solid var(--line); border-radius: 6px; margin-bottom: 18px;">
            <strong style="font-size: 14px;">Recent RPC Health Checks</strong>
            <div style="margin-top: 10px;">{table}</div>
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
        r#"<a href="/nodes/{enc_id}/logs/clear?return_to={return_to}" class="btn small danger" style="text-decoration: none;">Clear log</a>"#
    )
}

#[cfg(test)]
#[path = "../../../../../tests/unit/web/pages/nodes/monitoring.rs"]
mod tests;
