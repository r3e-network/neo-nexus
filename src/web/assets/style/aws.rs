//! The AWS-console-style top bar, tabs, action ribbon and hyperscaler selection surfaces.
//!
//! One slice of the console stylesheet. Slices are concatenated in source
//! order by `super::css`; see `style.rs` for why the sheet is not one file.

pub(super) const RULES: &str = r#"/* AWS Console Global Top Bar, Tabs, and Action Ribbon */
.aws-top-bar {
  position: sticky; top: 0; z-index: 90; display: flex; align-items: center; justify-content: space-between;
  height: 44px; padding: 0 var(--s4); background: #0c1216; border-bottom: 1px solid var(--line);
}
.aws-top-bar-left, .aws-top-bar-right { display: flex; align-items: center; gap: 12px; }
.aws-console-brand { display: flex; align-items: center; gap: 8px; font-weight: 700; color: #fff; text-decoration: none; font-size: 14px; }
.aws-console-brand:hover { text-decoration: none; color: #fff; }
.aws-brand-hex { color: var(--jade); font-size: 16px; }
.aws-service-label { font-size: 12px; font-weight: 500; color: var(--muted); border-left: 1px solid var(--line); padding-left: 10px; margin-left: 4px; }
.aws-global-search {
  position: relative; display: flex; align-items: center; background: #131b20; border: 1px solid var(--line-strong);
  border-radius: var(--r1); width: clamp(260px, 32vw, 480px); height: 28px; padding: 0 8px; gap: 6px;
}
.aws-global-search:focus-within { border-color: var(--jade); }
.aws-global-search input {
  background: transparent; border: none; color: var(--text); font-size: 12px; width: 100%; outline: none;
}
.aws-search-kbd {
  font-size: 10px; color: var(--muted); background: rgba(255,255,255,0.06); padding: 1px 5px; border-radius: 3px; font-family: var(--mono);
}
.aws-nav-action { display: flex; align-items: center; gap: 6px; font-size: 12px; color: var(--muted); text-decoration: none; }
.aws-nav-action:hover { color: #fff; text-decoration: none; }
.aws-copilot-pill {
  font-size: 11px; font-weight: 600; padding: 2px 8px; border-radius: 10px; background: rgba(99, 102, 241, 0.15);
  border: 1px solid rgba(99, 102, 241, 0.35); color: #a5b4fc;
}
.aws-region-pill, .aws-account-badge {
  display: flex; align-items: center; gap: 5px; font-size: 11px; color: var(--muted); background: rgba(255,255,255,0.04);
  padding: 3px 8px; border-radius: 4px; border: 1px solid var(--line);
}
.aws-region-dot { width: 6px; height: 6px; border-radius: 50%; background: var(--jade); display: inline-block; }
.node-operations { margin: calc(-1 * var(--s4)) 0 var(--s3); overflow-wrap: anywhere; }
.node-operations .toolbar { margin-bottom: var(--s3); }
.node-operations .aws-action-bar {
  display: flex; align-items: center; flex-wrap: wrap; justify-content: space-between;
  gap: var(--s3); padding: var(--s3); margin-bottom: var(--s3);
}
.node-operations .aws-summary-card h2 { margin-top: 0; }
/* Keep responsive controls inside the signed stylesheet, including hidden tabs. */
:is(.aws-tab-panel,.node-operations) .grid { grid-template-columns: repeat(auto-fit, minmax(min(100%, 14rem), 1fr)); }
.grid.head-facts { grid-template-columns: repeat(auto-fit, minmax(min(100%, 11rem), 1fr)); }
:is(.aws-tab-panel,.node-operations) .node-fields { grid-template-columns: repeat(auto-fit, minmax(min(100%, 18rem), 1fr)); }
:is(.aws-tab-panel,.node-operations,.aws-summary-card,.node-activity) .section-head { flex-wrap: wrap; gap: var(--s2); margin-bottom: var(--s3); }
:is(.aws-tab-panel,.node-operations) .section-head :is(h2,h3) { margin: 0; }
:is(.aws-tab-panel,.node-operations) :is(.panel,details) + :is(.panel,details,div) { margin-top: var(--s3); }
:is(.aws-tab-panel,.node-operations) .actions { min-width: 0; flex-wrap: wrap; }
:is(.aws-tab-panel,.node-operations) form.actions { align-items: flex-end; margin-block: var(--s2); }
:is(.aws-tab-panel,.node-operations) form.actions .field { margin-bottom: 0; }
:is(.aws-tab-panel,.node-operations) .wide-field { flex: 1 1 14rem; min-width: 0; }
:is(.aws-tab-panel,.node-operations) :is(input,textarea,select) { max-width: 100%; min-width: 0; }
:is(.aws-tab-panel,.node-operations) .field input:is([type=checkbox],[type=radio]) { width: auto; }
.token-meta { display: grid; grid-template-columns: minmax(5rem,30%) minmax(0,1fr); gap: var(--s2); overflow-wrap: anywhere; }
.token-meta dd { margin: 0; }
.template-preview { max-height: 15rem; overflow: auto; }
.grid.sample-charts { grid-template-columns: repeat(auto-fit, minmax(min(100%,19rem),1fr)); margin-block: var(--s4); }
.aws-chart-box .aws-sparkline { height: 6rem; }
.chart-axis { display: flex; justify-content: space-between; flex-wrap: wrap; gap: var(--s2); color: var(--muted); font-size: .8125rem; }
.chart-cpu { color: var(--jade); }
.chart-memory { color: var(--cyan); }
.log-position { display: inline-block; min-width: 4ch; margin-inline-end: var(--s2); font-variant-numeric: tabular-nums; user-select: none; }
.node-review-links { display: flex; flex-wrap: wrap; gap: var(--s2); margin-block: var(--s3); }
.node-review-links .btn { min-height: 44px; }
.log-picker summary, .log-controls summary, .assistant-tools summary, .aws-tab-panel summary { min-height: 44px; padding-block: var(--s3); cursor: pointer; }
.log-controls { margin-bottom: var(--s2); }
.log-controls summary span { color: var(--muted); font-size: .875rem; font-weight: 500; }
[data-log-node] > pre {
  max-width: 100%; overflow: auto; white-space: pre; overflow-wrap: normal;
  max-height: clamp(10rem, 44vh, 32rem);
  max-height: clamp(10rem, 44svh, 32rem);
}
.log-facts { display: flex; align-items: baseline; flex-wrap: wrap; gap: var(--s2) var(--s3); margin: var(--s3) 0; font-size: .875rem; color: var(--muted); }
.log-facts strong { color: var(--text); }
.log-diagnosis > summary { cursor: pointer; min-height: 44px; padding-block: var(--s2); }
.log-diagnosis > summary strong { color: var(--jade-strong); }
.log-diagnosis .log-primary { margin-inline: var(--s2); }
.log-diagnosis .log-mobile { display: none; }
.log-diagnosis .log-excerpt { max-height: 8rem; overflow: auto; overflow-wrap: anywhere; }
.log-diagnosis .log-excerpt:focus-visible { outline-offset: -2px; }
.log-facts .badge { font-size: .8125rem; }
.fleet-tools summary { display: list-item; cursor: pointer; min-height: 44px; padding-block: var(--s3); font-weight: 600; color: var(--jade-strong); }
.fleet-tools > .actions { padding-bottom: var(--s3); }
.fleet-page > .cards { margin-bottom: var(--s2); }
.log-picker summary, .log-controls summary, .assistant-tools summary { color: var(--jade-strong); font-weight: 600; }
.log-controls .actions { margin-block: var(--s2); }
.assistant-compose .assistant-tools .actions { gap: var(--s2); }
.assistant-compose .field { margin-bottom: 0; }
.aws-tab-panel:not(.active) { display: none; }
.aws-tab-bar { display: flex; gap: 2px; border-bottom: 2px solid var(--line); overflow-x: auto; margin-bottom: 16px; }
.aws-tab-btn {
  display: inline-flex; align-items: center; text-decoration: none;
  background: transparent; border: none; border-bottom: 2px solid transparent; margin-bottom: -2px;
  min-height: 44px; flex-shrink: 0; white-space: nowrap;
  padding: 8px 14px; font-size: 13px; font-weight: 500; color: var(--muted); cursor: pointer; transition: all .15s ease;
}
.aws-tab-btn:hover { color: #fff; }
.aws-tab-btn.active { color: var(--jade); border-bottom-color: var(--jade); font-weight: 600; }
.aws-tab-btn:focus-visible { outline-offset: -3px; }
.aws-tab-panel, .aws-detail-drawer, .log-streams, [data-log-node] { overflow-wrap: anywhere; }
[data-log-toggle][hidden] { display: none; }
.log-streams { margin-bottom: var(--s4); }
.log-picker .actions { max-height: min(50vh,24rem); overflow-y: auto; }
.log-streams .actions a { max-width: 100%; white-space: normal; }
.log-streams h2 { font-size: 1rem; margin: 0 0 var(--s2); }
.log-streams .actions, .batch-bar > div { display: flex; flex-wrap: wrap; gap: var(--s2); align-items: center; }
.batch-bar { padding: var(--s3); margin-bottom: var(--s3); }
.batch-bar > div + div { color: var(--muted); margin-top: var(--s2); }
.log-streams .muted { font-size: .875rem; }
.aws-log-header { flex-wrap: wrap; margin-block: var(--s4) var(--s2); }
.aws-log-header strong { font-size: .875rem; }
.telemetry-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 18rem), 1fr)); gap: var(--s3); margin-block: var(--s4); }
.telemetry .section-head { flex-wrap: wrap; gap: var(--s2); }
.telemetry-grid h3, .telemetry-grid dl { margin: 0; }
.telemetry-grid dl > div { display: flex; flex-wrap: wrap; justify-content: space-between; gap: var(--s2); padding-block: var(--s2); border-bottom: 1px solid var(--line); }
.telemetry-grid dd { margin: 0; font-weight: 600; font-variant-numeric: tabular-nums; }
.telemetry-grid p { font-size: .875rem; }
.card meter { width: 100%; max-width: 100%; }
[data-log-status]:empty, .fleet-refresh-status:empty { display: none; }
.node-health { overflow-wrap: anywhere; }
.node-health .actions { margin-block: var(--s4); }
.health-facts { margin-block: var(--s5); }
.health-facts dt { margin-bottom: var(--s1); color: var(--muted); font-size: .875rem; }
.health-facts dd { margin: 0; }
.node-diagnosis { margin-block: var(--s4); font-size: 1rem; }
.node-diagnosis .section-head { flex-wrap: wrap; gap: var(--s2); margin-bottom: var(--s3); }
.node-diagnosis h2 { font-size: 1.125rem; letter-spacing: normal; }
.node-diagnosis .badge, .node-diagnosis code { font-size: .8125rem; }
.node-diagnosis p { margin: var(--s2) 0; max-width: 70ch; }
.node-diagnosis .muted, .node-diagnosis .notice { font-size: .9375rem; }
.node-diagnosis time { display: inline-block; white-space: normal; }
.node-diagnosis dl {
  display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--s3);
  margin: var(--s4) 0; font-variant-numeric: tabular-nums;
}
.node-diagnosis dt { font-size: .875rem; color: var(--muted); }
.node-diagnosis dd { margin: 0; font-weight: 650; font-size: 1.25rem; }
.node-diagnosis strong { display: block; margin-bottom: var(--s1); }
.node-diagnosis details { border-top: 1px solid var(--line-strong); margin-top: var(--s4); }
.node-operations > summary, .node-diagnosis summary {
  min-height: 44px; padding-block: var(--s3); cursor: pointer; color: var(--jade-strong);
  font-size: .9375rem; font-weight: 600;
}
.node-diagnosis ol { margin: 0; padding-inline-start: 1.4em; max-width: 70ch; }
.node-diagnosis li { margin-bottom: var(--s2); overflow-wrap: anywhere; }
.node-diagnosis pre { white-space: pre-wrap; overflow-wrap: anywhere; margin-bottom: 0; font-size: .8125rem; }
.lab-controls { margin-block: var(--s4); }
.lab-controls .actions + .actions { margin-top: var(--s2); }
/* Account for the sidebar on small laptops. */
@media (max-width: 860px), (min-width: 901px) and (max-width: 1100px) {
  .lab-controls :is(.btn,select) { min-height: 44px; }
  .lab-members .scroll-x { margin-right: 0; border-right: 1px solid var(--line); border-radius: var(--r2); }
  .lab-members :is(table,tbody) { display: block; width: 100%; min-width: 0; }
  .lab-members thead { position: absolute; width: 1px; height: 1px; clip-path: inset(50%); overflow: hidden; }
  .lab-members tbody tr {
    display: grid; grid-template-columns: repeat(2,minmax(0,1fr));
    gap: var(--s2) var(--s3); padding: var(--s2) var(--s3) var(--s3);
  }
  .lab-members tbody tr + tr { border-top: 1px solid var(--line-strong); }
  .lab-members td { min-width: 0; padding: 0; border: 0; white-space: normal; overflow-wrap: anywhere; font-variant-numeric: tabular-nums; }
  .lab-members td:first-child, .lab-members td:nth-child(8) { grid-column: 1/-1; }
  .lab-members td:first-child a { display: flex; align-items: center; min-height: 44px; font-size: 1rem; font-weight: 650; }
  .lab-members td:not(:first-child)::before { content: attr(data-label); display: block; font-size: .8125rem; color: var(--muted); }
  .lab-members td:nth-child(6), .lab-members td:nth-child(7) { order: 1; }
  .lab-members td:nth-child(2), .lab-members td:nth-child(3), .lab-members td:nth-child(n+9) { order: 2; }
}
@media (max-width: 680px) {
  /* The mobile menu already contains the brand, navigation and sign out. */
  .aws-top-bar { position: static; height: auto; padding-block: var(--s2); }
  .aws-top-bar-left, .aws-top-bar-right, .aws-search-kbd { display: none; }
  .aws-top-bar-center, .aws-global-search { width: 100%; }
  .aws-global-search { height: 44px; }
  .content:has(.node-operations,.log-streams,.assistant-compose,.fleet-page) { padding-top: var(--s2); }
  .content:has(.node-operations,.log-streams,.assistant-compose,.fleet-page) .workspace-bar {
    min-height: 44px; margin-block: 0 var(--s2); padding-bottom: 0;
  }
  .content:has(.node-operations,.log-streams,.assistant-compose,.fleet-page) .workspace-bar a {
    display: inline-flex; min-height: 44px; align-items: center;
  }
  .content:has(.node-operations,.log-streams,.assistant-compose,.fleet-page) .page-head {
    gap: var(--s2); margin-bottom: var(--s3); padding-bottom: var(--s3);
  }
  .content:has(.node-operations,.log-streams) .breadcrumb { margin-bottom: var(--s1); }
  .node-operations { margin: 0 0 var(--s1); }
  .node-operations > summary { padding-block: var(--s2); }
  .aws-tab-bar { margin-bottom: var(--s3); }
  .node-diagnosis { margin-top: 0; }
  .node-diagnosis :is(dt,.muted) { font-size: .875rem; }
  .node-diagnosis dl { margin-block: var(--s3); }
  .node-diagnosis strong { display: inline; margin-right: var(--s1); }
  .telemetry .section-head { margin-bottom: var(--s1); }
  .telemetry-grid { margin-block: var(--s3); }
  .telemetry-grid .panel { padding: var(--s3); }
  .assistant-thread, .assistant-compose { margin-block: var(--s3); padding: var(--s3); }
  .assistant-thread :is(h2,p) { margin-block: var(--s1); }
  .assistant-compose { gap: var(--s3); }
  .log-streams { padding: var(--s3); margin-bottom: 0; }
  .log-diagnosis .log-primary { display: block; margin: var(--s1) 0; }
  .log-diagnosis .scroll-x { margin-right: 0; border: 1px solid var(--line); border-radius: var(--r2); }
  .log-diagnosis table, .log-diagnosis tbody { display: block; min-width: 0; }
  .log-diagnosis thead { position: absolute; clip-path: inset(50%); width: 1px; height: 1px; overflow: hidden; }
  .log-diagnosis tbody tr {
    display: grid; grid-template-columns: minmax(0,1fr) auto; align-items: baseline;
    gap: var(--s2); padding: var(--s3);
  }
  .log-diagnosis tr + tr { border-top: 1px solid var(--line); }
  .log-diagnosis tbody td { min-width: 0; padding: 0; border: 0; overflow-wrap: anywhere; }
  .log-diagnosis .log-line { grid-area: 1 / 2; color: var(--muted); }
  .log-diagnosis .log-pattern { grid-area: 2 / 1 / auto / -1; font-weight: 650; }
  .log-diagnosis .log-advice { grid-area: 3 / 1 / auto / -1; }
  .log-diagnosis .log-quote { grid-area: 4 / 1 / auto / -1; }
  .log-diagnosis .log-mobile { display: block; color: var(--muted); font-size: .875rem; }
  .log-diagnosis .log-line .log-mobile { display: inline; }
  .log-diagnosis .log-excerpt { font: .8125rem/1.5 var(--mono); }
  [data-log-node] > pre {
    padding: var(--s2);
    max-height: clamp(8rem, 100vh - 38rem, 20rem);
    max-height: clamp(8rem, 100svh - 38rem, 20rem);
  }
  .log-streams .section-head { flex-wrap: wrap; margin-bottom: var(--s2); }
  .fleet-page .page-head { gap: var(--s2); margin-bottom: var(--s3); padding-bottom: var(--s3); }
  .fleet-page .card { display: flex; flex-direction: column; gap: var(--s1); padding: var(--s2) var(--s3); }
  .fleet-page .card .num { font-size: 1.0625rem; }
  .fleet-page .card .lbl { font-size: .75rem; letter-spacing: 0; text-transform: none; margin: 0; }
  .fleet-page :is(.fleet-tools,.toolbar,.node-line) .btn { min-height: 44px; }
  :is(.port-bindings,.instance-facts) .scroll-x { margin-right: 0; border-right: 1px solid var(--line); border-radius: var(--r2); }
  :is(.port-bindings,.instance-facts) :is(table,tbody) { display: block; min-width: 0; width: 100%; }
  :is(.port-bindings,.instance-facts) thead { position: absolute; width: 1px; height: 1px; clip-path: inset(50%); overflow: hidden; }
  :is(.port-bindings,.instance-facts) tbody tr { display: grid; grid-template-columns: minmax(0,1fr); padding: var(--s3); gap: var(--s1); }
  :is(.port-bindings,.instance-facts) tbody tr + tr { border-top: 1px solid var(--line); }
  :is(.port-bindings,.instance-facts) td { min-width: 0; padding: 0; border: 0; white-space: normal; overflow-wrap: anywhere; }
  .port-bindings tbody tr { grid-template-columns: minmax(0,1fr) auto; }
  .port-bindings td:nth-child(2) { white-space: nowrap; font-variant-numeric: tabular-nums; }
  .port-bindings td:nth-child(2)::before { content: "Port "; color: var(--muted); }
  .port-bindings td:nth-child(n+3) { grid-column: 1/-1; }
  .port-bindings td:nth-child(3)::before { content: "Requested bind · "; color: var(--muted); }
  .instance-facts td:first-child, .port-bindings td:last-child { color: var(--muted); font-size: .875rem; }
  .port-bindings td:first-child, .instance-facts td:last-child { font-weight: 600; }
  .fleet-inventory .scroll-x { margin-right: 0; border-right: 1px solid var(--line); border-radius: var(--r2); }
  .fleet-inventory .scroll-x table, .fleet-inventory tbody { min-width: 0; display: block; }
  .fleet-inventory thead { position: absolute; width: 1px; height: 1px; clip-path: inset(50%); overflow: hidden; }
  .fleet-inventory tr[data-node-id] { position: relative; display: grid; grid-template-columns: repeat(2,minmax(0,1fr)); }
  .fleet-inventory tr[data-node-id] + tr { border-top: 2px solid var(--line-strong); }
  .fleet-inventory td { min-width: 0; white-space: normal; overflow-wrap: anywhere; padding: var(--s2) var(--s3); }
  .fleet-inventory td:first-child { position: absolute; top: var(--s2); left: 0; padding: 0; border: 0; }
  .fleet-inventory td:nth-child(2), .fleet-inventory td:last-child { grid-column: 1/-1; }
  .fleet-inventory td:nth-child(2) { padding-inline-start: 48px; }
  .fleet-inventory td:nth-child(2) .actions { justify-content: space-between; }
  .fleet-inventory td:nth-child(2) .mono { font-size: .75rem; }
  .fleet-inventory td:nth-child(n+3):not(:last-child)::before {
    content: attr(data-label); display: block; font-size: .8125rem; color: var(--muted); margin-bottom: var(--s1);
  }
  .fleet-inventory .row-actions { justify-content: flex-start; white-space: normal; }
  .aws-global-search input { min-width: 0; font-size: 1rem; }
  :is(.node-operations,.aws-tab-panel,.assistant-compose,.log-streams,.batch-bar,.aws-detail-drawer,tr[data-node-id],.filters) .btn,
  [data-log-refresh].btn, [data-log-toggle].btn,
  :is(.filters,.assistant-compose) .field :is(select,input), .section-head .btn.small,
  .node-activity .btn.small, .aws-tab-panel select { min-height: 44px; }
  :is(.filters,.assistant-compose) .field :is(select,input),
  .aws-tab-panel :is(select,input:not([type=checkbox],[type=radio])) { max-width: 100%; font-size: 1rem; }
  tr[data-node-id] input[type=checkbox] { min-width: 22px; min-height: 22px; margin: 11px; }
  .aws-tab-btn { font-size: .9375rem; }
}
@media (max-width: 38rem) {
  .node-diagnosis dl { grid-template-columns: 1fr; gap: 0; }
  .node-diagnosis dl > div {
    display: flex; flex-wrap: wrap; align-items: baseline; justify-content: space-between;
    column-gap: var(--s2); padding-block: var(--s2); border-top: 1px solid var(--line);
  }
  .node-diagnosis dd { font-size: 1.0625rem; }
}
.aws-summary-card { border-left: 3px solid var(--jade); }
.aws-action-bar { background: var(--panel-2); border: 1px solid var(--line); border-radius: var(--r1); }
.aws-wizard-card { margin-bottom: 14px; background: var(--panel); border: 1px solid var(--line); border-radius: var(--r2); }
.role-card-sizing { color: var(--muted); margin-top: var(--s2); font-size: .8125rem; }
.aws-wizard-summary { display: flex; align-items: center; justify-content: space-between; gap: var(--s3); flex-wrap: wrap; border-top: 2px solid var(--jade); }
.aws-wizard-container, .aws-wizard-container :is(.field,.grid,.actions) { min-width: 0; overflow-wrap: anywhere; }
.aws-wizard-container .section-head { flex-wrap: wrap; border-bottom: 1px solid var(--line); padding-bottom: var(--s2); margin-bottom: var(--s3); }
.aws-wizard-container .section-head strong { font-size: .9375rem; }
.aws-wizard-container .rpc-toggle-header { flex-wrap: wrap; }
.aws-wizard-container :is(.rpc-config-body,.rpc-disabled-banner,.binary-inference-badge)[hidden] { display: none; }
@media (max-width: 680px) {
  .aws-wizard-container :is(.grid,.plugins-selection-grid) { grid-template-columns: minmax(0,1fr); }
  .aws-wizard-container :is(button,.btn,.toggle-control,select,input:not([type=checkbox],[type=radio])) { min-height: 44px; }
  .aws-wizard-container :is(select,input:not([type=checkbox],[type=radio])) { font-size: 1rem; max-width: 100%; }
}
.aws-log-terminal { background: #07090e; border: 1px solid rgba(255,255,255,0.06); border-radius: 4px; padding: 12px; font-family: var(--mono); max-height: 260px; overflow-y: auto; }
.aws-log-line { font-size: 12px; line-height: 1.5; color: #d1d5db; white-space: pre-wrap; word-break: break-all; }
.aws-log-num { color: var(--muted); display: inline-block; width: 42px; user-select: none; }
.aws-alarm-card { background: var(--panel-2); border: 1px solid var(--line); border-radius: var(--r1); padding: 12px 16px; display: flex; align-items: center; justify-content: space-between; }
.aws-alarm-ok { border-left: 3px solid var(--jade); }
.aws-alarm-danger { border-left: 3px solid var(--red); }
.aws-alarm-warn { border-left: 3px solid var(--amber); }
.aws-metric-gauge { height: 6px; background: rgba(255,255,255,0.08); border-radius: 3px; overflow: hidden; margin-top: 6px; }
.aws-metric-progress { height: 100%; border-radius: 3px; transition: width 0.3s ease; }
.aws-time-selector { display: flex; align-items: center; gap: 4px; background: var(--panel-2); border: 1px solid var(--line); border-radius: var(--r1); padding: 2px 4px; }
.aws-time-pill { font-size: 11px; font-weight: 500; color: var(--muted); padding: 3px 8px; border-radius: 3px; text-decoration: none; }
.aws-time-pill.active, .aws-time-pill:hover { background: rgba(255,255,255,0.08); color: #fff; text-decoration: none; }
.aws-ops-card { background: var(--panel); border: 1px solid var(--line); border-radius: var(--r1); padding: 14px; margin-bottom: 10px; }
.aws-detail-drawer { margin-top: 16px; background: var(--panel-2); border: 1px solid var(--line); border-radius: var(--r2); padding: 16px; }
.aws-drawer-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(200px, 1fr)); gap: 14px; font-size: 12px; }
/* AWS Hyperscaler Industrial UI & Interactive Selection */
tr.aws-row-selected { background: rgba(59, 209, 132, 0.08) !important; border-left: 3px solid var(--jade) !important; }
tbody tr[data-node-id] { cursor: pointer; transition: background 0.12s ease; }
tbody tr[data-node-id]:hover { background: rgba(255, 255, 255, 0.04); }
.aws-pulse-dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: var(--jade); position: relative; margin-right: 6px; }
.aws-pulse-dot::after { content: ""; position: absolute; inset: -3px; border-radius: 50%; border: 2px solid var(--jade); opacity: 0.75; animation: aws-ping 2.2s cubic-bezier(0,0,0.2,1) infinite; }
@keyframes aws-ping { 75%, 100% { transform: scale(2.2); opacity: 0; } }
.aws-service-menu-wrap { position: relative; }
.aws-service-menu { display: none; position: absolute; top: calc(100% + 4px); left: 0; z-index: 100; min-width: 320px; background: #0c131a; border: 1px solid #1f3144; border-radius: var(--r1); box-shadow: var(--shadow-lg); padding: 10px; }
.aws-service-menu-wrap:focus-within .aws-service-menu, .aws-service-menu-wrap:hover .aws-service-menu { display: block; }
.aws-service-group { margin-bottom: 8px; padding-bottom: 6px; border-bottom: 1px solid rgba(255,255,255,0.06); }
.aws-service-group:last-child { margin-bottom: 0; padding-bottom: 0; border-bottom: none; }
.aws-service-group-title { font-size: 10px; font-weight: 700; text-transform: uppercase; letter-spacing: .08em; color: #ff9900; margin-bottom: 4px; padding: 2px 6px; }
.aws-service-link { display: flex; align-items: center; gap: 8px; padding: 5px 8px; border-radius: 4px; color: #e2e8f0; font-size: 12px; text-decoration: none; }
.aws-service-link:hover { background: rgba(255,255,255,0.08); color: #fff; text-decoration: none; }
.aws-chart-box { background: #080d11; border: 1px solid var(--line); border-radius: var(--r1); padding: 10px 14px; margin-top: 8px; }
.aws-chart-header { display: flex; justify-content: space-between; font-size: 11px; color: var(--muted); margin-bottom: 6px; }
.aws-sparkline { width: 100%; height: 42px; display: block; overflow: visible; }
.aws-log-header { display: flex; align-items: center; justify-content: space-between; background: #0a0f14; border: 1px solid rgba(255,255,255,0.08); border-bottom: none; border-radius: 4px 4px 0 0; padding: 8px 12px; font-size: 11px; }
.aws-log-live-dot { width: 7px; height: 7px; border-radius: 50%; background: #3bd184; display: inline-block; margin-right: 5px; box-shadow: 0 0 6px #3bd184; }
.breadcrumb { display: flex; align-items: center; gap: 6px; font-size: 12px; color: var(--muted); margin-bottom: 12px; }
.breadcrumb a { color: var(--muted); text-decoration: none; transition: color .12s ease; }
.breadcrumb a:hover { color: #539fe5; text-decoration: underline; }
.breadcrumb .crumb-sep { color: rgba(255,255,255,0.25); font-size: 10px; margin: 0 2px; }
table.dashboard-table thead th { position: sticky; top: 0; background: #0d1520; z-index: 2; }
:focus-visible { outline: 2px solid #539fe5; outline-offset: 1px; }
/* The pending marker sits next to the button of a form that takes a while.
   It is hidden until the bundled script sees the form being submitted, so
   the page is unchanged for an operator without scripting. */
.pending { display: none; margin-left: 10px; font-size: 12px; color: var(--amber); }
form[data-pending-state="running"] .pending { display: inline-flex; align-items: center; gap: 6px; }
form[data-pending-state="running"] .pending::before {
  content: "";
  width: 10px;
  height: 10px;
  border-radius: 50%;
  border: 2px solid currentColor;
  border-right-color: transparent;
  animation: pending-spin 0.8s linear infinite;
}
@keyframes pending-spin { to { transform: rotate(360deg); } }
@media (prefers-reduced-motion: reduce) {
  form[data-pending-state="running"] .pending::before, .aws-pulse-dot::after { animation: none; }
  .aws-tab-btn, tbody tr[data-node-id] { transition: none; }
}
"#;
