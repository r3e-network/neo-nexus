# NeoNexus

NeoNexus manages Neo N3 and Neo X nodes from a browser, a terminal or an operations assistant. One Rust executable serves the workbench and the headless CLI. Node clients and optional signers run separately.

**[Download v4.5.0](https://github.com/r3e-network/neo-nexus/releases/tag/v4.5.0)** · [Start the workbench](#run-the-web-workbench) · [Release notes](CHANGELOG.md#450---2026-12-16) · [Roadmap](#roadmap)

中文指南 · [节点运维与故障定位](docs/operations.zh-CN.md) · [聊天指令与本机模型](docs/assistant.zh-CN.md) · [NeoFS 服务](docs/neofs.zh-CN.md)

**Before upgrading**, stop the manager and supervised processes and back up the complete workspace, including node directories. Opening a workspace upgrades its SQLite schema to **25**. The portable inventory export alone cannot restore lab wallets, chain data or read routes. Keep the pre-upgrade copy if you need to revert.

## Feature checklist

Checked boxes describe available operations. **New in 4.5** highlights changes since v4.4.0. [Unchecked items](#roadmap) are future work.

### New in 4.5

#### Assistant and agent operations

- [x] Read the fleet through [Hermes and MCP](docs/AGENT_API.md) with the resources an operator already sees: node inventory and grouping, runtime catalogues and package history, signer profiles and routes, wallets, plugins, fast-sync snapshots, workspace backups, alert delivery status, federation probes, private labs and validator quorum, read routes, readiness verdicts and saved jobs. Credentials confined to one or more instances remain limited to those instances.
- [x] Write a per-node procedure from the instance page, or let a guest agent propose one and decide on the fleet skills page whether it may be followed. Each step may call only tools the agent already holds and keeps the hourly budget, instance confinement, restart hold and operator approval in force. Stored procedures can be deleted after confirmation.
- [x] Ask the selected node one read-only JSON-RPC question through the same allowlist the console uses. Agents can also read the workspace journal, their own runtime events, whether the reads a monitor trusts still work, and the signer audit trail. Console RPC calls and agent queries are journalled with bounded, redacted detail.
- [x] Register or unregister the signing account as a Neo N3 governance candidate with the same simulated, reviewed and explicitly approved transaction flow as transfers and votes. The candidate key must belong to the signing account, and the chain's candidate register price is shown before approval.

#### Console administration and safety

- [x] Group nodes by environment, owner and tags. The Tags tab stores them, the instance list shows and filters them, and `/api/fleet` and `get_node_config` expose the same labels; invalid tags are refused without replacing the stored ones.
- [x] Add local-wallet, local-signer and NeoOS service signer backends from `/signer/backends`, remove one after confirmation, and switch the console or relay route with a live registry reload. `/api/fleet` and node inspector pages report backend readiness for each node.
- [x] Register a snapshot from a signed published catalogue, apply one through a confirmation page that names what it will write, and forget a snapshot record without touching its archive, cache or node chain data. Browse, check, download and restore workspace backup archives and support bundles from the console.
- [x] Remove an installed plugin package after a confirmation that names its directory, refusing while the node runs, while the plugin is still in the launch configuration or while an install job is in flight. Copy the per-node neo-cli runtime tree from the Security tab, and export a private lab's launch pack with each validator's duty and wallet context.
- [x] Verify a downloaded release package in the console. Create API tokens with an expiry, rotate a token secret from the console or CLI, and submit a reviewed headless transaction once with `--node-tx-submit-json`.
- [x] Tune the observation pass's batch size (1–32) and probe timeout (1–30 seconds) on the Settings page. Out-of-range RPC health interval, observation budget and watchdog restart bounds are refused with the reason under their field instead of being clamped.
- [x] Confirmations and failed reads report what happened: removing a runtime catalogue or read route has its own confirmation page, a wallet validation with warnings shows a passed-with-warnings badge, unknown monitor, journal and audit filters are refused, and filesystem or metadata read failures no longer appear as missing files, empty collections or clean stops.

### Core operations

- [x] Manage `neo-cli`, `neo-go`, `neo-rs` (`neo-node`), `neox-geth` and `neox-rs`. Start, stop, restart and inspect processes through the workbench or [headless CLI](#headless-cli--feature-verification).
- [x] Plan ports, generate and validate client configurations, detect drift, back up changed files and reconcile settings.
- [x] Install and configure [neo-cli plugins](docs/PLUGIN_SUPPORT_MATRIX.md), check dependencies and generate sidecars. Other clients use their native service settings.
- [x] Inspect logs, RPC health, peers, mempool, readiness, metrics and the event journal. Export diagnostic bundles and administer scoped API tokens.
- [x] Register snapshots, validate workspace backups and quarantine restored executable bindings until explicitly rebound.
- [x] Bind wallet metadata and signer profiles separately. Route signing to a selected backend and key. Keep wallet passwords, raw keys and service credentials out of chat.

### Try the new checks

With an installed neo-go package, enter `创建私链 4 PACKAGE_ID` in the assistant and review the proposal. Once blocks are advancing, select a member and replace `PEER` with another member’s name.

| Goal | Assistant command |
| --- | --- |
| Check whether the lab has enough validators | `共识概览` |
| Inspect recent block signatures | `共识签名 8` |
| Compare the first two blocks after both peers reach height 2 | `核验区间 1 2 PEER` |
| Inspect transaction outputs at height 2 from index 0 | `定位执行分歧 2 0 PEER` |
| Review saved incidents and progress | `分歧记录` or `核验进度` |

A lab block may be empty. A matching page covers only the transactions it checked. Inspect `all_transaction_outputs_agree` for whole-block transaction coverage.

## Roadmap

These items are **planned** and have no committed release date.

- [ ] Extend conversational coverage to the remaining administrative workflows, including complete plugin installation and upgrade flows. Keep explicit approval for sensitive actions.
- [ ] Provide an interactive, permission-scoped node terminal beyond today’s CLI and allowlisted RPC commands.
- [ ] Expand policy-driven recovery to additional incidents, with change previews, rollback checks and an audit trail. Unattended remediation remains limited to supported policies.
- [ ] Reduce replay time for client changes and expand shared block-cache coverage beyond neo-go and neo-rs. Direct concurrent writes by different clients to one native state database are unsupported.
- [ ] Localize execution differences to VM instructions and storage writes. Current reports identify differing outputs and fields.
- [ ] Add managed Neo X validator provisioning and DKG configuration, plus managed neo-rs Oracle startup. Existing consensus and designation checks do not provision those roles.
- [ ] Add guided NeoFS bootstrap and configuration for new deployments. Current supervision requires prepared native service files.
- [ ] Let a node record where it runs (a host inventory and per-node host assignment) and where its data lives (an explicit data-directory field honoured by snapshot apply). Managed processes are assumed local and data paths come from runtime arguments today.
- [ ] Populate peer bootstrap lists in generated node configurations for private Neo X nodes. Listener settings are generated, but peer lists remain empty.
- [ ] Qualify additional Neo CLI remote-signer plugin ABIs beyond the supported 3.9.2 build.
- [ ] Expand long-running multi-client tests, real operator-key signing exercises and platform-specific smoke coverage.
- [ ] Add optional in-process TLS termination. Use a TLS reverse proxy for remote access today.

## Signing and key custody

NeoNexus can load named profiles for all three
backend families in one process: process-local encrypted NEP-6 wallets,
locally deployed signers, and NeoOS signer services. A
`NEONEXUS_SIGNER_PROFILES_FILE` TOML registry explicitly selects the console,
public-relay, and default internal-signing profiles; every key reference contains
both `backend_id` and `key_id`, and a failed target never falls back. Legacy
`NEONEXUS_SIGNER_BACKEND` remains a single-profile compatibility path. Local
wallets are Neo N3/P-256 transaction signers only: the unsigned transaction is
strictly parsed, consensus is refused without durable anti-equivocation, raw is
default-off, and the wallet is never attached to the public relay. Service
profiles keep admin and least-privilege signing credentials separate and use
authenticated TLS, including for loopback production deployments. The Signer
page exposes remote administration only for the explicitly selected service
profile and never exposes key import. See [the registry example](docs/signer-profiles.example.toml),
[the signer service design](docs/signer-service-design.md) for the contract and
ownership matrix, and [the signer audit](docs/signer-service-audit.md) for the findings that
constrain it.

## Requirements

- Rust 1.91 or newer.
- Linux, macOS, or Windows.
- Optional node binaries if you want to start real processes:
  `neo-cli`, `neo-go`, neo-rs `neo-node`, `neox-geth` or `neox-rs`.

No GUI, WebView, Node.js, or frontend-toolchain dependency is required to
build NeoNexus. Platform CI compiles and tests the same Rust-only source tree
on Linux, macOS, and Windows.

## Run The Web Workbench

```bash
cargo run
```

No options starts the workbench server on `127.0.0.1:8080`. In an interactive
terminal it prints the address plus a generated sign-in token. Redirected or
service startup fails closed unless a protected token file is configured, so a
bootstrap credential cannot leak into logs.

Cloud-shaped options:

```bash
umask 077
openssl rand -hex 32 > /run/secrets/neonexus-web-token
cargo run -- --web --bind 0.0.0.0 --port 8080 \
  --web-token-file /run/secrets/neonexus-web-token \
  --web-public-origin https://nexus.example.com
```

- `--bind` defaults to `127.0.0.1`; set `0.0.0.0` on a cloud host behind a
  TLS-terminating reverse proxy.
- `--web-token-file` or `NEONEXUS_WEB_TOKEN_FILE` names a regular, access-
  controlled file containing a token of at least 32 bytes. Secret-bearing
  `--web-token` and `NEONEXUS_WEB_TOKEN` inputs are refused. Only the SHA-256
  digest is retained after startup.
- A non-loopback listener also requires `--web-public-origin` (or
  `NEONEXUS_WEB_PUBLIC_ORIGIN`) with the browser-facing HTTPS origin.
- Sessions use 12-hour, HttpOnly, SameSite=Strict cookies; HTTPS deployments
  also set `Secure`. Protected state-changing requests must present the exact
  configured Origin (or a same-origin Referer when Origin is absent).

The workspace database lives at `NEONEXUS_DATA_DIR/neonexus.db` (or the OS data
directory), the same file the CLI writes to — browser operators and scripted
operators see the same workspace.

## Workbench Surfaces

| Area | Pages | What operators do there |
|------|-------|--------------------------|
| **Overview** | Fleet overview | See fleet posture, host pressure, attention items, and live node state |
| **Fleet** | Nodes, Health, Logs | Register and control nodes, inspect process/RPC health, and diagnose logs |
| **Operations** | Readiness, Events, Alerts | Resolve launch blockers, search the event journal, and route actionable alerts |
| **Network** | Federation, Private network | Observe peer workspaces and plan role-aware private networks |
| **Assets** | Runtimes, Snapshots, Plugins, Configuration, Wallets | Manage verified runtime inputs and metadata without accepting wallet secrets |
| **Security** | Signer | Inspect all loaded local-wallet, local-signer, and NeoOS service profiles plus their explicit route roles; administer keys, policies, callers, and audit only through the selected console service profile |
| **Workspace** | Metrics, Settings | Export metrics and tune watchdog, RPC, and federation policies |

Status badges poll `/api/fleet` every 5 seconds; every control also works
without JavaScript (plain form posts with flash messages). `/healthz` and the
inventory-minimized `/api/public/status` are the only public status surfaces;
node identities and host/process detail remain authenticated.
`/api/metrics-prometheus` serves the same Prometheus exposition the CLI exports.
All responses are `no-store` and carry a strict hash-pinned CSP plus standard
frame, MIME, referrer, permissions, and cross-origin hardening headers.

## Headless CLI & Feature Verification

All operational commands run without the workbench and share its core pipeline. Every feature can be verified directly via the CLI with consistent exit codes and dual text/JSON formatting for automation:

### 1. Node Lifecycle & Process Supervision
Control and inspect supervised node processes across all 5 runtimes (`neo-cli`, `neo-go`, `neo-rs`, `neox-geth`, `neox-rs`):

```bash
# List all registered nodes in workspace (tabular or structured JSON)
cargo run -- --node-list /path/to/neonexus.db
cargo run -- --node-list-json /path/to/neonexus.db

# Supervise node status, launch, stop, and restart
cargo run -- --node-status /path/to/neonexus.db "node-01"
cargo run -- --node-status-json /path/to/neonexus.db "node-01"
cargo run -- --node-start /path/to/neonexus.db "node-01"
cargo run -- --node-stop /path/to/neonexus.db "node-01"
cargo run -- --node-restart /path/to/neonexus.db "node-01"

# Rebind node runtime binary (used after migration or quarantined backup restore)
cargo run -- --node-rebind-runtime /path/to/neonexus.db "node-01" /local/path/to/neo-node
```

### 2. Runtime checks and scheduled upgrades

Before changing a runtime, check its identity, package digest and compatibility
with the node's data directory and plugins.

```bash
# Smoke test candidate runtime binary for any engine (3-second execution probe)
cargo run -- --runtime-smoke neo-rs /path/to/neo-node
cargo run -- --runtime-smoke-json neo-rs /path/to/neo-node
cargo run -- --runtime-smoke neox-geth /path/to/geth
cargo run -- --runtime-smoke neo-cli /usr/bin/dotnet /path/to/neo-cli.dll

# Package and authenticate release distributions (integrity + Ed25519 signature)
cargo run -- --package-release dist
cargo run -- --verify-release-package-integrity dist
cargo run -- --verify-release-package-integrity-json dist
cargo run -- --verify-release-package dist "$NEONEXUS_RELEASE_PUBLIC_KEY_B64" dist/manifest.sig

# Inspect a scheduled restart and check whether a prior package is available.
cargo run -- --node-version-json neonexus.db NODE review
cargo run -- --node-version-json neonexus.db NODE plan-rollback
```

Ask the assistant for `upgrade schedule` to see catalogue IDs, pending reviews
and the earliest next check. For example, `schedule upgrades releases 60 1
02:00-04:00 30` requests the configured signed catalogue named `releases`,
an hourly check within 02:00–04:00 UTC, one attempt per batch and a minimum
30-minute delay after an applied change. Review the workspace-wide impact before
confirming. Use `pause scheduled upgrades` to suspend later batches. Checks for
already committed restarts continue. Use `upgrade review` on the affected node
to inspect the evidence. [Operator guide](docs/operations.zh-CN.md#运行中节点的验收)

Use `inspect runtime` in chat to check the bound package and its SHA-256
before confirming probe execution. For a direct neo-node 0.24.0 binary the
probe checks RocksDB support in a temporary directory. It does not inspect
the active chain database.

#### Locate execution differences

Select a running node and enter `trace execution 107 0 SECOND` to compare
up to 64 transaction outputs from block 107 against another workspace node.
Check the first differing field and the additional peers' transaction results
alongside their block and state comparisons. [Investigation guide](docs/private-labs.md#check-a-block-range)

#### Diagnose notification delivery

Use `alert status` in chat to check event coverage, pending deliveries and
the latest result for each event. Select a node to narrow the report. The
node-scoped MCP tool is `get_alert_status`. Configure the receiver in Alerts.
Use `set alert severity warning`, `set alert kinds consensus-health-changed consensus-witness-changed`,
`set alert nodes validator-1`, `pause alerts` or `resume alerts` to preview
a workspace-wide change before confirmation. Use `all` to clear a kind or
node filter. Pausing cancels queued deliveries and keeps local monitoring active.

Workspace schema 21 adds a durable queue. Back up the closed workspace
before upgrading. Previously recorded or restored events are never replayed.
[Delivery troubleshooting](docs/operations.zh-CN.md#告警未送达时怎样定位)

### 3. Configuration Generation, Conflict & Drift Reconciliation
Generate golden node configs, detect port collisions (P2P/RPC/metrics), audit drift, and safely reconcile:

```bash
# Generate deterministic configuration (supports neo-cli, neo-go, neo-rs, neox-geth, neox-rs)
cargo run -- --generate-node-config neo-rs testnet rocksdb 10332 10333 /path/to/config.toml
cargo run -- --generate-node-config-json neo-rs testnet rocksdb 10332 10333 /path/to/config.toml

# Validate existing configuration file against network rules and storage engine schemas
cargo run -- --validate-node-config neo-rs testnet rocksdb 10332 10333 /path/to/config.toml
cargo run -- --validate-node-config-json neo-rs testnet rocksdb 10332 10333 /path/to/config.toml

# Detect configuration drift between disk file and workspace golden spec
cargo run -- --check-config-drift /path/to/neonexus.db "node-01" /path/to/config.toml
cargo run -- --check-config-drift-json /path/to/neonexus.db "node-01" /path/to/config.toml

# Reconcile drifted configuration (automatically creates timestamped backup before applying)
cargo run -- --reconcile-node-config /path/to/neonexus.db "node-01" /path/to/config.toml
cargo run -- --reconcile-node-config-json /path/to/neonexus.db "node-01" /path/to/config.toml

# Bulk export configs for all workspace nodes
cargo run -- --export-node-configs /path/to/neonexus.db /path/to/configs_dir

# Validate private network launch pack & sidecar configurations
cargo run -- --validate-launch-pack /path/to/private-network/manifest.json
cargo run -- --launch-pack-sidecars /path/to/private-network/manifest.json
```

### 4. State Checkpoints, Snapshots & Disaster Recovery

Use the [shared N3 block cache](docs/private-labs.md#replay-cached-n3-blocks) to replay the same blocks into fresh neo-go and neo-rs nodes without downloading them again. The clients retain independent state databases. Verify a saved checkpoint after launch or compare a range with both nodes online.

For transaction-level checks, choose **Execution auditor** before replaying into neo-rs. New verified Rust replicas use this role automatically. It retains full state and application logs, so allow extra disk space. Existing roles stay unchanged. Earlier logs may require a fresh replica.

To audit a cache built from a single node, [verify previously cached blocks](docs/private-labs.md#verify-previously-cached-blocks) with a second client. Ask the assistant for `cache backfill` to check progress. [创建副本前逐块补验已有缓存](docs/operations.zh-CN.md#逐块补验已有缓存)。

Manage state snapshots, export workspace backups (a 0600 plaintext JSON workspace export, NOT encrypted), and restore with zero-trust execution quarantine:

```bash
# --export-backup writes a 0600 plaintext JSON workspace export, NOT encrypted (one pretty-printed JSON file, not tar.gz)
cargo run -- --export-backup /path/to/neonexus.db /path/to/backups
cargo run -- --export-backup-json /path/to/neonexus.db /path/to/backups

# Validate backup integrity, manifest, and database schema without applying
cargo run -- --validate-backup /path/to/backups/neonexus-backup-1700000000.json
cargo run -- --validate-backup-json /path/to/backups/neonexus-backup-1700000000.json

# Restore workspace backup into database (quarantines node runtimes until explicitly rebound)
cargo run -- --import-backup /path/to/target.db /path/to/backups/neonexus-backup-1700000000.json
cargo run -- --import-backup-json /path/to/target.db /path/to/backups/neonexus-backup-1700000000.json

# Export comprehensive support diagnostic bundle (logs, metrics, events, readiness)
cargo run -- --export-support-bundle /path/to/neonexus.db /path/to/support_dir
cargo run -- --export-support-bundle-json /path/to/neonexus.db /path/to/support_dir
```

Backup imports retain the supplied command for backup fidelity but quarantine
it from execution. The imported node has no active binary or arguments until
an operator explicitly selects a trusted local runtime with `--node-rebind-runtime`
(or saves a local runtime through the node editor).

### 5. Dual-Family RPC Probes, P2P Topology & Mempool Telemetry
Probe endpoint health, P2P connectivity, transaction congestion, and query on-chain roles across Neo N3 and Neo X:

```bash
# RPC health probe with latency, block height, and protocol checks (N3 & Neo X auto-detect)
cargo run -- --rpc-health 127.0.0.1:10332
cargo run -- --rpc-health-json 127.0.0.1:10332

# P2P peer connectivity probe (isolated / sparse / healthy detection)
cargo run -- --peer-health 127.0.0.1:10332 [neo-n3|neo-x]
cargo run -- --peer-health-json 127.0.0.1:10332 [neo-n3|neo-x]

# Mempool backlog and congestion status (normal / elevated / congested)
cargo run -- --mempool-status 127.0.0.1:10332 [neo-n3|neo-x]
cargo run -- --mempool-status-json 127.0.0.1:10332 [neo-n3|neo-x]

# On-chain role designation probe (state-validator, oracle, neofs-alphabet, p2p-notary)
cargo run -- --designation 127.0.0.1:10332 state-validator [public-key]
cargo run -- --designation-json 127.0.0.1:10332 state-validator [public-key]

# Governance committee snapshot query
cargo run -- --governance 127.0.0.1:10332
cargo run -- --governance-json 127.0.0.1:10332
```

### 6. Headless API Token Administration (RBAC)
Manage scoped API tokens for automated CI/CD pipelines, Prometheus scrapers, and external orchestrators:

```bash
# Create scoped API token (permissions: read_fleet, read_readiness, admin_all)
cargo run -- --create-api-token /path/to/neonexus.db "ci-deployer" admin_all
cargo run -- --create-api-token /path/to/neonexus.db "metrics-scraper" read_fleet

# List active API tokens
cargo run -- --list-api-tokens /path/to/neonexus.db
cargo run -- --list-api-tokens-json /path/to/neonexus.db

# Revoke token by UUID
cargo run -- --revoke-api-token /path/to/neonexus.db <TOKEN_UUID>
```

### 7. Diagnostics, Readiness & Event Journal
Evaluate fleet posture, search audit trails, and export telemetry:

```bash
# Evaluate overall workspace readiness (identifies port conflicts, missing runtimes, config flaws)
cargo run -- --workspace-readiness /path/to/neonexus.db
cargo run -- --workspace-readiness-json /path/to/neonexus.db
cargo run -- --export-readiness-report /path/to/neonexus.db /path/to/readiness-report.json

# Workspace database integrity check
cargo run -- --workspace-integrity /path/to/neonexus.db
cargo run -- --workspace-integrity-json /path/to/neonexus.db

# Export Prometheus metrics
cargo run -- --workspace-metrics-prometheus /path/to/neonexus.db
cargo run -- --workspace-metrics-json /path/to/neonexus.db

# Query and export event journal audit logs
cargo run -- --export-event-journal /path/to/neonexus.db /path/to/journal_export 100 all
cargo run -- --alert-preview /path/to/neonexus.db [provider] [webhook_url]

# Validate NEP-6 wallet metadata (strictly without accepting private keys)
cargo run -- --validate-wallet /path/to/wallet.json
cargo run -- --import-wallet-profile /path/to/neonexus.db /path/to/wallet.json
```

NeoNexus intentionally ships no production trust anchor or signing key.
Main-branch CI packages also receive a GitHub build-provenance attestation and
the CI policy gate requires that step to remain present. Consumers can verify
that independent trust path with `gh attestation verify <artifact> -R <owner>/<repo>`;
it complements, but does not replace, an operator-pinned Ed25519 publisher key.

## Verify

```bash
cargo fmt --all -- --check
cargo check
cargo clippy --all-targets -- -D warnings
cargo test --lib
cargo test --test ci_policy
cargo test --test domain
cargo test --test repository
cargo test --test web
make web-smoke
cargo run -- --source-purity .
cargo run -- --source-quality .
cargo run -- --ci-policy .github/workflows/ci.yml
```

`cargo test --test web` boots real servers on ephemeral ports and exercises
the auth boundary, the JSON API, and the lifecycle control path end-to-end.

`make verify` runs the broader local gate set, including the web smoke, runtime
probes, alerts, readiness, metrics, integrity, support bundles, event
journals, node config export/generation, backups, wallets, launch packs, and
release-adjacent flows.

## Architecture

The source tree is intentionally Rust-only:

- `src/main.rs` is a thin binary entrypoint.
- `src/manager/` classifies startup arguments into the web workbench mode or
  explicit headless manager commands.
- `src/web/` is the browser workbench: axum router, auth store, page
  handlers, JSON API, and embedded assets. It renders server-side and calls
  only the core facade.
- `src/cli/` parses headless commands and renders text/JSON output.
- `src/core/` is the UI-free facade shared by the web workbench and CLI.
  High-level operations live here: `core::lifecycle` (node start/stop/restart
  orchestration), `core::node_health` and `core::workspace_queries` (read APIs
  so a surface never queries the repository directly during rendering).
- Domain modules such as `runtime`, `snapshots`, `config`, `launch`, `signing`,
  `repository`, `backup`, `wallet`, `private_network`, `supervisor`,
  `source_purity`, `source_quality`, and `ci_policy` hold reusable behavior
  outside any surface.

Tests are kept out of `src/` so the source tree reads as production only:

- `tests/unit/` mirrors the `src/` module layout and holds the in-crate unit
  tests. Each production module keeps a one-line `#[cfg(test)] #[path = ...]
  mod tests;` stub that points at its `tests/unit/` file, so the tests retain
  private access while their code lives outside `src/`.
- `tests/web.rs` is the named end-to-end web target.
- `tests/domain`, `tests/ci_policy`, and `tests/repository` hold public-API
  integration tests compiled as separate test crates.

- `--source-purity` rejects Node/Web manifests, frontend source files,
  `node_modules`, web/frontend directories, Docker/compose and nginx
  deployment artifacts, WebView/Tauri project files, and WebView/Tauri
  dependencies. Browser assets live inside Rust string constants in
  `src/web/assets.rs` for exactly this reason.
- `--source-quality` rejects panic-oriented production markers, hardcoded
  platform shortcut labels, and oversized repository maintenance files.
- `--ci-policy` verifies cross-platform CI coverage on Ubuntu, macOS, and
  Windows with the Rust-only gate set and no frontend toolchain.

## Documentation

- [Web workbench](docs/web.md) explains the server, the auth model, cloud deployment, and the API surface.
- [Agent Protocol & Automation API](docs/AGENT_API.md) covers REST API endpoints, API token RBAC, MCP tools and the signer relay; the [headless CLI & JSON automation reference](docs/AGENT_CLI.md) covers the commands, their JSON schemas and the thresholds this build fixes.
- [Troubleshooting & Operations Runbook](docs/TROUBLESHOOTING.md) provides operator runbooks for config drift reconciliation, P2P isolation, mempool congestion, port collisions, and disaster recovery.
- [Node Support & Lifecycle Verification](docs/NODE_SUPPORT_VERIFICATION_REPORT.md) records the comprehensive audit and verification for all 5 node engines, rolling upgrades, configuration conflict detection, checkpoint snapshots, and plugin management.
- [Plugin Support Matrix](docs/PLUGIN_SUPPORT_MATRIX.md) details plugin and extension capabilities across Neo N3 and Neo X runtimes (C# DLL ZIP installer, sidecar injection, and build-time features).
- [System Architecture & Security Audit](docs/SYSTEM_AUDIT_2026.md) records the full system evaluation, security posture, domain boundaries, and quality ratings.
- [Native Rust App Validation](docs/native-validation.md) records the gates and release evidence expected before handoff.
- [Operator Benchmarks](docs/operator-benchmarks.md) summarizes the node manager product patterns used to shape the workbench.
- [OpenAPI 3.0 Specification](docs/openapi.yaml) provides the machine-readable API specification for automated client generation.
- [Runtime catalog example](docs/runtime-catalog.example.json) and [snapshot catalog example](docs/snapshot-catalog.example.json) are importable schema samples for Runtime Manager and Fast Sync workflows.
- [Signer service design](docs/signer-service-design.md) maps all three current signer backends, the v1 service client/control-plane contract, and the original custody-engine design retained as historical policy background.
- [neo-os signer audit](docs/signer-service-audit.md) records the workspace-wide findings those constraints answer to, each with file and line evidence.
